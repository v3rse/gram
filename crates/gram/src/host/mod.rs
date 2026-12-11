//! Platform selection for the executable and its host services.

pub mod control;
pub mod desktop;
pub mod paths;
pub mod process;
pub mod shortcuts;
pub mod sounds;
pub mod tray;
#[cfg(target_os = "linux")]
pub use gram_linux::LinuxPlatform as Platform;
#[cfg(target_os = "macos")]
pub use gram_macos::MacPlatform as Platform;
