//! Linux uses an installer marker. macOS records the first explicit Setup request.

use std::{fs, path::Path};

/// `$XDG_DATA_HOME/gram/first-run`, or `~/.local/share/gram/first-run`.
pub fn marker_path() -> Option<std::path::PathBuf> {
    crate::host::paths::data_home().map(|data| data.join("gram/first-run"))
}

/// True while the installer marker is still on disk.
pub fn pending() -> bool {
    marker_path().is_some_and(|path| pending_at(&path))
}

pub fn pending_at(path: &Path) -> bool {
    path.is_file()
}

/// Remove the marker once Setup has opened.
pub fn clear() {
    if let Some(path) = marker_path() {
        clear_at(&path);
    }
}

pub fn clear_at(path: &Path) {
    if path.is_file() {
        let _ = fs::remove_file(path);
    }
}

/// Called only when opening Setup, never for a background start or ordinary Settings.
pub fn start_intro() -> bool {
    if pending() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        false
    }
    #[cfg(target_os = "macos")]
    {
        let paths = crate::host::paths::config_path().zip(crate::host::paths::data_home());
        paths.is_some_and(|(config, data)| {
            mac_first_setup(&config, &data.join("gram/welcome-shown"))
        })
    }
}

#[cfg(any(test, target_os = "macos"))]
fn mac_first_setup(config: &Path, seen: &Path) -> bool {
    // Older versions have no marker. Keep saved profiles on the usual setup page.
    // The daemon already holds the data directory lock. Never overwrite an existing entry.
    matches!(config.try_exists(), Ok(false)) && fs::File::create_new(seen).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_setup_shows_welcome_only_once_on_a_clean_profile() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        let seen = home.path().join("welcome-shown");
        assert!(mac_first_setup(&config, &seen));
        assert!(seen.is_file());
        assert!(!mac_first_setup(&config, &seen));
        assert!(!config.exists());
    }

    #[test]
    fn mac_setup_respects_existing_settings_and_never_overwrites_a_marker() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        let seen = home.path().join("welcome-shown");
        fs::write(&config, "").unwrap();
        assert!(!mac_first_setup(&config, &seen));
        fs::remove_file(&config).unwrap();
        fs::write(&seen, "keep").unwrap();
        assert!(!mac_first_setup(&config, &seen));
        assert_eq!(fs::read_to_string(&seen).unwrap(), "keep");
    }

    #[test]
    fn the_marker_stays_until_setup_opens() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("gram-first-run-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("first-run");
        fs::write(&marker, b"").unwrap();

        assert!(pending_at(&marker));
        assert!(marker.exists(), "the marker stays until Setup has opened");
        clear_at(&marker);
        assert!(!marker.exists());
        assert!(!pending_at(&marker));

        let _ = fs::remove_dir_all(&dir);
    }
}
