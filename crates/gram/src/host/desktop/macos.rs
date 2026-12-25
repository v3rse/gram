//! The macOS desktop and its setup commands. Control requests use a private Unix socket. `MacPlatform::connect`
//! provides focus, app identity, secure-field detection, text read, guarded replace, field
//! geometry, notice anchor, focus watch, Keychain/file secrets, login items, and Undo capture;
//! `gram daemon` serves those requests and shuts down cleanly on `SIGTERM`/`SIGINT` (ADR 0006).

mod reset;
mod setup;

pub use setup::SetupPage;

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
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
        let platform = Platform::connect().map_err(|_| "Operation unavailable here")?;
        #[cfg(not(feature = "local-only"))]
        let platform = platform.with_secrets_file(super::super::paths::secrets_path());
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
        shell: &Shell,
        view: Arc<Mutex<SettingsInfo>>,
        assets_available: impl Fn() -> bool + Send + Sync + 'static,
        _reload_assets: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) -> SetupPage {
        SetupPage::start(shell, view, Arc::clone(&self.platform), assets_available)
    }
}

/// Correction assets are staged and verified in the bundle before it is signed.
pub fn supported(args: &[OsString]) -> Result<(), String> {
    if args
        .first()
        .is_some_and(|command| command == "install-correction-assets")
    {
        return Err(format!(
            "gram desktop on macOS: {}",
            PlatformError::Unsupported
        ));
    }
    Ok(())
}

pub fn is_app_launch() -> bool {
    Platform::is_gram_bundle()
        && std::env::current_exe().is_ok_and(|program| {
            program.ends_with("Contents/MacOS/gram")
                && program
                    .ancestors()
                    .nth(3)
                    .and_then(Path::extension)
                    .is_some_and(|ext| ext == "app")
        })
}

pub fn lock_daemon() -> Result<Option<std::fs::File>, String> {
    reset::lock_daemon().map(Some)
}

fn daemon_program() -> Option<PathBuf> {
    match std::env::var_os("GRAM_DAEMON").filter(|path| !path.is_empty()) {
        // The development override could launch an all-provider daemon.
        Some(_) if cfg!(feature = "local-only") => None,
        Some(path) => Some(path.into()),
        None => std::env::current_exe().ok(),
    }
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
    if std::env::var_os("GRAM_DAEMON").is_none_or(|program| program.is_empty()) && is_app_launch() {
        return launch_bundle(Some("daemon")).await;
    }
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

pub async fn doctor_for_daemon() -> (bool, String) {
    match setup::doctor().await {
        Ok(report) => (report.ok(), report.render()),
        Err(error) => (false, format!("Could not check gram: {error}")),
    }
}

async fn doctor() -> (bool, String) {
    match control::doctor().await {
        Ok(result) => result,
        Err(control::ControlError::NoDaemon) => {
            let (ok, text) = doctor_for_daemon().await;
            (
                ok,
                format!(
                    "gram is not running. These checks apply to this process. Open gram.app in Finder to check the running app.\n{text}"
                ),
            )
        }
        Err(control::ControlError::NoReply) => (
            false,
            "The running gram did not answer doctor. Quit it, reopen gram.app, and retry.".into(),
        ),
    }
}

async fn open_setup() -> Result<(), String> {
    match control::open_setup().await {
        Ok(true) => return Ok(()),
        Err(control::ControlError::NoDaemon) => {}
        _ => return Err(SETTINGS_START_FAILED.into()),
    }
    if !is_app_launch() {
        return Err("Open gram.app in Finder to start Setup.".into());
    }
    let started = launch_bundle(None).await;
    if !started
        || control::wait_for_daemon(Duration::from_secs(45))
            .await
            .is_err()
    {
        return Err(SETTINGS_START_FAILED.into());
    }
    match control::open_setup().await {
        Ok(true) => Ok(()),
        _ => Err(SETTINGS_START_FAILED.into()),
    }
}

// Start through Launch Services so macOS uses the Finder app identity.
async fn launch_bundle(argument: Option<&str>) -> bool {
    let Ok(program) = std::env::current_exe() else {
        return false;
    };
    let Some(bundle) = program.ancestors().nth(3) else {
        return false;
    };
    let bundle = bundle.to_owned();
    let argument = argument.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let mut launch = std::process::Command::new("/usr/bin/open");
        if cfg!(feature = "local-only") {
            // Do not let Launch Services reactivate an older copy of gram.
            launch.arg("-n");
        }
        launch.arg(bundle);
        if let Some(argument) = argument {
            launch.args(["--args", &argument]);
        }
        launch.status().is_ok_and(|status| status.success())
    })
    .await
    .unwrap_or(false)
}

pub async fn run_command(args: &[OsString]) -> Option<Result<(), String>> {
    Some(match args {
        [command] if command == "setup" => open_setup().await,
        [command, flag] if command == "setup" && flag == "--yes" => open_setup().await,
        [command] if command == "doctor" => {
            let (ok, text) = doctor().await;
            print!("{text}");
            if ok {
                Ok(())
            } else {
                Err("gram needs attention. See the checks above.".into())
            }
        }
        [command] if command == "report" => {
            use crate::report;

            let (_, doctor) = doctor().await;
            let (config, logs, home) = report::current_sources();
            let bundle = report::macos_bundle(&doctor, &config, logs.as_deref(), &home);
            report::show(&bundle, "/usr/bin/open")
        }
        [command, rest @ ..] if command == "reset" => reset::run(rest).await,
        _ => return None,
    })
}
