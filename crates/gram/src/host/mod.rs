//! Platform selection for the executable and its host services.

pub mod control;
pub mod desktop;
pub mod paths;
pub mod process;
pub mod shortcuts;
pub mod sounds;
pub mod tray;
pub(crate) mod watch;
#[cfg(target_os = "linux")]
pub use gram_linux::{LinuxPlatform as Platform, hotkey_policy};
#[cfg(target_os = "macos")]
pub use gram_macos::{MacPlatform as Platform, hotkey_policy};

/// Only numeric major.minor. Kernel suffixes can contain local build names.
pub(crate) fn os_version() -> String {
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok();
    #[cfg(target_os = "macos")]
    let raw = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok());
    let mut parts = raw.as_deref().unwrap_or_default().trim().split('.');
    match (
        parts.next().and_then(|v| v.parse::<u16>().ok()),
        parts.next().and_then(|v| v.parse::<u16>().ok()),
    ) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => "unknown".into(),
    }
}
