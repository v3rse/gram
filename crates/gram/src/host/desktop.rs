//! What the daemon and the CLI need from the desktop, beyond the [`PlatformAdapter`]: the
//! connection that carries control requests, live key labels, the Setup page's engine, the
//! add-on check, and the commands that only make sense on one desktop.
//!
//! Each target has a module with the same items, so the daemon calls them without `cfg`:
//!
//! - [`Desktop`] with `connect`, `platform`, `key_labels`, `focus_own_window`,
//!   `addon_outdated`, `serve_control` and `setup_page`;
//! - [`SetupPage`] with `prepare_open`;
//! - [`supported`], [`start_daemon`], [`wait_for_shutdown`], [`run_command`],
//!   [`DAEMON_UNREACHABLE`] and [`SETTINGS_START_FAILED`].
//!
//! Linux serves control requests over the session bus, macOS over a private Unix socket.
//! macOS refuses the commands whose native pieces have not landed before it touches the shell
//! or user data (ADR 0006).
//!
//! [`PlatformAdapter`]: gram_core::PlatformAdapter

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::*;

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_runs_desktop_commands_and_leaves_the_shared_ones_to_the_cli() {
        assert!(supported(&args(&["daemon"])).is_ok());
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
    async fn macos_connects_and_refuses_unfinished_commands() {
        assert!(supported(&args(&["daemon"])).is_ok());
        for unfinished in [
            &["setup", "--yes"][..],
            &["doctor"],
            &["report"],
            &["reset", "--yes"],
            &["install-correction-assets", "model.onnx"],
        ] {
            assert_eq!(
                supported(&args(unfinished)).unwrap_err(),
                "gram desktop on macOS: Operation unavailable here",
                "{unfinished:?}",
            );
        }
        assert!(supported(&args(&["trigger", "fix"])).is_ok());
        assert!(supported(&args(&[])).is_ok());
        assert!(Desktop::connect().await.is_ok());
        assert!(!macos::spawn_daemon_program(std::path::Path::new(
            "/nonexistent/gram"
        )));
        assert!(run_command(&args(&["setup", "--yes"])).await.is_none());
    }
}
