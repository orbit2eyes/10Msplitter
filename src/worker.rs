use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use tensplitter::manifest;
use tensplitter::settings;
use tensplitter::split;

// Messages from the main thread to the worker thread
pub enum WorkerCommand {
    StartSplit {
        input_path: PathBuf,
        output_dir: PathBuf,
    },
    ConfirmRange {
        start_part: u32,
        end_part: u32,
        use_history_skip: bool,
    },
}

// Messages from the worker thread to the main thread
#[derive(Debug)]
pub enum WorkerEvent {
    /// ffprobe returned the duration
    DurationFound {
        total_duration: f64,
        total_parts: u32,
    },
    /// Need user to pick start/end range (existing, missing, history data)
    ShowPreview {
        total_parts: u32,
        existing_parts: Vec<u32>,
        missing_parts: Vec<u32>,
        completed_parts: Vec<u32>,
        history_pending: Vec<u32>,
        output_folder: PathBuf,
    },
    /// Progress update from ffmpeg
    SplitProgress {
        part: u32,
        total_parts: u32,
        percent: u32,
        line: Option<String>,
    },
    /// Split finished successfully
    SplitDone {
        completed: Vec<u32>,
        skipped_existing: Vec<u32>,
        skipped_history: Vec<u32>,
        output_folder: PathBuf,
    },
    /// Something went wrong
    Error(String),
}

/// State stashed between StartSplit (which does setup) and ConfirmRange (which runs the split)
struct Session {
    input_path: PathBuf,
    output_folder: PathBuf,
    total_parts: u32,
    total_duration: f64,
    manifest: manifest::Manifest,
}

pub struct Worker {
    cmd_tx: mpsc::Sender<WorkerCommand>,
    event_rx: mpsc::Receiver<WorkerEvent>,
}

impl Worker {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();

        thread::spawn(move || {
            let mut session: Option<Session> = None;

            loop {
                let cmd = match cmd_rx.recv() {
                    Ok(c) => c,
                    Err(_) => break, // sender dropped, exit thread
                };

                match cmd {
                    WorkerCommand::StartSplit {
                        input_path,
                        output_dir,
                    } => {
                        session = None; // clear any prior state

                        match run_setup(&input_path, &output_dir, &event_tx) {
                            Ok(s) => session = Some(s),
                            Err(e) => {
                                let _ = event_tx.send(WorkerEvent::Error(e));
                            }
                        }
                    }
                    WorkerCommand::ConfirmRange {
                        start_part,
                        end_part,
                        use_history_skip,
                    } => {
                        let s = match session.take() {
                            Some(s) => s,
                            None => {
                                let _ = event_tx.send(WorkerEvent::Error(
                                    "No active split session — start a new split first.".into(),
                                ));
                                continue;
                            }
                        };

                        let mut manifest = s.manifest;
                        let result = split::split_selected_parts(
                            &s.input_path,
                            &s.output_folder,
                            start_part,
                            end_part,
                            s.total_parts,
                            s.total_duration,
                            &mut manifest,
                            use_history_skip,
                            |progress| {
                                let _ = event_tx.send(WorkerEvent::SplitProgress {
                                    part: progress.part,
                                    total_parts: progress.total_parts,
                                    percent: progress.percent,
                                    line: progress.line,
                                });
                            },
                        );

                        match result {
                            Ok(r) => {
                                let _ = event_tx.send(WorkerEvent::SplitDone {
                                    completed: r.completed,
                                    skipped_existing: r.skipped_existing,
                                    skipped_history: r.skipped_history,
                                    output_folder: s.output_folder,
                                });
                            }
                            Err(e) => {
                                let _ = event_tx.send(WorkerEvent::Error(e));
                            }
                        }
                    }
                }
            }
        });

        Worker {
            cmd_tx,
            event_rx,
        }
    }

    pub fn start_split(&self, input_path: PathBuf, output_dir: PathBuf) {
        let _ = self
            .cmd_tx
            .send(WorkerCommand::StartSplit { input_path, output_dir });
    }

    pub fn confirm_range(&self, start: u32, end: u32, use_history_skip: bool) {
        let _ = self.cmd_tx.send(WorkerCommand::ConfirmRange {
            start_part: start,
            end_part: end,
            use_history_skip,
        });
    }

    pub fn poll_event(&self) -> Option<WorkerEvent> {
        match self.event_rx.try_recv() {
            Ok(ev) => Some(ev),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => None,
        }
    }
}

fn run_setup(
    input_path: &Path,
    output_dir: &Path,
    event_tx: &mpsc::Sender<WorkerEvent>,
) -> Result<Session, String> {
    // Step 1: Get duration
    let total_duration = split::get_duration_seconds(input_path).map_err(|e| {
        format!(
            "Failed to read video duration. Make sure ffprobe is installed.\n{}",
            e
        )
    })?;

    let total_parts = ((total_duration / 600.0).ceil() as u32).max(1);

    let _ = event_tx.send(WorkerEvent::DurationFound {
        total_duration,
        total_parts,
    });

    // Step 2: Create output folder (use existing if present)
    let base_name = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let default_folder = Path::new(output_dir).join(format!("{}_segments", base_name));

    let output_folder = if default_folder.exists() {
        default_folder
    } else {
        std::fs::create_dir_all(&default_folder)
            .map_err(|e| format!("Failed to create output folder: {}", e))?;
        default_folder
    };

    // Step 3: Load manifest
    let mut manifest = manifest::load_manifest(&output_folder, input_path, total_parts);
    manifest::save_manifest(&output_folder, &mut manifest);

    // Step 4: Check existing/missing
    let (existing_parts, missing_parts) =
        manifest::get_existing_and_missing_parts(&output_folder, total_parts);

    let history_completed = manifest.completed_parts.clone();
    let history_pending: Vec<u32> = (1..=total_parts)
        .filter(|p| !history_completed.contains(p))
        .collect();

    // Step 5: Persist last dirs
    let mut s = settings::load_settings();
    if let Some(parent) = input_path.parent() {
        s.last_video_dir = parent.to_string_lossy().to_string();
    }
    s.last_output_dir = output_dir.to_string_lossy().to_string();
    let _ = settings::save_settings(&s);

    // Step 6: Tell UI to show preview
    let _ = event_tx.send(WorkerEvent::ShowPreview {
        total_parts,
        existing_parts,
        missing_parts,
        completed_parts: history_completed,
        history_pending,
        output_folder: output_folder.clone(),
    });

    Ok(Session {
        input_path: input_path.to_path_buf(),
        output_folder,
        total_parts,
        total_duration,
        manifest,
    })
}
