//! The Linux desktop: the session bus, Hyprland, AT-SPI2, the fcitx5 add-on, Omarchy Setup and
//! the systemd user unit.

use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
};

use futures::channel::mpsc;
use gram_core::{SetupMode, platform::PlatformResult};
use gram_linux::{KeyReader, OmarchySetup};
use gram_shell::{SettingsInfo, SetupAction, Shell};
use zbus::Connection;

use super::super::{
    Platform,
    control::{self, ControlHandler},
};
use crate::{config, report, setup, setup_ui};

pub const DAEMON_UNREACHABLE: &str =
    "Cannot contact the gram daemon. Start it with systemctl --user start gram.";
pub const SETTINGS_START_FAILED: &str =
    "Could not start the gram daemon. Run systemctl --user start gram and gram doctor.";

/// The desktop session the daemon runs in.
pub struct Desktop {
    session: Connection,
    platform: Arc<Platform>,
    keys: KeyReader,
}

impl Desktop {
    /// Connects to the session bus, Hyprland and the accessibility bus.
    pub async fn connect() -> Result<Self, &'static str> {
        let session = control::open_session().await?;
        let platform = Platform::connect(&session)
            .await
            .map_err(|_| "Cannot connect to Hyprland and the accessibility bus")?;
        Ok(Self {
            keys: platform.key_reader(),
            platform: Arc::new(platform),
            session,
        })
    }

    pub fn platform(&self) -> Arc<Platform> {
        Arc::clone(&self.platform)
    }

    /// The keys Hyprland binds to gram's commands, in [`gram_core::Trigger::ALL`] order.
    pub async fn key_labels(&self) -> PlatformResult<[Option<String>; 3]> {
        self.keys.labels().await
    }

    /// Raises the Settings window when it is already open.
    pub async fn focus_own_window(&self) {
        self.platform.focus_own_window().await;
    }

    /// fcitx5 runs another version of gram's add-on than this build ships.
    pub async fn addon_outdated(&self) -> bool {
        crate::updates::addon_mismatch(
            self.platform.addon_version().await.as_deref(),
            gram_linux::expected_addon_version(),
        )
    }

    /// Answers the CLI on `org.gram.Gram`. A request can already be waiting.
    pub async fn serve_control(&self, handler: impl ControlHandler) -> Result<(), &'static str> {
        control::register(&self.session, handler).await
    }

    /// Runs the Setup page with Omarchy's checks. The Correction assets step asks
    /// `assets_available` and repairs through `reload_assets`. With no Omarchy session the page
    /// shows no checks.
    pub fn setup_page(
        &self,
        shell: &Shell,
        view: Arc<Mutex<SettingsInfo>>,
        assets_available: impl Fn() -> bool + Send + Sync + 'static,
        reload_assets: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) -> SetupPage {
        let Ok(engine) = OmarchySetup::from_env() else {
            return SetupPage(None);
        };
        // Read from the file, not the last good config: with a broken file at startup
        // that would be the defaults, and Fix would replace the user's shortcuts.
        let engine = engine.with_hotkeys(config::hotkey_source(config::default_path()));
        let engine = engine.with_assets(setup::AssetsStep::with_reload(
            assets_available,
            reload_assets,
        ));
        let slot = Arc::new(Mutex::new(None));
        let (setup_actions, setup_inbox) = mpsc::unbounded();
        let answers = Arc::clone(&slot);
        let actions = setup_actions.clone();
        shell.on_setup(Arc::new(move |action| match action {
            SetupAction::Allow(seq) => setup_ui::answer(&answers, seq, true),
            SetupAction::Decline(seq) => setup_ui::answer(&answers, seq, false),
            other => {
                let _ = actions.unbounded_send(setup_ui::Request::Action(other));
            }
        }));
        tokio::spawn(setup_ui::serve(Arc::new(engine), setup_inbox, view, slot));
        SetupPage(Some(setup_actions))
    }
}

/// The Setup page's checks, when the desktop has any.
pub struct SetupPage(Option<mpsc::UnboundedSender<setup_ui::Request>>);

impl SetupPage {
    /// Brings the checks up to date before Settings opens.
    pub async fn prepare_open(&self) {
        setup_ui::prepare_open(self.0.as_ref()).await;
    }
}

/// Every desktop command works here.
pub fn supported(_args: &[OsString]) -> Result<(), String> {
    Ok(())
}

/// Starts `gram.service`, for `gram settings` when gram is not running.
pub async fn start_daemon() -> bool {
    let program = gram_linux::systemctl_program();
    tokio::task::spawn_blocking(move || gram_linux::start_user_unit(&program))
        .await
        .ok()
        .and_then(Result::ok)
        .is_some()
}

/// Linux relies on systemd and the tray Quit item, leaving signal handling unchanged.
pub async fn wait_for_shutdown() {
    std::future::pending::<()>().await
}

/// Runs `setup`, `doctor`, `report` and `reset`. Returns `None` for any other command.
pub async fn run_command(args: &[OsString]) -> Option<Result<(), String>> {
    Some(match args {
        [command] if command == "setup" => setup::run(SetupMode::Fix, false).await,
        [command, flag] if command == "setup" && flag == "--yes" => {
            setup::run(SetupMode::Fix, true).await
        }
        [command] if command == "doctor" => setup::run(SetupMode::Check, false).await,
        [command] if command == "report" => {
            report::show(&gather_report().await.bundle(), "xdg-open")
        }
        [command, rest @ ..] if command == "reset" => match crate::reset::flags(rest) {
            Ok((yes, purge)) => crate::reset::run(yes, purge).await,
            Err(message) => Err(message),
        },
        _ => return None,
    })
}

pub fn is_app_launch() -> bool {
    false
}

pub fn lock_daemon() -> Result<Option<std::fs::File>, String> {
    Ok(None)
}

pub async fn doctor_for_daemon() -> (bool, String) {
    (false, String::new())
}

async fn gather_report() -> report::Report {
    let (config, logs, home) = report::current_sources();
    let doctor = match setup::capture_quiet(SetupMode::Check).await {
        Ok(check) => check.text,
        Err(error) => format!("doctor: {error}\n"),
    };
    let focus = gram_linux::focused_for_report().await;
    report::Report {
        gram_version: env!("CARGO_PKG_VERSION").to_owned(),
        addon_expected: gram_linux::expected_addon_version().to_owned(),
        addon_running: gram_linux::running_addon_version().await,
        doctor,
        class: focus
            .as_ref()
            .map(|focus| focus.class.clone())
            .unwrap_or_default(),
        window_title: focus
            .as_ref()
            .map(|focus| focus.window_title.clone())
            .unwrap_or_default(),
        toolkit: focus.and_then(|focus| focus.toolkit).unwrap_or_default(),
        config,
        home,
        logs,
    }
}
