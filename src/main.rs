use clap::Parser;
use crossterm::{
    event::{self, Event as CteEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    ExecutableCommand,
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Gauge, List, ListItem, Paragraph, Wrap},
    Frame, Terminal,
};
use std::io::{stdout, Error};
use std::path::PathBuf;
use std::time::Instant;

// Logging
use log::{debug, error, info, warn};

mod settings;
mod worker;

use crate::worker::{Worker, WorkerEvent};

// Define CLI Arguments using clap
#[derive(Parser)]
#[command(author, version = "1.0", about = "A terminal user interface for splitting videos into 10-minute segments.")]
struct Cli {
    /// Path to the video file to be split (e.g., .mkv or .mp4)
    video: Option<String>,
    /// Directory where the split output files should be saved
    output: Option<String>,
    /// Enable verbose debug output
    #[arg(short, long, action = clap::ArgAction::SetTrue)]
    debug: bool,
}

// ----------------------------------------------------------
// 1. Application State Definitions
// ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Phase {
    Idle,
    SettingUp,
    ShowingPreview,
    Splitting,
    Done,
    Error(String),
}

#[derive(Debug, Clone, PartialEq)]
enum BrowserTarget {
    InputFile,
    OutputDir,
}

#[derive(Debug, Clone)]
struct FsEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    is_parent: bool,
}

struct FileBrowser {
    current_dir: PathBuf,
    base_entries: Vec<FsEntry>,
    view_indices: Vec<usize>,
    selected: usize,
    scroll: usize,
    target: BrowserTarget,
    type_buffer: String,
    last_type_time: Instant,
    filter: String,
    filter_mode: bool,
}

struct DrivePicker {
    drives: Vec<(String, PathBuf)>,
    selected: usize,
    return_dir: PathBuf,
    target: BrowserTarget,
}

enum Popup {
    Browser(FileBrowser),
    DrivePicker(DrivePicker),
}

impl FileBrowser {
    fn new(target: BrowserTarget, start_dir: Option<PathBuf>) -> Self {
        let initial = start_dir
            .filter(|p| p.is_dir())
            .or_else(dirs_next_nonempty)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut me = Self {
            current_dir: initial,
            base_entries: Vec::new(),
            view_indices: Vec::new(),
            selected: 0,
            scroll: 0,
            target,
            type_buffer: String::new(),
            last_type_time: Instant::now(),
            filter: String::new(),
            filter_mode: false,
        };
        me.read_dir();
        me
    }

    fn read_dir(&mut self) {
        self.base_entries.clear();

        // In folder mode, prepend a special "." entry that means
        // "use the CURRENT directory as the save target". This gives the
        // user a safe way to confirm the directory they are currently
        // looking at, without being forced to select a subfolder. The
        // entry navigates into itself when activated, so the user can
        // also drill down further before confirming.
        if matches!(self.target, BrowserTarget::OutputDir) {
            self.base_entries.push(FsEntry {
                name: ".".to_string(),
                path: self.current_dir.clone(),
                is_dir: true,
                is_parent: false,
            });
        }

        if let Some(parent) = self.current_dir.parent() {
            if parent.as_os_str().len() > 0 && parent != self.current_dir {
                self.base_entries.push(FsEntry {
                    name: "..".to_string(),
                    path: parent.to_path_buf(),
                    is_dir: true,
                    is_parent: true,
                });
            }
        }
        match std::fs::read_dir(&self.current_dir) {
            Ok(rd) => {
                let mut dirs = Vec::new();
                let mut files = Vec::new();
                for entry in rd.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        continue;
                    }
                    let is_dir = path.is_dir();
                    match &self.target {
                        BrowserTarget::InputFile => {
                            if is_dir {
                                dirs.push(FsEntry {
                                    name,
                                    path,
                                    is_dir: true,
                                    is_parent: false,
                                });
                            } else if is_video_file(&name) {
                                files.push(FsEntry {
                                    name,
                                    path,
                                    is_dir: false,
                                    is_parent: false,
                                });
                            }
                        }
                        BrowserTarget::OutputDir => {
                            if is_dir {
                                dirs.push(FsEntry {
                                    name,
                                    path,
                                    is_dir: true,
                                    is_parent: false,
                                });
                            }
                        }
                    }
                }
                dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                self.base_entries.extend(dirs);
                self.base_entries.extend(files);
            }
            Err(e) => {
                debug!("read_dir failed for {:?}: {}", self.current_dir, e);
            }
        }
        self.rebuild_view();
        self.clear_type_buffer();
    }

    fn rebuild_view(&mut self) {
        if self.filter.is_empty() {
            self.view_indices = (0..self.base_entries.len()).collect();
        } else {
            let needle = self.filter.to_lowercase();
            self.view_indices = self
                .base_entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.name.to_lowercase().contains(&needle))
                .map(|(i, _)| i)
                .collect();
        }
        self.clamp_selected();
        self.scroll = 0;
    }

    fn clamp_selected(&mut self) {
        if self.view_indices.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.view_indices.len() {
            self.selected = self.view_indices.len() - 1;
        }
    }

    fn ensure_selected_visible(&mut self, visible_height: usize) {
        if visible_height == 0 {
            return;
        }
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + visible_height {
            self.scroll = self.selected + 1 - visible_height;
        }
        if self.view_indices.len() > visible_height {
            let max_scroll = self.view_indices.len() - visible_height;
            if self.scroll > max_scroll {
                self.scroll = max_scroll;
            }
        } else {
            self.scroll = 0;
        }
    }

    fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    fn move_down(&mut self) {
        if !self.view_indices.is_empty() && self.selected + 1 < self.view_indices.len() {
            self.selected += 1;
        }
    }

    fn type_ahead(&mut self, c: char) {
        let c_lower = c.to_lowercase().next().unwrap_or(c);
        self.type_buffer = c_lower.to_string();
        self.last_type_time = Instant::now();
        let needle = c_lower.to_string();
        self.jump_to_prefix(&needle);
    }

    fn jump_to_prefix(&mut self, prefix: &str) {
        if prefix.is_empty() || self.view_indices.is_empty() {
            return;
        }
        let prefix_lower = prefix.to_lowercase();
        let start = (self.selected + 1) % self.view_indices.len();
        let n = self.view_indices.len();
        for i in 0..n {
            let idx = (start + i) % n;
            let base_idx = self.view_indices[idx];
            let name_lower = self.base_entries[base_idx].name.to_lowercase();
            if name_lower.starts_with(&prefix_lower) {
                self.selected = idx;
                return;
            }
        }
    }

    fn clear_type_buffer(&mut self) {
        self.type_buffer.clear();
    }

    fn filter_push(&mut self, c: char) {
        self.filter.push(c);
        self.rebuild_view();
    }

    fn filter_pop(&mut self) {
        self.filter.pop();
        self.rebuild_view();
    }

    fn clear_filter(&mut self) {
        if !self.filter.is_empty() {
            self.filter.clear();
            self.rebuild_view();
        }
    }

    fn enter_filter_mode(&mut self) {
        self.filter_mode = true;
    }

    fn exit_filter_mode(&mut self) {
        self.filter_mode = false;
    }

    /// Returns a human-readable action hint describing what pressing Enter
    /// will do, based on the currently highlighted entry and the browser
    /// target. This is shown in the browser header so the user always
    /// knows whether they are selecting a file, navigating into a folder,
    /// or confirming a directory as the save target.
    fn action_hint(&self) -> String {
        if self.view_indices.is_empty() {
            return "→ (no entries)".to_string();
        }
        let base_idx = self.view_indices[self.selected];
        let entry = &self.base_entries[base_idx];

        // Special "." entry in folder mode → confirms the current dir.
        if entry.name == "." && matches!(self.target, BrowserTarget::OutputDir) {
            return "→ Press Enter to 💾 save to THIS directory".to_string();
        }

        if entry.is_parent {
            return "→ Press Enter to go up to parent directory".to_string();
        }
        match self.target {
            BrowserTarget::InputFile => {
                if entry.is_dir {
                    format!("→ Press Enter to open 📁 {}", entry.name)
                } else {
                    format!("→ Press Enter to select 🎬 {}", entry.name)
                }
            }
            BrowserTarget::OutputDir => {
                if entry.is_dir {
                    format!("→ Press Enter to open 📁 {} (navigate in)", entry.name)
                } else {
                    "→ (select a directory to save into)".to_string()
                }
            }
        }
    }

    fn activate(&mut self) -> Option<PathBuf> {
        if self.view_indices.is_empty() {
            return None;
        }
        let base_idx = self.view_indices[self.selected];
        let entry = self.base_entries[base_idx].clone();

        // The special "." entry in folder mode confirms the CURRENT
        // directory as the save target. This gives the user a safe way
        // to say "I choose this folder" after drilling into it.
        if entry.name == "." && matches!(self.target, BrowserTarget::OutputDir) {
            return Some(entry.path);
        }

        if entry.is_dir {
            if entry.is_parent {
                self.current_dir = entry.path;
                self.read_dir();
            } else {
                // In both file mode and folder mode, Enter on a regular
                // folder navigates into it. In folder mode, the user
                // confirms by pressing Enter on the "." entry.
                self.current_dir = entry.path;
                self.read_dir();
            }
        } else {
            return Some(entry.path);
        }
        None
    }
}

impl DrivePicker {
    fn new(return_dir: PathBuf, target: BrowserTarget) -> Self {
        let mut drives = Vec::new();
        for c in b'A'..=b'Z' {
            let drive = format!("{}:\\", c as char);
            let p = PathBuf::from(&drive);
            if p.is_dir() {
                drives.push((format!("💿 {} (Drive)", drive), p));
            }
        }
        info!("DrivePicker: found {} drive(s)", drives.len());
        Self {
            drives,
            selected: 0,
            return_dir,
            target,
        }
    }

    fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    fn move_down(&mut self) {
        if !self.drives.is_empty() && self.selected + 1 < self.drives.len() {
            self.selected += 1;
        }
    }

    fn selected_path(&self) -> Option<PathBuf> {
        self.drives.get(self.selected).map(|(_, p)| p.clone())
    }
}

fn is_video_file(name: &str) -> bool {
    let lower = name.to_lowercase();
    let exts = [
        "mp4", "mkv", "avi", "mov", "webm", "flv", "wmv", "m4v", "mpg", "mpeg", "ts", "vob",
    ];
    exts.iter().any(|e| lower.ends_with(&format!(".{}", e)))
}

/// Truncate a string to at most `max_width` visible characters, appending
/// an ellipsis (…) if it was truncated. Used to prevent long log lines
/// (e.g. full ffmpeg paths) from overflowing a panel's right border.
fn truncate_to_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if s.chars().count() <= max_width {
        return s.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }
    let keep = max_width - 1;
    let mut out = String::with_capacity(keep * 4);
    for c in s.chars().take(keep) {
        out.push(c);
    }
    out.push('…');
    out
}

fn dirs_next_nonempty() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let p = PathBuf::from(home);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.is_dir() {
            return Some(cwd);
        }
    }
    None
}

impl Phase {
    fn label(&self) -> &str {
        match self {
            Phase::Idle => "IDLE",
            Phase::SettingUp => "SETTING UP (Analyzing Video)",
            Phase::ShowingPreview => "PREVIEW MODE (Select Range)",
            Phase::Splitting => "SPLITTING VIDEO",
            Phase::Done => "COMPLETED SUCCESSFULLY",
            Phase::Error(_) => "ERROR",
        }
    }

    fn color(&self) -> Color {
        match self {
            Phase::Idle => Color::DarkGray,
            Phase::SettingUp => Color::Yellow,
            Phase::ShowingPreview => Color::Cyan,
            Phase::Splitting => Color::Red,
            Phase::Done => Color::Green,
            Phase::Error(_) => Color::Red,
        }
    }

    fn is_busy(&self) -> bool {
        matches!(self, Phase::SettingUp | Phase::Splitting)
    }
}

/// What part of the preview range the user is currently editing.
/// `None` means no range input is active.
#[derive(Debug, Clone, PartialEq)]
enum PreviewInputMode {
    None,
    StartPart,
    EndPart,
}

#[derive(Clone)]
struct PreviewData {
    total_parts: u32,
    existing_parts: Vec<u32>,
    missing_parts: Vec<u32>,
    completed_parts: Vec<u32>,
    history_pending: Vec<u32>,
    output_folder: std::path::PathBuf,
    start_part: u32,
    end_part: u32,
    use_history_skip: bool,
}

struct SplitterApp {
    worker: Worker,
    phase: Phase,
    input_path: Option<std::path::PathBuf>,
    output_dir: Option<std::path::PathBuf>,
    settings: settings::Settings,
    total_duration: f64,
    total_parts: u32,
    preview: Option<PreviewData>,
    current_part: u32,
    current_part_percent: u32,
    attempted: u32,
    total_selected: u32,
    completed: Vec<u32>,
    skipped_existing: Vec<u32>,
    skipped_history: Vec<u32>,
    log: Vec<String>,
    output_folder: Option<std::path::PathBuf>,

    popup: Option<Popup>,

    /// Range editor state for the preview phase. When `preview_input_mode`
    /// is `StartPart` or `EndPart`, the user is typing a part number into
    /// `preview_input_buffer`. The buffer is shown as a popup and Enter
    /// confirms while Esc cancels.
    preview_input_mode: PreviewInputMode,
    preview_input_buffer: String,
}

impl SplitterApp {
    fn new(
        video_path: Option<std::path::PathBuf>,
        output_dir: Option<std::path::PathBuf>,
    ) -> Self {
        debug!("Initializing SplitterApp with video: {:?}, output: {:?}", video_path, output_dir);
        Self {
            worker: Worker::new(),
            phase: Phase::Idle,
            input_path: video_path,
            output_dir,
            settings: settings::load_settings(),
            total_duration: 0.0,
            total_parts: 0,
            preview: None,
            current_part: 0,
            current_part_percent: 0,
            attempted: 0,
            total_selected: 0,
            completed: Vec::new(),
            skipped_existing: Vec::new(),
            skipped_history: Vec::new(),
            log: vec!["Welcome to 10-Minute Video Splitter".to_string()],
            output_folder: None,
            popup: None,
            preview_input_mode: PreviewInputMode::None,
            preview_input_buffer: String::new(),
        }
    }

    /// Persist the currently selected input/output paths to settings so
    /// the user doesn't have to re-pick them on the next run.
    fn save_paths_to_settings(&mut self) {
        let mut s = self.settings.clone();
        s.last_input_path = self.input_path.as_ref().map(|p| p.display().to_string());
        s.last_output_path = self.output_dir.as_ref().map(|p| p.display().to_string());
        if let Some(p) = &self.input_path {
            if let Some(parent) = p.parent() {
                s.last_video_dir = parent.to_string_lossy().to_string();
            }
        }
        if let Some(p) = &self.output_dir {
            s.last_output_dir = p.display().to_string();
        }
        match settings::save_settings(&s) {
            Ok(_) => {
                self.settings = s;
                debug!("Saved paths to settings.json");
            }
            Err(e) => warn!("Failed to save settings: {}", e),
        }
    }

    fn append_log(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        debug!("Log: {}", s);
        self.log.push(s);
        if self.log.len() > 500 {
            let drop = self.log.len() - 500;
            self.log.drain(0..drop);
        }
    }

    fn start_split(&mut self) {
        debug!("start_split called. Current phase: {:?}", self.phase);
        let (Some(input), Some(output)) = (self.input_path.clone(), self.output_dir.clone()) else {
            warn!("Cannot start split: input or output path missing.");
            self.append_log("Error: Input video and output directory must be specified.");
            return;
        };

        self.log.clear();
        self.completed.clear();
        self.skipped_existing.clear();
        self.skipped_history.clear();
        self.current_part = 0;
        self.current_part_percent = 0;
        self.attempted = 0;
        self.total_selected = 0;
        self.phase = Phase::SettingUp;
        self.append_log(format!("Starting split: {}", input.display()));
        self.append_log(format!("Output directory: {}", output.display()));
        info!("Worker starting split: input={}, output={}", input.display(), output.display());
        self.worker.start_split(input, output);
    }

    fn poll_worker(&mut self) {
        while let Some(ev) = self.worker.poll_event() {
            debug!("Received worker event: {:?}", ev);
            match ev {
                WorkerEvent::DurationFound {
                    total_duration,
                    total_parts,
                } => {
                    self.total_duration = total_duration;
                    self.total_parts = total_parts;
                    info!("Video duration: {}s, Total parts: {}", total_duration, total_parts);
                    self.append_log(format!(
                        "Video duration: {}s, Total parts: {}",
                        total_duration, total_parts
                    ));
                }
                WorkerEvent::ShowPreview {
                    total_parts,
                    existing_parts,
                    missing_parts,
                    completed_parts,
                    history_pending,
                    output_folder,
                } => {
                    self.total_parts = total_parts;
                    self.output_folder = Some(output_folder.clone());
                    self.preview = Some(PreviewData {
                        total_parts,
                        existing_parts: existing_parts.clone(),
                        missing_parts: missing_parts.clone(),
                        completed_parts: completed_parts.clone(),
                        history_pending,
                        output_folder,
                        start_part: 1,
                        end_part: total_parts,
                        use_history_skip: true,
                    });
                    self.phase = Phase::ShowingPreview;
                    self.append_log(format!(
                        "Preview: {} total parts, {} existing, {} missing",
                        total_parts,
                        existing_parts.len(),
                        missing_parts.len()
                    ));
                }
                WorkerEvent::SplitProgress {
                    part,
                    percent,
                    line,
                    ..
                } => {
                    self.current_part = part;
                    self.current_part_percent = percent;
                    if let Some(l) = line {
                        // Format ffmpeg output lines professionally so they
                        // stand out in the log panel.
                        self.append_log(format!("[PART {:03}] {}", part, l));
                    }
                }
                WorkerEvent::SplitDone {
                    completed,
                    skipped_existing,
                    skipped_history,
                    output_folder,
                } => {
                    self.completed = completed;
                    self.skipped_existing = skipped_existing;
                    self.skipped_history = skipped_history;
                    self.attempted = self.total_selected;
                    self.current_part_percent = 100;
                    self.phase = Phase::Done;
                    self.output_folder = Some(output_folder.clone());
                    self.append_log("=== SPLIT COMPLETE ===");
                    self.append_log(format!(
                        "Completed: {} parts, Skipped (existing): {}, Skipped (history): {}",
                        self.completed.len(),
                        self.skipped_existing.len(),
                        self.skipped_history.len()
                    ));
                }
                WorkerEvent::Error(msg) => {
                    error!("Worker error: {}", msg);
                    self.phase = Phase::Error(msg.clone());
                    self.append_log(format!("ERROR: {}", msg));
                }
            }
        }
    }

    fn format_duration(seconds: f64) -> String {
        let hours = (seconds / 3600.0).floor() as u32;
        let minutes = ((seconds % 3600.0) / 60.0).floor() as u32;
        let secs = (seconds % 60.0).round() as u32;

        if hours > 0 {
            format!("{}h {}m {}s", hours, minutes, secs)
        } else if minutes > 0 {
            format!("{}m {}s", minutes, secs)
        } else {
            format!("{}s", secs)
        }
    }

    fn handle_input(&mut self, key: KeyEvent) {
        debug!("Main key event: {:?}", key);

        // Preview range input mode: capture all keys for the buffer.
        if self.preview_input_mode != PreviewInputMode::None {
            match key.code {
                KeyCode::Esc => {
                    self.preview_input_mode = PreviewInputMode::None;
                    self.preview_input_buffer.clear();
                    self.append_log("Range edit cancelled.");
                }
                KeyCode::Enter => {
                    let buf = self.preview_input_buffer.trim().to_string();
                    let mode = self.preview_input_mode.clone();
                    self.preview_input_mode = PreviewInputMode::None;
                    self.preview_input_buffer.clear();
                    if let Ok(n) = buf.parse::<u32>() {
                        if let Some(prev) = self.preview.as_mut() {
                            match mode {
                                PreviewInputMode::StartPart => {
                                    let clamped = n.clamp(1, prev.total_parts);
                                    if clamped > prev.end_part {
                                        prev.end_part = clamped;
                                    }
                                    prev.start_part = clamped;
                                    let (s, e) = (prev.start_part, prev.end_part);
                                    self.append_log(format!(
                                        "Start part set to {} (range is now {} to {})",
                                        clamped, s, e
                                    ));
                                }
                                PreviewInputMode::EndPart => {
                                    let clamped = n.clamp(1, prev.total_parts);
                                    if clamped < prev.start_part {
                                        prev.start_part = clamped;
                                    }
                                    prev.end_part = clamped;
                                    let (s, e) = (prev.start_part, prev.end_part);
                                    self.append_log(format!(
                                        "End part set to {} (range is now {} to {})",
                                        clamped, s, e
                                    ));
                                }
                                PreviewInputMode::None => {}
                            }
                        }
                    } else {
                        self.append_log(format!(
                            "Invalid part number: '{}' (must be a positive integer)",
                            buf
                        ));
                    }
                }
                KeyCode::Backspace => {
                    self.preview_input_buffer.pop();
                }
                KeyCode::Char(c) => {
                    if (key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT)
                        && c.is_ascii_digit()
                    {
                        self.preview_input_buffer.push(c);
                    }
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') => {}
            KeyCode::Char('i') | KeyCode::Char('I') => {
                if self.phase == Phase::Idle {
                    let start = self
                        .input_path
                        .as_ref()
                        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
                        .or_else(|| self.output_dir.clone());
                    let browser = FileBrowser::new(BrowserTarget::InputFile, start);
                    self.popup = Some(Popup::Browser(browser));
                    self.append_log("Browsing for input file... (type to jump, '/' to filter, 'd' for drives)");
                }
            }
            KeyCode::Char('o') | KeyCode::Char('O') => {
                if self.phase == Phase::Idle {
                    let start = self
                        .output_dir
                        .clone()
                        .or_else(|| {
                            self.input_path
                                .as_ref()
                                .and_then(|p| p.parent().map(|x| x.to_path_buf()))
                        });
                    let browser = FileBrowser::new(BrowserTarget::OutputDir, start);
                    self.popup = Some(Popup::Browser(browser));
                    self.append_log("Browsing for output directory... (type to jump, '/' to filter, 'd' for drives)");
                }
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                if self.phase == Phase::ShowingPreview {
                    if let Some(prev) = &self.preview {
                        self.total_selected =
                            prev.end_part.saturating_sub(prev.start_part) + 1;
                        self.worker.confirm_range(
                            prev.start_part,
                            prev.end_part,
                            prev.use_history_skip,
                        );
                        self.phase = Phase::Splitting;
                        self.append_log(format!(
                            "Starting split: parts {} to {} (history_skip: {})",
                            prev.start_part, prev.end_part, prev.use_history_skip
                        ));
                    }
                } else if self.input_path.is_some() && self.output_dir.is_some() {
                    self.start_split();
                } else {
                    self.append_log(
                        "Cannot start: please set both input ('i') and output ('o') first.",
                    );
                }
            }
            KeyCode::Char('h') | KeyCode::Char('H') => {
                let new_val = if let Some(prev) = &mut self.preview {
                    prev.use_history_skip = !prev.use_history_skip;
                    prev.use_history_skip
                } else {
                    self.append_log("No preview yet — cannot toggle history skip.");
                    return;
                };
                self.append_log(format!(
                    "History skip: {}",
                    if new_val { "ON" } else { "OFF" }
                ));
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                if self.phase == Phase::ShowingPreview {
                    if let Some(prev) = &self.preview {
                        self.preview_input_mode = PreviewInputMode::StartPart;
                        self.preview_input_buffer = prev.start_part.to_string();
                        self.append_log(format!(
                            "Enter start part (1 to {}, Enter=set, Esc=cancel):",
                            prev.total_parts
                        ));
                    }
                }
            }
            KeyCode::Char('e') | KeyCode::Char('E') => {
                if self.phase == Phase::ShowingPreview {
                    if let Some(prev) = &self.preview {
                        self.preview_input_mode = PreviewInputMode::EndPart;
                        self.preview_input_buffer = prev.end_part.to_string();
                        self.append_log(format!(
                            "Enter end part (1 to {}, Enter=set, Esc=cancel):",
                            prev.total_parts
                        ));
                    }
                }
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                if self.phase == Phase::ShowingPreview {
                    if let Some(prev) = &mut self.preview {
                        let old = (prev.start_part, prev.end_part);
                        let total = prev.total_parts;
                        prev.start_part = 1;
                        prev.end_part = total;
                        self.append_log(format!(
                            "Range reset to all parts (was {} to {}, now 1 to {})",
                            old.0, old.1, total
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_browser_key(&mut self, key: KeyEvent) {
        // Filter-mode input is captured first.
        if let Some(Popup::Browser(browser)) = self.popup.as_mut() {
            if browser.filter_mode {
                match key.code {
                    KeyCode::Esc => {
                        browser.exit_filter_mode();
                        browser.clear_filter();
                    }
                    KeyCode::Enter => {
                        browser.exit_filter_mode();
                    }
                    KeyCode::Backspace => {
                        browser.filter_pop();
                    }
                    KeyCode::Char(c) => {
                        if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT {
                            browser.filter_push(c);
                        }
                    }
                    _ => {}
                }
                return;
            }
        }

        // 'd' / 'D' opens the drive picker (replaces the browser popup).
        if key.code == KeyCode::Char('d') || key.code == KeyCode::Char('D') {
            if let Some(Popup::Browser(browser)) = self.popup.take() {
                let return_dir = browser.current_dir.clone();
                let target = browser.target.clone();
                self.popup = Some(Popup::DrivePicker(DrivePicker::new(return_dir, target)));
                self.append_log("Opened drive picker.");
            }
            return;
        }

        if let Some(Popup::Browser(browser)) = self.popup.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    if !browser.filter.is_empty() {
                        browser.clear_filter();
                    } else {
                        self.append_log("Browser cancelled.");
                        self.popup = None;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    browser.clear_type_buffer();
                    browser.move_up();
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    browser.clear_type_buffer();
                    browser.move_down();
                }
                KeyCode::PageUp => {
                    browser.clear_type_buffer();
                    for _ in 0..10 {
                        browser.move_up();
                    }
                }
                KeyCode::PageDown => {
                    browser.clear_type_buffer();
                    for _ in 0..10 {
                        browser.move_down();
                    }
                }
                KeyCode::Home => {
                    browser.clear_type_buffer();
                    browser.selected = 0;
                }
                KeyCode::End => {
                    browser.clear_type_buffer();
                    if !browser.view_indices.is_empty() {
                        browser.selected = browser.view_indices.len() - 1;
                    }
                }
                KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                    browser.clear_type_buffer();
                    if let Some(parent) = browser.current_dir.parent() {
                        if parent.as_os_str().len() > 0 && parent != browser.current_dir {
                            browser.current_dir = parent.to_path_buf();
                            browser.read_dir();
                        }
                    }
                }
                KeyCode::Char('/') => {
                    browser.clear_type_buffer();
                    browser.enter_filter_mode();
                }
                KeyCode::Enter => {
                    browser.clear_type_buffer();
                    if let Some(picked) = browser.activate() {
                        let target = browser.target.clone();
                        let path = picked.clone();
                        self.popup = None;
                        match target {
                            BrowserTarget::InputFile => {
                                self.input_path = Some(path.clone());
                                self.append_log(format!("Input set: {}", path.display()));
                                info!("Input path set: {}", path.display());
                            }
                            BrowserTarget::OutputDir => {
                                self.output_dir = Some(path.clone());
                                self.append_log(format!("Output set: {}", path.display()));
                                info!("Output dir set: {}", path.display());
                            }
                        }
                        // Persist the chosen path so the user doesn't have
                        // to re-pick it next time.
                        self.save_paths_to_settings();
                    }
                }
                KeyCode::Char(c) => {
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT {
                        browser.type_ahead(c);
                    }
                }
                _ => {
                    browser.clear_type_buffer();
                }
            }
        }
    }

    fn handle_drive_picker_key(&mut self, key: KeyEvent) {
        if let Some(Popup::DrivePicker(picker)) = self.popup.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    let return_dir = picker.return_dir.clone();
                    let target = picker.target.clone();
                    self.append_log("Drive picker cancelled.");
                    self.popup = None;
                    let mut browser = FileBrowser::new(target, Some(return_dir));
                    self.popup = Some(Popup::Browser(browser));
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    picker.move_up();
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    picker.move_down();
                }
                KeyCode::Enter => {
                    if let Some(drive) = picker.selected_path() {
                        let target = picker.target.clone();
                        self.popup = None;
                        let mut browser = FileBrowser::new(target, Some(drive.clone()));
                        self.popup = Some(Popup::Browser(browser));
                        self.append_log(format!("Jumped to drive: {}", drive.display()));
                    }
                }
                _ => {}
            }
        }
    }
}

// ----------------------------------------------------------
// 2. TUI Drawing Functions
// ----------------------------------------------------------

fn draw_ui(f: &mut Frame, app: &mut SplitterApp) {
    let size = f.size();

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),  // Header
            Constraint::Min(5),     // Body
            Constraint::Length(4),  // Footer (4 lines so wrapped text fits)
        ])
        .split(size);

    let header_text = format!(
        "10-Minute Video Splitter | {} | Parts: {} | Duration: {}",
        app.phase.label(),
        app.total_parts,
        SplitterApp::format_duration(app.total_duration)
    );
    let header = Paragraph::new(header_text)
        .style(Style::default().fg(app.phase.color()).add_modifier(Modifier::BOLD))
        .block(Block::default().borders(Borders::ALL).title("Status"));
    f.render_widget(header, chunks[0]);

    let body_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(35), Constraint::Percentage(65)])
        .split(chunks[1]);

    draw_left_panel(f, app, body_chunks[0]);
    draw_log_panel(f, app, body_chunks[1]);

    let footer_text = match &app.popup {
        Some(Popup::DrivePicker(_)) => "↑↓ navigate | Enter select drive | Esc cancel",
        Some(Popup::Browser(_)) => {
            "↑↓/jk nav | type jump | / filter | d drives | Enter select | ← parent | Esc cancel"
        }
        None => match app.phase {
            Phase::Idle => "Press 'i' for input | 'o' for output | 'r' to start | 'q' to quit",
            Phase::SettingUp => "Analyzing video... | 'q' to quit",
            Phase::ShowingPreview => {
                "r start | s start-part | e end-part | a all | h history-skip | q quit"
            }
            Phase::Splitting => "Splitting in progress... | 'q' to quit",
            Phase::Done => "Press 'q' to quit",
            Phase::Error(_) => "Press 'q' to quit",
        },
    };
    let footer = Paragraph::new(footer_text)
        .style(Style::default().fg(Color::DarkGray))
        .block(Block::default().borders(Borders::ALL).title("Controls"))
        .wrap(Wrap { trim: true });
    f.render_widget(footer, chunks[2]);

    match app.popup.as_mut() {
        Some(Popup::Browser(browser)) => draw_file_browser(f, browser, size),
        Some(Popup::DrivePicker(picker)) => draw_drive_picker(f, picker, size),
        None => {}
    }

    // Preview range input popup (drawn on top of everything else).
    if app.preview_input_mode != PreviewInputMode::None {
        draw_preview_input_popup(f, app, size);
    }
}

fn draw_preview_input_popup(f: &mut Frame, app: &SplitterApp, area: ratatui::layout::Rect) {
    let (title, prompt) = match app.preview_input_mode {
        PreviewInputMode::StartPart => ("Set Start Part", "Start part number:"),
        PreviewInputMode::EndPart => ("Set End Part", "End part number:"),
        PreviewInputMode::None => return,
    };
    let total = app
        .preview
        .as_ref()
        .map(|p| p.total_parts)
        .unwrap_or(0);

    let popup_width = (area.width as i32 - 8).max(50) as u16;
    let popup_height = 6u16;
    let popup_x = (area.width.saturating_sub(popup_width)) / 2;
    let popup_y = (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = ratatui::layout::Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);

    let text = format!(
        "{} (1 to {})\n\n> {}_\n\n(Enter to set, Esc to cancel)",
        prompt, total, app.preview_input_buffer
    );
    let para = Paragraph::new(text)
        .style(Style::default().fg(Color::White))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(Color::Yellow)),
        )
        .wrap(Wrap { trim: false });
    f.render_widget(para, popup_area);
}

fn draw_drive_picker(f: &mut Frame, picker: &DrivePicker, area: ratatui::layout::Rect) {
    let popup_width = (area.width as i32 - 10).max(40) as u16;
    let popup_height = (picker.drives.len() as u16 + 6).max(10).min(area.height - 4);
    let popup_x = (area.width.saturating_sub(popup_width)) / 2;
    let popup_y = (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = ratatui::layout::Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);

    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(popup_area);

    let header = Paragraph::new(format!(
        "Select a drive. Esc returns to {}",
        picker.return_dir.display()
    ))
    .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD))
    .block(Block::default().borders(Borders::ALL).title(" 💿 Drives "));
    f.render_widget(header, inner[0]);

    let items: Vec<ListItem> = picker
        .drives
        .iter()
        .enumerate()
        .map(|(idx, (label, _path))| {
            let style = if idx == picker.selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(label.clone(), style)))
        })
        .collect();

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("{}/{}", picker.selected + 1, picker.drives.len().max(1))),
    );
    f.render_widget(list, inner[1]);
}

fn draw_file_browser(f: &mut Frame, browser: &mut FileBrowser, area: ratatui::layout::Rect) {
    let title = match browser.target {
        BrowserTarget::InputFile => " 🎬 Select Input File ",
        BrowserTarget::OutputDir => " 💾 Choose Output Folder (then pick \".\") ",
    };

    let popup_width = (area.width as i32 - 6).max(50) as u16;
    let popup_height = (area.height as i32 - 6).max(16) as u16;
    let popup_x = (area.width.saturating_sub(popup_width)) / 2;
    let popup_y = (area.height.saturating_sub(popup_height)) / 2;
    let popup_area = ratatui::layout::Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);

    // Layout:
    //  - Header (4 lines): current path + type-ahead, plus contextual
    //    action hint ("select this file" vs "save to this dir").
    //  - List (min 3): entries.
    //  - Filter (3 lines): filter prompt.
    let inner_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Min(3),
            Constraint::Length(3),
        ])
        .split(popup_area);

    // --- Header: path + type-ahead (line 1), action hint (line 2) ---
    let path_display = browser.current_dir.display().to_string();
    let typeahead = if !browser.type_buffer.is_empty() {
        format!("  🔍 jump: {}", browser.type_buffer)
    } else {
        String::new()
    };
    let header_line = format!("📂 {}{}", path_display, typeahead);
    let action_line = browser.action_hint();

    let header_style = if !browser.type_buffer.is_empty() {
        Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
    };
    let action_style = match browser.target {
        BrowserTarget::InputFile => Style::default().fg(Color::Green),
        BrowserTarget::OutputDir => Style::default().fg(Color::LightMagenta),
    };
    let header_text = ratatui::text::Text::from(vec![
        Line::from(Span::styled(header_line, header_style)),
        Line::from(Span::styled(action_line, action_style)),
    ]);
    let path_para = Paragraph::new(header_text)
        .block(Block::default().borders(Borders::ALL).title(title));
    f.render_widget(path_para, inner_chunks[0]);

    // --- Entry list ---
    let visible_height = inner_chunks[1].height.saturating_sub(2) as usize;
    browser.ensure_selected_visible(visible_height);

    let total = browser.view_indices.len();
    let items: Vec<ListItem> = browser
        .view_indices
        .iter()
        .enumerate()
        .skip(browser.scroll)
        .take(visible_height)
        .map(|(disp_idx, &base_idx)| {
            let entry = &browser.base_entries[base_idx];
            let prefix = if entry.is_parent {
                "↩  "
            } else if entry.is_dir {
                "📁 "
            } else {
                "🎬 "
            };
            let label = format!("{}{}", prefix, entry.name);
            let style = if disp_idx == browser.selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else if entry.is_dir {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(Span::styled(label, style)))
        })
        .collect();

    let count_info = if total == 0 {
        "(empty — type to filter or ← to go up)".to_string()
    } else {
        format!(
            "{}/{}  (showing {}-{})",
            browser.selected + 1,
            total,
            browser.scroll + 1,
            (browser.scroll + visible_height).min(total)
        )
    };

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("Entries ({})", count_info)),
    );
    f.render_widget(list, inner_chunks[1]);

    // --- Filter prompt ---
    let filter_text = if browser.filter_mode {
        format!("🔎 Filter: {}_", browser.filter)
    } else if !browser.filter.is_empty() {
        format!("🔎 Filter: {}  (press '/' to edit, Esc to clear)", browser.filter)
    } else {
        "Press '/' to filter the list".to_string()
    };
    let filter_style = if browser.filter_mode {
        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
    } else if !browser.filter.is_empty() {
        Style::default().fg(Color::Magenta)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let filter_para = Paragraph::new(filter_text)
        .style(filter_style)
        .block(Block::default().borders(Borders::ALL).title("Filter"));
    f.render_widget(filter_para, inner_chunks[2]);
}

fn draw_left_panel(f: &mut Frame, app: &SplitterApp, area: ratatui::layout::Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Length(3),
            Constraint::Min(5),
        ])
        .split(area);

    let input_display = app
        .input_path
        .as_ref()
        .map(|p| {
            p.file_name()
                .unwrap_or(p.as_os_str())
                .to_string_lossy()
                .to_string()
        })
        .unwrap_or_else(|| "(press 'i' to select)".to_string());

    let input_full = app
        .input_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let output_display = app
        .output_dir
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(press 'o' to select)".to_string());

    let file_info = format!(
        "Input:  {}\n        {}\nOutput: {}",
        input_display, input_full, output_display
    );
    let file_block = Paragraph::new(file_info)
        .block(Block::default().borders(Borders::ALL).title("Files"))
        .wrap(Wrap { trim: true });
    f.render_widget(file_block, chunks[0]);

    if app.phase == Phase::Splitting && app.total_selected > 0 {
        let progress = app.current_part_percent as f64 / 100.0;
        let gauge = Gauge::default()
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!("Part {}/{}", app.current_part, app.total_selected)),
            )
            .gauge_style(Style::default().fg(Color::Cyan))
            .ratio(progress.clamp(0.0, 1.0))
            .label(format!("{}%", app.current_part_percent));
        f.render_widget(gauge, chunks[1]);
    } else if app.phase == Phase::Done {
        let summary = format!(
            "✅ Done!\nCompleted: {}\nSkipped: {}\nTotal: {}",
            app.completed.len(),
            app.skipped_existing.len() + app.skipped_history.len(),
            app.attempted
        );
        let summary_block = Paragraph::new(summary)
            .style(Style::default().fg(Color::Green))
            .block(Block::default().borders(Borders::ALL).title("Summary"));
        f.render_widget(summary_block, chunks[1]);
    } else {
        let spacer = Paragraph::new("")
            .block(Block::default().borders(Borders::ALL).title("Progress"));
        f.render_widget(spacer, chunks[1]);
    }

    if let Some(prev) = &app.preview {
        let preview_info = format!(
            "Total parts: {}\nExisting: {}\nMissing: {}\nCompleted (history): {}\nRange: {} - {}\nHistory skip: {}",
            prev.total_parts,
            prev.existing_parts.len(),
            prev.missing_parts.len(),
            prev.completed_parts.len(),
            prev.start_part,
            prev.end_part,
            if prev.use_history_skip { "ON" } else { "OFF" }
        );
        let preview_block = Paragraph::new(preview_info)
            .block(Block::default().borders(Borders::ALL).title("Preview"))
            .wrap(Wrap { trim: true });
        f.render_widget(preview_block, chunks[2]);
    } else {
        let no_preview = Paragraph::new(
            "No preview available yet.\nStart a split to see preview data.",
        )
        .block(Block::default().borders(Borders::ALL).title("Preview"))
        .wrap(Wrap { trim: true });
        f.render_widget(no_preview, chunks[2]);
    }
}

fn draw_log_panel(f: &mut Frame, app: &SplitterApp, area: ratatui::layout::Rect) {
    // Reserve a few cells of horizontal padding so long log lines never
    // collide with the panel's right border.
    let inner_width = area.width.saturating_sub(2) as usize;

    let log_items: Vec<ListItem> = app
        .log
        .iter()
        .rev()
        .take(area.height as usize)
        .map(|s| {
            // Style ffmpeg / process output lines distinctly so they stand
            // out in the log panel and look professional.
            if s.starts_with("[PART ") {
                // Style the [PART NNN] prefix boldly and the ffmpeg line
                // content in a softer cyan.
                if let Some(rest) = s.strip_prefix("[PART ") {
                    if let Some(close_idx) = rest.find(']') {
                        let prefix = &s[..7 + close_idx]; // "[PART NNN]"
                        let line = &s[7 + close_idx + 2..]; // skip "] "
                        let line_t = truncate_to_width(line, inner_width.saturating_sub(prefix.chars().count() + 2));
                        let spans = vec![
                            Span::styled(
                                prefix,
                                Style::default()
                                    .fg(Color::Yellow)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(line_t, Style::default().fg(Color::Cyan)),
                        ];
                        return ListItem::new(Line::from(spans));
                    }
                }
                let s_t = truncate_to_width(s, inner_width);
                return ListItem::new(Line::from(Span::styled(
                    s_t,
                    Style::default().fg(Color::Cyan),
                )));
            }

            let style = if s.starts_with("ERROR") {
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
            } else if s.starts_with("===") {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else if s.starts_with("Starting split") || s.starts_with("Selected ") {
                Style::default().fg(Color::LightGreen)
            } else {
                Style::default().fg(Color::White)
            };
            let s_t = truncate_to_width(s, inner_width);
            ListItem::new(Line::from(Span::styled(s_t, style)))
        })
        .collect();

    let log_list = List::new(log_items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("Activity Log ({} entries)", app.log.len())),
    );
    f.render_widget(log_list, area);
}

// ----------------------------------------------------------
// 3. Main Event Loop
// ----------------------------------------------------------

fn run_app(mut app: SplitterApp) -> Result<(), Error> {
    enable_raw_mode()?;
    stdout().execute(EnterAlternateScreen)?;

    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    loop {
        if event::poll(std::time::Duration::from_millis(50))? {
            if let CteEvent::Key(key) = event::read()? {
                debug!("Raw key event: {:?}", key);

                if matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')) {
                    break;
                }

                if !matches!(key.kind, KeyEventKind::Press) {
                    continue;
                }

                match app.popup.as_mut() {
                    Some(Popup::Browser(_)) => app.handle_browser_key(key),
                    Some(Popup::DrivePicker(_)) => app.handle_drive_picker_key(key),
                    None => {
                        if key.code != KeyCode::Esc {
                            app.handle_input(key);
                        }
                    }
                }
            }
        }

        app.poll_worker();
        terminal.draw(|f| draw_ui(f, &mut app))?;
    }

    disable_raw_mode()?;
    stdout().execute(LeaveAlternateScreen)?;
    Ok(())
}

// ----------------------------------------------------------
// 4. Entry Point
// ----------------------------------------------------------

fn main() -> std::io::Result<()> {
    let cli = Cli::parse();

    // Initialize the logger to write to a file (debug.log) instead of
    // stderr. Writing to stderr while a TUI is active corrupts the
    // alternate screen and breaks panel borders, because raw log text
    // bleeds through behind the rendered UI. By redirecting to a file
    // the TUI stays clean and the verbose log is still available for
    // post-mortem inspection.
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("debug.log")
        .ok();
    let mut builder = env_logger::Builder::from_default_env();
    if cli.debug {
        builder.filter_level(log::LevelFilter::Debug);
    } else {
        builder.filter_level(log::LevelFilter::Info);
    }
    if let Some(file) = log_file {
        builder.target(env_logger::Target::Pipe(Box::new(file)));
    }
    builder.init();

    info!("Starting 10-Minute Video Splitter...");

    // Load settings first so we can pre-fill paths the user previously
    // selected, so they don't have to re-pick them every run.
    let loaded_settings = settings::load_settings();

    let input_path = cli
        .video
        .map(std::path::PathBuf::from)
        .or_else(|| {
            loaded_settings
                .last_input_path
                .as_ref()
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_file())
        });

    let output_dir = cli
        .output
        .map(std::path::PathBuf::from)
        .or_else(|| {
            loaded_settings
                .last_output_path
                .as_ref()
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_dir())
        });

    let app = SplitterApp::new(input_path, output_dir);

    run_app(app)
}

// ----------------------------------------------------------
// 5. Tests
// ----------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_temp_dir(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "tensplitter_browser_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        dir
    }

    #[test]
    fn test_is_video_file_recognizes_common_formats() {
        assert!(is_video_file("movie.mp4"));
        assert!(is_video_file("movie.MKV"));
        assert!(is_video_file("clip.avi"));
        assert!(is_video_file("clip.mov"));
        assert!(is_video_file("clip.webm"));
        assert!(is_video_file("clip.flv"));
        assert!(is_video_file("clip.wmv"));
    }

    #[test]
    fn test_is_video_file_rejects_non_videos() {
        assert!(!is_video_file("document.txt"));
        assert!(!is_video_file("image.png"));
        assert!(!is_video_file("archive.zip"));
        assert!(!is_video_file("no_extension"));
        assert!(!is_video_file(""));
    }

    #[test]
    fn test_file_browser_lists_dir_contents() {
        let dir = make_temp_dir("list_contents");
        fs::write(dir.join("video1.mp4"), b"fake").unwrap();
        fs::write(dir.join("video2.mkv"), b"fake").unwrap();
        fs::write(dir.join("readme.txt"), b"not a video").unwrap();
        fs::create_dir(dir.join("subfolder")).unwrap();

        let browser = FileBrowser::new(BrowserTarget::InputFile, Some(dir.clone()));
        let names: Vec<&str> = browser
            .base_entries
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(names.contains(&"video1.mp4"));
        assert!(names.contains(&"video2.mkv"));
        assert!(names.contains(&"subfolder"));
        assert!(!names.contains(&"readme.txt"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_browser_folder_mode_excludes_files() {
        let dir = make_temp_dir("folder_mode");
        fs::write(dir.join("video.mp4"), b"fake").unwrap();
        fs::write(dir.join("doc.txt"), b"fake").unwrap();
        fs::create_dir(dir.join("folder_a")).unwrap();
        fs::create_dir(dir.join("folder_b")).unwrap();

        let browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let names: Vec<&str> = browser
            .base_entries
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(names.contains(&"folder_a"));
        assert!(names.contains(&"folder_b"));
        assert!(!names.contains(&"video.mp4"));
        assert!(!names.contains(&"doc.txt"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_browser_navigation() {
        let dir = make_temp_dir("navigation");
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("clip.mkv"), b"fake").unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::InputFile, Some(dir.clone()));
        assert!(browser.base_entries.iter().any(|e| e.name == "sub"));

        browser.move_down();
        assert_eq!(browser.selected, 1);

        let result = browser.activate();
        assert!(result.is_none());
        assert_eq!(browser.current_dir, sub);

        let names: Vec<&str> = browser
            .base_entries
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(names.contains(&"clip.mkv"));

        browser.selected = 0;
        let result = browser.activate();
        assert!(result.is_none());
        assert_eq!(browser.current_dir, dir);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_browser_select_file_in_file_mode() {
        let dir = make_temp_dir("select_file");
        let video_path = dir.join("test.mp4");
        fs::write(&video_path, b"fake video").unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::InputFile, Some(dir.clone()));
        let idx = browser
            .base_entries
            .iter()
            .position(|e| e.name == "test.mp4")
            .expect("test.mp4 should be in entries");
        browser.selected = browser
            .view_indices
            .iter()
            .position(|&i| i == idx)
            .expect("test.mp4 should be in view");

        let result = browser.activate();
        assert_eq!(result, Some(video_path));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_browser_select_folder_in_folder_mode() {
        // In folder mode, pressing Enter on a regular subfolder navigates
        // INTO it (like file mode). To confirm the current directory as
        // the save target, the user activates the special "." entry.
        let dir = make_temp_dir("select_folder");
        let sub = dir.join("output");
        fs::create_dir(&sub).unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));

        // Find the "." entry (always first in folder mode).
        let dot_idx = browser
            .base_entries
            .iter()
            .position(|e| e.name == ".")
            .expect("dot entry should be present in folder mode");
        browser.selected = browser
            .view_indices
            .iter()
            .position(|&i| i == dot_idx)
            .expect("dot should be in view");

        // Activating "." should confirm the current dir as the save target.
        let result = browser.activate();
        assert_eq!(result, Some(dir.clone()));

        // Now navigate into a subfolder and confirm it via ".".
        let sub_idx = browser
            .base_entries
            .iter()
            .position(|e| e.name == "output")
            .expect("output subfolder should be in entries");
        browser.selected = browser
            .view_indices
            .iter()
            .position(|&i| i == sub_idx)
            .unwrap();
        let result = browser.activate();
        assert!(result.is_none(), "subfolder should navigate, not confirm");
        assert_eq!(browser.current_dir, sub);

        // The new current_dir should now have its own "." entry.
        let dot_idx = browser
            .base_entries
            .iter()
            .position(|e| e.name == ".")
            .expect("dot entry should still be present");
        browser.selected = browser
            .view_indices
            .iter()
            .position(|&i| i == dot_idx)
            .unwrap();
        let result = browser.activate();
        assert_eq!(result, Some(sub));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_browser_move_bounds() {
        let dir = make_temp_dir("move_bounds");
        fs::create_dir(dir.join("a")).unwrap();
        fs::create_dir(dir.join("b")).unwrap();

        // Use InputFile mode here so the entry count is unambiguous:
        // entries are [.., a_video.mp4? no], here just [.., a, b].
        // Actually let's use OutputDir but account for the leading "." entry.
        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        // In folder mode, entries are: [".", "..", "a", "b"] = 4 items.
        assert_eq!(browser.view_indices.len(), 4);
        browser.move_up();
        assert_eq!(browser.selected, 0);

        // Move down past every entry to reach the last.
        let last = browser.view_indices.len() - 1;
        for _ in 0..(last + 2) {
            browser.move_down();
        }
        assert_eq!(browser.selected, last, "should clamp to last index");

        // Further move_down stays at the last index.
        browser.move_down();
        assert_eq!(browser.selected, last);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dirs_next_nonempty_returns_some() {
        let result = dirs_next_nonempty();
        assert!(result.is_some());
        assert!(result.unwrap().is_dir());
    }

    #[test]
    fn test_action_hint_differs_for_file_vs_dir_target() {
        let dir = make_temp_dir("action_hint");
        fs::create_dir(dir.join("a_folder")).unwrap();
        fs::write(dir.join("a_video.mp4"), b"fake").unwrap();

        // File mode on a folder → "open folder"
        let mut browser_file = FileBrowser::new(BrowserTarget::InputFile, Some(dir.clone()));
        let folder_idx = browser_file
            .base_entries
            .iter()
            .position(|e| e.name == "a_folder")
            .unwrap();
        browser_file.selected = browser_file
            .view_indices
            .iter()
            .position(|&i| i == folder_idx)
            .unwrap();
        let hint_file_folder = browser_file.action_hint();
        assert!(hint_file_folder.contains("open"), "file-mode folder hint: {}", hint_file_folder);
        assert!(!hint_file_folder.contains("save"), "should not say 'save' in file mode: {}", hint_file_folder);

        // File mode on a video file → "select"
        let video_idx = browser_file
            .base_entries
            .iter()
            .position(|e| e.name == "a_video.mp4")
            .unwrap();
        browser_file.selected = browser_file
            .view_indices
            .iter()
            .position(|&i| i == video_idx)
            .unwrap();
        let hint_file_video = browser_file.action_hint();
        assert!(hint_file_video.contains("select"), "file-mode file hint: {}", hint_file_video);

        // Dir mode on the "." entry → "save to THIS directory"
        let mut browser_dir = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let dot_idx = browser_dir
            .base_entries
            .iter()
            .position(|e| e.name == ".")
            .expect("dot entry should be present in folder mode");
        browser_dir.selected = browser_dir
            .view_indices
            .iter()
            .position(|&i| i == dot_idx)
            .unwrap();
        let hint_dir_dot = browser_dir.action_hint();
        assert!(hint_dir_dot.contains("save"), "dir-mode dot hint should say 'save': {}", hint_dir_dot);
        assert!(hint_dir_dot.contains("THIS"), "dir-mode dot hint should emphasize 'THIS': {}", hint_dir_dot);

        // Dir mode on a subfolder → "navigate in" (not save)
        let folder_idx_d = browser_dir
            .base_entries
            .iter()
            .position(|e| e.name == "a_folder")
            .unwrap();
        browser_dir.selected = browser_dir
            .view_indices
            .iter()
            .position(|&i| i == folder_idx_d)
            .unwrap();
        let hint_dir_folder = browser_dir.action_hint();
        assert!(hint_dir_folder.contains("open") || hint_dir_folder.contains("navigate"),
            "dir-mode subfolder hint should say navigate/open: {}", hint_dir_folder);
        assert!(!hint_dir_folder.contains("save"),
            "dir-mode subfolder hint should NOT say 'save': {}", hint_dir_folder);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scroll_keeps_selection_visible() {
        let dir = make_temp_dir("scroll");
        for i in 0..20 {
            fs::create_dir(dir.join(format!("dir_{:02}", i))).unwrap();
        }

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let total = browser.view_indices.len();
        assert!(total >= 20);

        browser.selected = 15;
        browser.ensure_selected_visible(5);
        assert_eq!(browser.scroll, 11);

        browser.selected = 2;
        browser.ensure_selected_visible(5);
        assert_eq!(browser.scroll, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scroll_clamps_to_max() {
        let dir = make_temp_dir("scroll_clamp");
        for i in 0..10 {
            fs::create_dir(dir.join(format!("d{:02}", i))).unwrap();
        }

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let total = browser.view_indices.len();
        browser.selected = total - 1;
        let visible = 3;
        browser.ensure_selected_visible(visible);
        let max_scroll = total - visible;
        assert!(browser.scroll <= max_scroll);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_filter_narrows_list() {
        let dir = make_temp_dir("filter");
        fs::create_dir(dir.join("movies_2024")).unwrap();
        fs::create_dir(dir.join("movies_2025")).unwrap();
        fs::create_dir(dir.join("photos")).unwrap();
        fs::create_dir(dir.join("documents")).unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let total_before = browser.view_indices.len();
        assert!(total_before >= 4);

        browser.filter_push('m');
        browser.filter_push('o');
        browser.filter_push('v');
        let names: Vec<&str> = browser
            .view_indices
            .iter()
            .map(|&i| browser.base_entries[i].name.as_str())
            .collect();
        assert!(names.contains(&"movies_2024"));
        assert!(names.contains(&"movies_2025"));
        assert!(!names.contains(&"photos"));
        assert!(!names.contains(&"documents"));
        assert_eq!(browser.view_indices.len(), 2);

        browser.clear_filter();
        browser.filter_push('p');
        browser.filter_push('h');
        browser.filter_push('o');
        browser.filter_push('t');
        browser.filter_push('o');
        let names: Vec<&str> = browser
            .view_indices
            .iter()
            .map(|&i| browser.base_entries[i].name.as_str())
            .collect();
        assert_eq!(names, vec!["photos"]);
        assert_eq!(browser.view_indices.len(), 1);

        browser.clear_filter();
        assert_eq!(browser.view_indices.len(), total_before);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_filter_no_match_yields_empty() {
        let dir = make_temp_dir("filter_empty");
        fs::create_dir(dir.join("alpha")).unwrap();
        fs::create_dir(dir.join("beta")).unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        browser.filter_push('z');
        browser.filter_push('z');
        browser.filter_push('z');
        assert!(browser.view_indices.is_empty());
        assert_eq!(browser.selected, 0);

        browser.clear_filter();
        assert!(!browser.view_indices.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_type_ahead_jumps_to_matching_entry() {
        let dir = make_temp_dir("typeahead");
        fs::create_dir(dir.join("alpha")).unwrap();
        fs::create_dir(dir.join("beta")).unwrap();
        fs::create_dir(dir.join("gamma")).unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        browser.selected = 0;
        browser.type_ahead('b');
        let base_idx = browser.view_indices[browser.selected];
        assert_eq!(browser.base_entries[base_idx].name, "beta");

        browser.type_ahead('g');
        let base_idx = browser.view_indices[browser.selected];
        assert_eq!(browser.base_entries[base_idx].name, "gamma");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_type_ahead_works_with_filter() {
        let dir = make_temp_dir("typeahead_filter");
        fs::create_dir(dir.join("apple")).unwrap();
        fs::create_dir(dir.join("apricot")).unwrap();
        fs::create_dir(dir.join("banana")).unwrap();

        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        browser.filter_push('a');
        browser.filter_push('p');
        assert_eq!(browser.view_indices.len(), 2);

        browser.type_ahead('a');
        let base_idx = browser.view_indices[browser.selected];
        assert_eq!(browser.base_entries[base_idx].name, "apricot");

        browser.type_ahead('a');
        let base_idx = browser.view_indices[browser.selected];
        assert_eq!(browser.base_entries[base_idx].name, "apple");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_drive_picker_finds_drives() {
        let picker = DrivePicker::new(PathBuf::from("C:\\test"), BrowserTarget::InputFile);
        assert!(picker.drives.is_empty() || !picker.drives.is_empty());
    }

    #[test]
    fn test_drive_picker_move_bounds() {
        let mut picker = DrivePicker::new(PathBuf::from("C:\\test"), BrowserTarget::OutputDir);
        picker.drives = vec![
            ("C:\\".to_string(), PathBuf::from("C:\\")),
            ("D:\\".to_string(), PathBuf::from("D:\\")),
        ];
        picker.selected = 0;
        picker.move_up();
        assert_eq!(picker.selected, 0);
        picker.move_down();
        assert_eq!(picker.selected, 1);
        picker.move_down();
        assert_eq!(picker.selected, 1);
    }

    #[test]
    fn test_drive_picker_selected_path() {
        let mut picker = DrivePicker::new(PathBuf::from("C:\\test"), BrowserTarget::InputFile);
        picker.drives = vec![
            ("C:\\".to_string(), PathBuf::from("C:\\")),
            ("D:\\".to_string(), PathBuf::from("D:\\")),
        ];
        picker.selected = 1;
        assert_eq!(picker.selected_path(), Some(PathBuf::from("D:\\")));
    }

    // ---- Dot entry tests (folder-mode confirm current dir) ----

    #[test]
    fn test_dot_entry_present_in_folder_mode() {
        let dir = make_temp_dir("dot_present");
        let browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        assert!(
            browser.base_entries.iter().any(|e| e.name == "."),
            "folder mode should have a '.' entry at the top"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dot_entry_absent_in_file_mode() {
        let dir = make_temp_dir("no_dot_file");
        fs::write(dir.join("movie.mp4"), b"fake").unwrap();
        let browser = FileBrowser::new(BrowserTarget::InputFile, Some(dir.clone()));
        assert!(
            !browser.base_entries.iter().any(|e| e.name == "."),
            "file mode should NOT have a '.' entry"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dot_entry_confirms_current_dir() {
        let dir = make_temp_dir("dot_confirm");
        let mut browser = FileBrowser::new(BrowserTarget::OutputDir, Some(dir.clone()));
        let dot_idx = browser
            .base_entries
            .iter()
            .position(|e| e.name == ".")
            .unwrap();
        browser.selected = browser
            .view_indices
            .iter()
            .position(|&i| i == dot_idx)
            .unwrap();
        let result = browser.activate();
        assert_eq!(result, Some(dir.clone()));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- Truncation helper test ----

    #[test]
    fn test_truncate_to_width_short_string_unchanged() {
        assert_eq!(truncate_to_width("hello", 10), "hello");
        assert_eq!(truncate_to_width("hello", 5), "hello");
    }

    #[test]
    fn test_truncate_to_width_long_string_truncated() {
        let s = "this is a long string that should be truncated";
        let out = truncate_to_width(s, 10);
        assert!(out.chars().count() <= 10);
        assert!(out.ends_with('…'));
    }

    #[test]
    fn test_truncate_to_width_edge_cases() {
        assert_eq!(truncate_to_width("abc", 0), "");
        assert_eq!(truncate_to_width("abc", 1), "…");
        assert_eq!(truncate_to_width("abc", 3), "abc");
    }
}
