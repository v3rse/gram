//! The macOS desktop. Every operation is unavailable until the native pieces land: the
//! control socket (#57), shortcuts and Text access (ADR 0006).

use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
};

use gram_core::platform::{PlatformError, PlatformResult};
use gram_shell::{SettingsInfo, Shell};

use super::super::{Platform, control::ControlHandler};

pub const DAEMON_UNREACHABLE: &str = "Cannot contact the gram daemon.";
pub const SETTINGS_START_FAILED: &str = "Could not start the gram daemon.";

pub struct Desktop {
    platform: Arc<Platform>,
}

impl Desktop {
    pub async fn connect() -> Result<Self, &'static str> {
        let platform = Platform::connect().map_err(|_| "Operation unavailable here")?;
        Ok(Self {
            platform: Arc::new(platform),
        })
    }

    pub fn platform(&self) -> Arc<Platform> {
        Arc::clone(&self.platform)
    }

    pub async fn key_labels(&self) -> PlatformResult<[Option<String>; 3]> {
        Err(PlatformError::Unsupported)
    }

    pub async fn focus_own_window(&self) {}

    pub async fn addon_outdated(&self) -> bool {
        false
    }

    pub async fn serve_control(&self, _handler: impl ControlHandler) -> Result<(), &'static str> {
        Err("Operation unavailable here")
    }

    pub fn setup_page(
        &self,
        _shell: &Shell,
        _view: Arc<Mutex<SettingsInfo>>,
        _assets_available: impl Fn() -> bool + Send + Sync + 'static,
        _reload_assets: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) -> SetupPage {
        SetupPage
    }
}

pub struct SetupPage;

impl SetupPage {
    pub async fn prepare_open(&self) {}
}

/// Desktop commands fail before they start the shell or read user data (ADR 0006).
pub fn supported() -> Result<(), String> {
    Err(format!(
        "gram desktop on macOS: {}",
        PlatformError::Unsupported
    ))
}

pub async fn start_daemon() -> bool {
    false
}

pub async fn run_command(_args: &[OsString]) -> Option<Result<(), String>> {
    None
}
