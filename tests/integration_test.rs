//! Integration tests for the `tensplitter` library.
//!
//! These tests exercise the public API end-to-end without depending on
//! the TUI binary. They use temporary directories for filesystem isolation.

use std::fs;
use std::path::PathBuf;

use tensplitter::manifest::{
    get_existing_and_missing_parts, load_manifest, save_manifest, Manifest,
};

/// Create a unique temporary directory for a test.
fn make_temp_dir(name: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "tensplitter_integration_test_{}_{}",
        name,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("failed to create temp dir");
    dir
}

#[test]
fn integration_full_manifest_cycle() {
    let dir = make_temp_dir("full_cycle");

    // Simulate parts 1..=6, with parts 2 and 5 already on disk.
    fs::write(dir.join("part_002.mkv"), b"segment-2").unwrap();
    fs::write(dir.join("part_005.mkv"), b"segment-5").unwrap();

    // Load (should be empty since no manifest.json exists yet).
    let mut manifest = load_manifest(&dir, PathBuf::from("input.mkv").as_path(), 6);
    assert_eq!(manifest.total_parts, 6);

    // Determine which parts need to be processed.
    let (existing, missing) = get_existing_and_missing_parts(&dir, 6);
    assert_eq!(existing, vec![2, 5]);
    assert_eq!(missing, vec![1, 3, 4, 6]);

    // Pretend we successfully split parts 1 and 3.
    manifest.completed_parts.push(1);
    manifest.completed_parts.push(3);
    manifest.completed_parts.sort();
    manifest.completed_parts.dedup();

    // Save and reload.
    save_manifest(&dir, &mut manifest);
    let reloaded = load_manifest(&dir, PathBuf::from("input.mkv").as_path(), 6);

    assert_eq!(reloaded.total_parts, 6);
    assert_eq!(reloaded.completed_parts, vec![1, 3]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn integration_manifest_persists_across_loads() {
    let dir = make_temp_dir("persists");

    // First "session" — create and save.
    let mut m1 = Manifest {
        total_parts: 4,
        completed_parts: vec![1, 2],
        skipped_existing: vec![],
        skipped_history: vec![3, 4],
    };
    save_manifest(&dir, &mut m1);

    // Second "session" — load and verify nothing was lost.
    let m2 = load_manifest(&dir, PathBuf::from("other.mkv").as_path(), 4);
    assert_eq!(m2.total_parts, 4);
    assert_eq!(m2.completed_parts, vec![1, 2]);
    assert_eq!(m2.skipped_history, vec![3, 4]);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn integration_existing_and_missing_disjoint() {
    let dir = make_temp_dir("disjoint");
    fs::write(dir.join("part_001.mkv"), b"x").unwrap();
    fs::write(dir.join("part_003.mkv"), b"x").unwrap();
    fs::write(dir.join("part_005.mkv"), b"x").unwrap();

    let (existing, missing) = get_existing_and_missing_parts(&dir, 6);

    // Existing and missing must be disjoint.
    for &e in &existing {
        assert!(!missing.contains(&e), "{} should not be in missing", e);
    }
    // Together they must cover 1..=total_parts.
    let mut all: Vec<u32> = existing.iter().chain(missing.iter()).copied().collect();
    all.sort();
    assert_eq!(all, vec![1, 2, 3, 4, 5, 6]);

    let _ = fs::remove_dir_all(&dir);
}
