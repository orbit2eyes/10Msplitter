# 10MINsplitter — Rust Edition

A desktop application to split large video files into 10-minute MP4 segments using FFmpeg.
Rust rewrite of the original Python/Tkinter version.

## Features

- **Video Splitting**: Automatically divides video files (MKV, MP4, MOV, AVI) into 10-minute MP4 parts without re-encoding (`-c copy`).
- **Resumable Process**: Tracks completed, existing, and missing segments using a `split_manifest.json` file.
- **Preview & History**: Before splitting, see a breakdown of existing parts, missing parts, and parts completed in history. Select a custom range of parts to split.
- **Hidden Capture**: Runs FFmpeg processes without spawning intrusive console windows on Windows.
- **Drag & Drop**: Drag a video file onto the window to select it.
- **CLI Args**: Pass video path and output directory as command-line arguments.
- **Single Binary**: Standalone `.exe`, no Python or runtime required.

## Requirements

- **FFmpeg & FFprobe**: Must be installed and accessible via your system's PATH.

## Usage

```bash
# Run with GUI (select files interactively)
10MINsplitter.exe

# Run with CLI arguments (video path + output dir)
10MINsplitter.exe "E:\Videos\movie.mkv" "E:\RECS"
```

## Building

```bash
cargo build --release
```

The standalone `.exe` will be at `target/release/10MINsplitter.exe`.

## Project Structure

```
src/
├── lib.rs          # Crate root — re-exports shared modules
├── main.rs         # eframe/egui GUI, app state, event loop
├── worker.rs       # Background worker thread + channel plumbing
├── split.rs        # FFmpeg probe + split engine with progress parsing
├── manifest.rs     # split_manifest.json load/save
└── settings.rs     # settings.json load/save
```