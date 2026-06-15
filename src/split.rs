use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::manifest::{Manifest, SplitResult, SplitProgress};

/// Splits the selected parts of a video into 10-minute segments.
///
/// `use_history_skip` controls whether parts already recorded in the
/// manifest's `completed_parts` list are skipped. When `true`, those parts
/// are skipped and recorded into `skipped_history` (which is persisted
/// back into the manifest). When `false`, every part in the requested
/// range is re-processed, overwriting any previous output.
pub fn split_selected_parts(
    input_path: &Path,
    output_dir: &Path,
    start_part: u32,
    end_part: u32,
    total_parts: u32,
    total_duration: f64,
    manifest: &mut Manifest,
    use_history_skip: bool,
    progress_callback: impl Fn(SplitProgress),
) -> Result<SplitResult, String> {
    let part_duration = 600.0; // 10 minutes in seconds
    let total_selected = end_part.saturating_sub(start_part) + 1;
    let mut completed = Vec::new();
    let mut skipped_existing = Vec::new();
    let mut skipped_history = Vec::new();

    for part in start_part..=end_part {
        let pct = ((part.saturating_sub(start_part)) as f64 / total_selected as f64 * 100.0) as u32;

        // History-skip: if the toggle is ON, skip parts that have
        // already been completed in a previous run. This is what the
        // user toggles with 'h' in the preview.
        if use_history_skip && manifest.completed_parts.contains(&part) {
            progress_callback(SplitProgress {
                part,
                total_parts,
                percent: pct,
                line: Some(format!("Skipping part {} (history: previously completed)", part)),
            });
            skipped_history.push(part);
            if !manifest.skipped_history.contains(&part) {
                manifest.skipped_history.push(part);
            }
            continue;
        }

        // File-already-exists: if the part file is on disk, skip it
        // regardless of the history toggle. This protects against
        // re-running when output files are present.
        let output_path = output_dir.join(format!("part_{:03}.mkv", part));
        if output_path.exists() {
            progress_callback(SplitProgress {
                part,
                total_parts,
                percent: pct,
                line: Some(format!("Skipping part {} (file exists on disk)", part)),
            });
            skipped_existing.push(part);
            continue;
        }

        let start_time = (part - 1) as f64 * part_duration;
        let end_time = (start_time + part_duration).min(total_duration);

        progress_callback(SplitProgress {
            part,
            total_parts,
            percent: pct,
            line: Some(format!(
                "Starting part {} ({:.1}s - {:.1}s)",
                part, start_time, end_time
            )),
        });

        // Spawn ffmpeg with:
        //  - `-progress pipe:1` so structured progress (out_time_us=...)
        //    is written to stdout, giving us fine-grained percent values
        //    for a smooth progress bar.
        //  - `-loglevel warning -hide_banner` so stderr only carries
        //    real warnings/errors (not per-frame stats spam), keeping
        //    the TUI log panel clean.
        //  - stdout and stderr are both piped so ffmpeg cannot leak
        //    raw text onto the user's terminal and corrupt the TUI.
        let mut child = Command::new("ffmpeg")
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("warning")
            .arg("-progress")
            .arg("pipe:1")
            .arg("-ss")
            .arg(format!("{:.3}", start_time))
            .arg("-i")
            .arg(input_path)
            .arg("-t")
            .arg(format!("{:.3}", end_time - start_time))
            .arg("-c")
            .arg("copy")
            .arg("-avoid_negative_ts")
            .arg("make_zero")
            .arg("-y")
            .arg(&output_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to execute FFmpeg: {}. Is ffmpeg installed and in PATH?",
                    e
                )
            })?;

        // --- Read ffmpeg's stdout (structured -progress data) ---
        // We only care about `out_time_us=...` for smooth progress, and
        // `progress=end` to know when ffmpeg has finished the part.
        if let Some(stdout) = child.stdout.take() {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("out_time_us=") {
                    if let Ok(us) = rest.parse::<i64>() {
                        let current_secs = us as f64 / 1_000_000.0;
                        let part_frac = (current_secs / part_duration).clamp(0.0, 1.0);
                        let overall = ((part - 1 - start_part) as f64 + part_frac)
                            / total_selected as f64
                            * 100.0;
                        let percent = overall.clamp(0.0, 100.0) as u32;
                        // Forward ONLY the percent (line: None) so the
                        // TUI updates the gauge smoothly without
                        // flooding the log panel with per-second lines.
                        progress_callback(SplitProgress {
                            part,
                            total_parts,
                            percent,
                            line: None,
                        });
                    }
                } else if trimmed == "progress=end" {
                    break;
                }
                // Other -progress keys (frame=, fps=, speed=...) are
                // intentionally ignored: we already have smooth
                // percent from out_time_us, and those lines would
                // otherwise spam the log panel.
            }
        }

        // --- Drain ffmpeg's stderr (warnings/errors) ---
        // With `-loglevel warning` this is normally tiny, but we still
        // need to read it to (a) avoid filling the OS pipe buffer and
        // (b) forward any real warning to the TUI log panel.
        if let Some(stderr) = child.stderr.take() {
            let reader = BufReader::new(stderr);
            for line in reader.lines() {
                let raw = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                let cleaned = sanitize_log_line(&raw);
                if cleaned.is_empty() {
                    continue;
                }
                progress_callback(SplitProgress {
                    part,
                    total_parts,
                    percent: pct,
                    line: Some(cleaned),
                });
            }
        }

        let status = child
            .wait()
            .map_err(|e| format!("Failed to wait on FFmpeg: {}", e))?;

        if !status.success() {
            // Clean up partial file
            let _ = std::fs::remove_file(&output_path);
            return Err(format!("FFmpeg failed to split part {}", part));
        }

        // Update manifest
        manifest.completed_parts.push(part);
        manifest.completed_parts.sort();
        manifest.completed_parts.dedup();
        manifest.total_parts = total_parts;
        crate::manifest::save_manifest(output_dir, manifest);

        completed.push(part);

        let pct_done =
            ((part.saturating_sub(start_part) + 1) as f64 / total_selected as f64 * 100.0) as u32;
        progress_callback(SplitProgress {
            part,
            total_parts,
            percent: pct_done,
            line: Some(format!("Completed part {}/{}", part, end_part)),
        });
    }

    Ok(SplitResult {
        completed,
        skipped_existing,
        skipped_history,
    })
}

/// Strip control characters (notably `\r`, which ffmpeg uses to
/// overwrite the same line for live progress, causing words to
/// visually collide) and collapse runs of whitespace so log lines
/// read cleanly in the TUI panel.
fn sanitize_log_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if (c as u32) < 0x20 {
            // Drop other control characters silently.
        } else {
            prev_space = false;
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// Reads the duration of a media file using ffprobe.
pub fn get_duration_seconds(input_path: &Path) -> Result<f64, String> {
    let output = Command::new("ffprobe")
        .arg("-v")
        .arg("error")
        .arg("-show_entries")
        .arg("format=duration")
        .arg("-of")
        .arg("default=noprint_wrappers=1:nokey=1")
        .arg(input_path)
        .output()
        .map_err(|e| format!("Failed to execute ffprobe: {}. Is ffmpeg/ffprobe installed and in your PATH?", e))?;

    if !output.status.success() {
        return Err(format!(
            "FFprobe execution failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    let duration_str = String::from_utf8_lossy(&output.stdout).trim().to_string();

    duration_str
        .parse::<f64>()
        .map_err(|e| format!("Failed to parse duration '{}' from ffprobe: {}", duration_str, e))
}

/// Fetches video properties needed for the split session setup.
pub fn get_video_properties(input_path: &Path) -> Result<(u32, f64), String> {
    let duration = get_duration_seconds(input_path)?;
    let total_parts = ((duration / 600.0).ceil() as u32).max(1);
    Ok((total_parts, duration))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_log_line_strips_carriage_returns() {
        // \r is the main culprit for "words overlapping" — ffmpeg uses
        // it to overwrite the same line. It must be removed (collapsed
        // to a space) so the line reads as a single clean sentence.
        let cleaned = sanitize_log_line("frame= 123\rframe= 456\rframe= 789");
        assert!(!cleaned.contains('\r'));
        assert!(cleaned.starts_with("frame="));
    }

    #[test]
    fn test_sanitize_log_line_drops_control_chars() {
        let cleaned = sanitize_log_line("hello\x00\x01\x02 world");
        assert_eq!(cleaned, "hello world");
    }

    #[test]
    fn test_sanitize_log_line_collapses_whitespace() {
        let cleaned = sanitize_log_line("a\t\tb   c");
        assert_eq!(cleaned, "a b c");
    }

    #[test]
    fn test_sanitize_log_line_preserves_meaningful_text() {
        let cleaned = sanitize_log_line("[mp4 @ 0x55aabb] non-monotonous DTS");
        assert_eq!(cleaned, "[mp4 @ 0x55aabb] non-monotonous DTS");
    }
}
