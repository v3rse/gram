//! The macOS desktop. Control requests use a private Unix socket. `MacPlatform::connect`
//! provides focus, app identity, secure-field detection, and text read; `gram daemon`
//! stays refused until writes (#35), geometry (#36), Metal overlays (#37), and shortcuts
//! (#38) land (ADR 0006).

use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
};

use gram_core::platform::{PlatformError, PlatformResult};
use gram_shell::{SettingsInfo, Shell};

use super::super::{
    Platform,
    control::{self, ControlHandler},
};

pub const DAEMON_UNREACHABLE: &str = "Cannot contact the gram daemon.";
pub const SETTINGS_START_FAILED: &str = "Could not start the gram daemon.";

pub struct Desktop {
    platform: Arc<Platform>,
    /// The control socket, open for as long as the desktop is.
    control: Mutex<Option<control::Server>>,
}

impl Desktop {
    pub async fn connect() -> Result<Self, &'static str> {
        let platform = Platform::connect()
            .map_err(|_| "Operation unavailable here")?
            .with_secrets_file(super::super::paths::secrets_path());
        Ok(Self {
            platform: Arc::new(platform),
            control: Mutex::new(None),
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

    /// Answers the CLI on the control socket.
    pub async fn serve_control(&self, handler: impl ControlHandler) -> Result<(), &'static str> {
        let directory = control::directory().ok_or("Cannot find the home folder")?;
        let server = control::serve(&directory, handler)?;
        *self.control.lock().unwrap() = Some(server);
        Ok(())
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

/// The commands that need a native piece that is not built yet.
const UNFINISHED: [&str; 6] = [
    "daemon",
    "setup",
    "doctor",
    "report",
    "reset",
    "install-correction-assets",
];

/// Those commands fail before they start the shell or read user data (ADR 0006).
pub fn supported(args: &[OsString]) -> Result<(), String> {
    match args.first() {
        Some(command) if UNFINISHED.iter().any(|name| command == name) => Err(format!(
            "gram desktop on macOS: {}",
            PlatformError::Unsupported
        )),
        _ => Ok(()),
    }
}

pub async fn start_daemon() -> bool {
    false
}

pub async fn run_command(_args: &[OsString]) -> Option<Result<(), String>> {
    None
}
