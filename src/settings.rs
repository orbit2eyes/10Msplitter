use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

pub const SETTINGS_FILE: &str = "settings.json";

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct Settings {
    /// Parent directory of the last selected input video (legacy field).
    #[serde(default)]
    pub last_video_dir: String,
    /// Last selected output directory (legacy field).
    #[serde(default)]
    pub last_output_dir: String,
    /// Full path of the last selected input video file.
    #[serde(default)]
    pub last_input_path: Option<String>,
    /// Full path of the last selected output directory.
    #[serde(default)]
    pub last_output_path: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_video_dir: String::new(),
            last_output_dir: String::new(),
            last_input_path: None,
            last_output_path: None,
        }
    }
}

pub fn load_settings() -> Settings {
    if !Path::new(SETTINGS_FILE).exists() {
        return Settings::default();
    }
    match fs::read_to_string(SETTINGS_FILE) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(settings: &Settings) -> io::Result<()> {
    let text = serde_json::to_string_pretty(settings).unwrap_or_default();
    fs::write(SETTINGS_FILE, text)
}

// ----------------------------------------------------------
// Unit Tests
// ----------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::path::PathBuf;
    use std::sync::Mutex;

    /// Tests that manipulate the process-wide current directory must run
    /// serially to avoid interfering with each other.
    static DIR_LOCK: Mutex<()> = Mutex::new(());

    struct DirGuard {
        prev: PathBuf,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    fn enter_temp_dir(name: &str) -> DirGuard {
        let lock = DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = env::current_dir().expect("failed to get current dir");
        let mut dir = env::temp_dir();
        dir.push(format!(
            "tensplitter_settings_test_{}_{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        env::set_current_dir(&dir).expect("failed to set current dir");
        DirGuard { prev, _lock: lock }
    }

    impl Drop for DirGuard {
        fn drop(&mut self) {
            let _ = env::set_current_dir(&self.prev);
        }
    }

    #[test]
    fn test_settings_default() {
        let s = Settings::default();
        assert_eq!(s.last_video_dir, "");
        assert_eq!(s.last_output_dir, "");
        assert_eq!(s.last_input_path, None);
        assert_eq!(s.last_output_path, None);
    }

    #[test]
    fn test_load_settings_returns_default_when_no_file() {
        let _g = enter_temp_dir("no_file");
        let s = load_settings();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn test_save_and_load_settings_roundtrip() {
        let _g = enter_temp_dir("roundtrip");

        let original = Settings {
            last_video_dir: "/some/video/dir".to_string(),
            last_output_dir: "/some/output/dir".to_string(),
            last_input_path: Some("/some/video/dir/movie.mkv".to_string()),
            last_output_path: Some("/some/output/dir".to_string()),
        };
        save_settings(&original).expect("save failed");

        let loaded = load_settings();
        assert_eq!(loaded, original);
    }

    #[test]
    fn test_load_settings_returns_default_on_corrupt_file() {
        let _g = enter_temp_dir("corrupt");
        fs::write(SETTINGS_FILE, b"not valid json {{{").unwrap();

        let s = load_settings();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn test_load_settings_handles_legacy_file_without_new_fields() {
        let _g = enter_temp_dir("legacy");
        // A legacy settings.json without last_input_path / last_output_path.
        let legacy = r#"{
 "last_video_dir": "/legacy/video",
 "last_output_dir": "/legacy/output"
}"#;
        fs::write(SETTINGS_FILE, legacy).unwrap();
        let s = load_settings();
        assert_eq!(s.last_video_dir, "/legacy/video");
        assert_eq!(s.last_output_dir, "/legacy/output");
        assert_eq!(s.last_input_path, None);
        assert_eq!(s.last_output_path, None);
    }
}
