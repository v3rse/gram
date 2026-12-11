//! The macOS desktop. Control requests use a private Unix socket. `MacPlatform::connect`
//! provides focus, app identity, secure-field detection, text read, guarded replace, field
//! geometry, notice anchor, focus watch, Keychain/file secrets, login items, and Undo capture;
//! `gram daemon` serves those requests and shuts down cleanly on `SIGTERM`/`SIGINT` (ADR 0006).

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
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
        Ok(self.platform.registered_shortcuts())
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
const UNFINISHED: [&str; 5] = [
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

fn daemon_program() -> Option<PathBuf> {
    std::env::var_os("GRAM_DAEMON")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .or_else(|| std::env::current_exe().ok())
}

pub(super) fn spawn_daemon_program(program: &Path) -> bool {
    use std::os::unix::process::CommandExt;

    let mut command = std::process::Command::new(program);
    command
        .arg("daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Detach into a new session so the daemon outlives the CLI command that started it.
    // SAFETY: `setsid` is async-signal-safe and takes no arguments.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn().is_ok()
}

/// Starts `gram daemon` in the background, for `gram settings` when gram is not running.
pub async fn start_daemon() -> bool {
    let Some(program) = daemon_program() else {
        return false;
    };
    tokio::task::spawn_blocking(move || spawn_daemon_program(&program))
        .await
        .ok()
        .is_some_and(|started| started)
}

/// Completes when the daemon receives `SIGTERM` or `SIGINT`.
pub async fn wait_for_shutdown() {
    use tokio::signal::unix::{SignalKind, signal};

    let mut term = signal(SignalKind::terminate()).ok();
    let mut int = signal(SignalKind::interrupt()).ok();
    tokio::select! {
        _ = async {
            match term.as_mut() {
                Some(sig) => { sig.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
        _ = async {
            match int.as_mut() {
                Some(sig) => { sig.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

pub async fn run_command(_args: &[OsString]) -> Option<Result<(), String>> {
    None
}
