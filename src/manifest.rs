use serde::{Serialize, Deserialize};
use std::path::{Path, PathBuf};
use std::fs;

/// Represents the state of a video split session.
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct Manifest {
    /// Total number of parts the video is split into.
    pub total_parts: u32,
    /// Parts that have been successfully split and saved.
    pub completed_parts: Vec<u32>,
    /// Parts that were skipped because they already exist on disk.
    pub skipped_existing: Vec<u32>,
    /// Parts that were skipped due to history (previously completed).
    pub skipped_history: Vec<u32>,
}

/// Result of a split operation
pub struct SplitResult {
    pub completed: Vec<u32>,
    pub skipped_existing: Vec<u32>,
    pub skipped_history: Vec<u32>,
}

/// Represents progress information during a split operation.
pub struct SplitProgress {
    pub part: u32,
    pub total_parts: u32,
    pub percent: u32,
    pub line: Option<String>,
}

/// Loads a manifest from the output folder, or creates a new one.
pub fn load_manifest(output_folder: &Path, input_path: &Path, total_parts: u32) -> Manifest {
    let manifest_path = output_folder.join("split_manifest.json");

    if let Ok(content) = fs::read_to_string(&manifest_path) {
        if let Ok(mut manifest) = serde_json::from_str::<Manifest>(&content) {
            manifest.total_parts = total_parts;
            return manifest;
        }
    }

    Manifest {
        total_parts,
        completed_parts: Vec::new(),
        skipped_existing: Vec::new(),
        skipped_history: Vec::new(),
    }
}

/// Saves the manifest to the output folder.
pub fn save_manifest(output_folder: &Path, manifest: &mut Manifest) {
    let manifest_path = output_folder.join("split_manifest.json");

    if let Ok(content) = serde_json::to_string_pretty(manifest) {
        let _ = fs::write(&manifest_path, content);
    }
}

/// Determines which parts already exist on disk and which are missing.
pub fn get_existing_and_missing_parts(output_folder: &Path, total_parts: u32) -> (Vec<u32>, Vec<u32>) {
    let mut existing = Vec::new();

    for part in 1..=total_parts {
        let part_path = output_folder.join(format!("part_{:03}.mkv", part));
        if part_path.exists() {
            existing.push(part);
        }
    }

    let mut missing: Vec<u32> = (1..=total_parts).collect();
    missing.retain(|&p| !existing.contains(&p));

    (existing, missing)
}

// ----------------------------------------------------------
// Unit Tests
// ----------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    /// Helper: create a unique temporary directory for a test.
    fn make_temp_dir(name: &str) -> PathBuf {
        let mut dir = env::temp_dir();
        dir.push(format!(
            "tensplitter_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        dir
    }

    #[test]
    fn test_get_existing_and_missing_parts_all_missing() {
        let dir = make_temp_dir("all_missing");
        let (existing, missing) = get_existing_and_missing_parts(&dir, 5);
        assert!(existing.is_empty(), "no parts should exist");
        assert_eq!(missing, vec![1, 2, 3, 4, 5]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_get_existing_and_missing_parts_some_exist() {
        let dir = make_temp_dir("some_exist");
        // Create part_002.mkv and part_004.mkv
        fs::write(dir.join("part_002.mkv"), b"fake").unwrap();
        fs::write(dir.join("part_004.mkv"), b"fake").unwrap();

        let (existing, missing) = get_existing_and_missing_parts(&dir, 5);
        assert_eq!(existing, vec![2, 4]);
        assert_eq!(missing, vec![1, 3, 5]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_get_existing_and_missing_parts_all_exist() {
        let dir = make_temp_dir("all_exist");
        for i in 1..=3 {
            fs::write(dir.join(format!("part_{:03}.mkv", i)), b"fake").unwrap();
        }

        let (existing, missing) = get_existing_and_missing_parts(&dir, 3);
        assert_eq!(existing, vec![1, 2, 3]);
        assert!(missing.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_get_existing_and_missing_parts_zero_total() {
        let dir = make_temp_dir("zero_total");
        let (existing, missing) = get_existing_and_missing_parts(&dir, 0);
        assert!(existing.is_empty());
        assert!(missing.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_manifest_save_and_load_roundtrip() {
        let dir = make_temp_dir("save_load");
        let mut manifest = Manifest {
            total_parts: 7,
            completed_parts: vec![1, 3, 5],
            skipped_existing: vec![2],
            skipped_history: vec![4, 6, 7],
        };

        save_manifest(&dir, &mut manifest);
        let loaded = load_manifest(&dir, Path::new("dummy.mkv"), 7);

        assert_eq!(loaded.total_parts, 7);
        assert_eq!(loaded.completed_parts, vec![1, 3, 5]);
        assert_eq!(loaded.skipped_existing, vec![2]);
        assert_eq!(loaded.skipped_history, vec![4, 6, 7]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_manifest_load_creates_default_when_missing() {
        let dir = make_temp_dir("default_load");
        let loaded = load_manifest(&dir, Path::new("dummy.mkv"), 4);

        assert_eq!(loaded.total_parts, 4);
        assert!(loaded.completed_parts.is_empty());
        assert!(loaded.skipped_existing.is_empty());
        assert!(loaded.skipped_history.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_manifest_default() {
        let m = Manifest::default();
        assert_eq!(m.total_parts, 0);
        assert!(m.completed_parts.is_empty());
        assert!(m.skipped_existing.is_empty());
        assert!(m.skipped_history.is_empty());
    }
}
