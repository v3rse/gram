//! What the daemon and the CLI need from the desktop, beyond the [`PlatformAdapter`]: the
//! connection that carries control requests, live key labels, the Setup page's engine, the
//! add-on check, and the commands that only make sense on one desktop.
//!
//! Each target has a module with the same items, so the daemon calls them without `cfg`:
//!
//! - [`Desktop`] with `connect`, `platform`, `key_labels`, `focus_own_window`,
//!   `addon_outdated`, `serve_control` and `setup_page`;
//! - [`SetupPage`] with `prepare_open`;
//! - [`is_app_launch`], [`lock_daemon`], [`start_daemon`],
//!   [`wait_for_shutdown`], [`run_command`],
//!   [`DAEMON_UNREACHABLE`] and [`SETTINGS_START_FAILED`].
//!
//! Linux serves control requests over the session bus, macOS over a private Unix socket.
//!
//! [`PlatformAdapter`]: gram_core::PlatformAdapter

use std::{
    path::Path,
    process::{Child, Command, Stdio},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", test))]
#[path = "desktop/macos/reset_paths.rs"]
mod reset_paths;
#[cfg(target_os = "macos")]
pub use macos::*;

/// Open the directory even if the user has not saved config.toml yet.
pub fn open_config_folder(path: &Path) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    let mut child = start_opener(&mut Command::new(opener), path)
        .map_err(|_| "Could not open the config folder.")?;
    // xdg-open can stay alive as long as the file manager.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn start_opener(opener: &mut Command, path: &Path) -> std::io::Result<Child> {
    let folder = path
        .parent()
        .filter(|dir| dir.is_absolute() && dir.is_dir())
        .ok_or(std::io::ErrorKind::NotFound)?;
    opener
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    #[test]
    fn open_folder_passes_the_parent_as_one_argument_without_creating_a_file() {
        let dir = tempfile::Builder::new()
            .prefix("gram settings ")
            .tempdir()
            .unwrap();
        let path = dir.path().join("config.toml");
        let mut opener = Command::new("/bin/test");
        opener.arg(dir.path()).arg("=");
        assert!(
            start_opener(&mut opener, &path)
                .unwrap()
                .wait()
                .unwrap()
                .success()
        );
        assert!(!path.exists());
    }

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_runs_desktop_commands_and_leaves_the_shared_ones_to_the_cli() {
        for shared in [
            &["mute"][..],
            &["daemon"],
            &["trigger", "fix"],
            &["setup", "--no"],
        ] {
            assert!(run_command(&args(shared)).await.is_none(), "{shared:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_connects_and_handles_daemon_start_failure() {
        assert!(Desktop::connect().await.is_ok());
        assert!(!macos::spawn_daemon_program(std::path::Path::new(
            "/nonexistent/gram"
        )));
        assert!(run_command(&args(&["setup", "--no"])).await.is_none());
    }
}
