//! The installer leaves a marker so the daemon opens Setup once.

use std::{fs, path::Path};

/// `$XDG_DATA_HOME/gram/first-run`, or `~/.local/share/gram/first-run`.
pub fn marker_path() -> Option<std::path::PathBuf> {
    gram_linux::xdg_dir("XDG_DATA_HOME", ".local/share").map(|data| data.join("gram/first-run"))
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

#[cfg(test)]
mod tests {
    use super::*;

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
