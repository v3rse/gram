//! What the daemon and the CLI need from the desktop, beyond the [`PlatformAdapter`]: the
//! connection that carries control requests, live key labels, the Setup page's engine, the
//! add-on check, and the commands that only make sense on one desktop.
//!
//! Each target has a module with the same items, so the daemon calls them without `cfg`:
//!
//! - [`Desktop`] with `connect`, `platform`, `key_labels`, `focus_own_window`,
//!   `addon_outdated`, `serve_control` and `setup_page`;
//! - [`SetupPage`] with `prepare_open`;
//! - [`supported`], [`start_daemon`], [`run_command`], [`DAEMON_UNREACHABLE`] and
//!   [`SETTINGS_START_FAILED`].
//!
//! Linux serves control requests over the session bus. macOS returns `Unsupported` before
//! it touches the shell or user data until its native pieces land (ADR 0006).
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
