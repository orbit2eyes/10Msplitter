//! Headless smoke test: runs the actual split engine (the same one the GUI uses)
//! against the test_input.mp4 file. Exits 0 on success, prints progress to stdout.
//!
//! Usage: cargo run --example headless_smoke

use std::path::PathBuf;
use std::time::Instant;

use tensplitter::manifest;
use tensplitter::split;

fn main() {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let input = workspace.join("test_input.mp4");
    if !input.exists() {
        eprintln!("test_input.mp4 not found in {}", workspace.display());
        eprintln!("Generate it with:");
        eprintln!("  ffmpeg -y -f lavfi -i testsrc=duration=1320:size=320x240:rate=30 \\");
        eprintln!("    -c:v libx264 -preset ultrafast -pix_fmt yuv420p test_input.mp4");
        std::process::exit(2);
    }

    let output_dir = workspace.join("test_output");
    if output_dir.exists() {
        std::fs::remove_dir_all(&output_dir).ok();
    }
    std::fs::create_dir_all(&output_dir).unwrap();

    println!("Input:  {}", input.display());
    println!("Output: {}", output_dir.display());

    let total_duration: f64 = match split::get_duration_seconds(&input) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("ffprobe failed: {}", e);
            std::process::exit(1);
        }
    };
    let total_parts = ((total_duration / 600.0).ceil() as u32).max(1);
    println!("Duration: {:.1}s, total parts: {}", total_duration, total_parts);

    // The split engine expects an output_folder that already exists and may contain
    // a manifest. The "headless" entry point of the GUI uses
    // {input_stem}_segments as the folder name.
    let base_name = input.file_stem().unwrap().to_string_lossy();
    let output_folder = output_dir.join(format!("{}_segments", base_name));
    std::fs::create_dir_all(&output_folder).unwrap();

    let mut m = manifest::load_manifest(&output_folder, &input, total_parts);
    manifest::save_manifest(&output_folder, &mut m);

    let start = Instant::now();
    let result = split::split_selected_parts(
        &input,
        &output_folder,
        1,
        total_parts,
        total_parts,
        total_duration,
        &mut m,
        false, // don't skip history
        |progress| {
            if let Some(line) = progress.line {
                println!("[PART {:03}] {}", progress.part, line);
            } else if progress.percent % 25 == 0 {
                println!("[PART {:03}] {}%", progress.part, progress.percent);
            }
        },
    );
    let elapsed = start.elapsed();

    match result {
        Ok(r) => {
            println!();
            println!("Done in {:.1}s", elapsed.as_secs_f64());
            println!("Completed: {} parts", r.completed.len());
            println!("Skipped existing: {}", r.skipped_existing.len());
            println!("Skipped history: {}", r.skipped_history.len());

            // Verify part files exist with correct durations
            for part in 1..=total_parts {
                let name = format!("PART {:03}.mp4", part);
                let path = output_folder.join(&name);
                assert!(path.exists(), "missing: {}", path.display());
            }
            println!("All {} part files present.", total_parts);

            // Spot-check part 1 duration
            let p1 = output_folder.join("PART 001.mp4");
            let d = split::get_duration_seconds(&p1).unwrap();
            let expected = if total_parts > 1 { 600.0 } else { total_duration };
            assert!(
                (d - expected).abs() < 1.0,
                "PART 001.mp4 expected ~{:.0}s, got {:.1}s",
                expected,
                d
            );
            println!("PART 001.mp4 duration: {:.1}s (expected ~{:.0}s)", d, expected);

            // Verify manifest
            let json = std::fs::read_to_string(output_folder.join("split_manifest.json")).unwrap();
            assert!(json.contains("\"completed_parts\""));
            assert!(json.contains("\"segment_seconds\": 600"));
            println!("Manifest written and valid.");
            println!();
            println!("PASS");
        }
        Err(e) => {
            eprintln!("Split failed: {}", e);
            std::process::exit(1);
        }
    }
}
