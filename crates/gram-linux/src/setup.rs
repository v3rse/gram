//! Omarchy setup steps. File edits go through [`SetupDirs`], never a hard-coded home.
//! [`SystemHost`] is the only path that restarts fcitx5 or reloads Hyprland, and only when
//! `gram setup` runs. Tests pass their own host and a temporary directory.

use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use gram_core::{
    AppRestart, CaughtKey, DesktopSetupApp, DesktopSetupChange, HotkeyPolicy, HotkeySource,
    Hotkeys, Invalidation, PlatformAdapter, Trigger,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, Focus, GuardedReplace, KeyringStatus,
        LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect, SecretStore,
        SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
};
use zbus::proxy::CacheProperties;

use crate::{addon::Addon, expected_addon_version};

#[path = "desktop.rs"]
mod desktop;
mod shortcuts;

pub use shortcuts::{BoundKey, hyprland_chord};
use shortcuts::{HAND_EDITED, KEPT_BINDS_STOP, bind_clashes, conf_lines, gram_lua, live_key_gap};

const FLAG: &str = "--force-renderer-accessibility";
const REQUIRE: &str = "require(\"hypr.gram\") -- # gram";
const ENV_FILE: &str = "\
GNOME_ACCESSIBILITY=1
QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1
ACCESSIBILITY_ENABLED=1
";

/// Where setup reads and writes. Every path is absolute and supplied by the caller.
pub struct SetupDirs {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
    pub system_applications: PathBuf,
    /// Directory that exists only on Omarchy, usually `/usr/share/omarchy`.
    pub omarchy: PathBuf,
}

/// Who a change belongs to. The Setup page uses this to decide which question to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// Gram's own file. Shown, then written.
    Own,
    /// A user file. Needs a yes before it is written.
    User,
    /// A session action, such as restarting fcitx5. Needs a yes before it runs.
    Session,
}

/// A change about to be written, or a notice such as an fcitx5 restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedChange {
    pub path: Option<PathBuf>,
    pub preview: String,
    pub kind: ChangeKind,
}

/// Says yes or no to one shown change. The Setup page supplies its own.
pub trait Consent: Send {
    fn approve(&mut self, change: PlannedChange) -> bool;

    /// A notice that is not a question, such as gram staying up until logout.
    fn notify(&mut self, _message: &str) {}
}

impl<F> Consent for F
where
    F: FnMut(PlannedChange) -> bool + Send,
{
    fn approve(&mut self, change: PlannedChange) -> bool {
        self(change)
    }
}

/// Approves every change without printing. Tests use this. The Settings page does not:
/// [`crate::LinuxPlatform`] refuses `fix_setup` so a fix goes through [`OmarchySetup::fix`]
/// with the page's own consent.
pub struct Accept;

/// Refuses every change. A generic fix path uses this so it cannot edit files.
pub struct Decline;

impl Consent for Accept {
    fn approve(&mut self, _: PlannedChange) -> bool {
        true
    }
}

impl Consent for Decline {
    fn approve(&mut self, _: PlannedChange) -> bool {
        false
    }
}

/// Prints each change. Asks `y/N` before a user file or a session action.
/// `yes` applies those without asking, which is `gram setup --yes` and `gram reset --yes`.
/// `ask_own` also asks before gram's own files. `gram reset` sets it; `gram setup` does not.
pub struct TerminalConsent<R, W> {
    pub yes: bool,
    pub ask_own: bool,
    pub input: R,
    pub output: W,
}

impl<R: Read + Send, W: Write + Send> Consent for TerminalConsent<R, W> {
    fn approve(&mut self, change: PlannedChange) -> bool {
        if show_change(&mut self.output, &change).is_err() {
            return false;
        }
        if self.yes || (change.kind == ChangeKind::Own && !self.ask_own) {
            return true;
        }
        if writeln!(self.output, "Apply this change? [y/N]").is_err()
            || self.output.flush().is_err()
        {
            return false;
        }
        answer_is_yes(&read_answer(&mut self.input))
    }

    fn notify(&mut self, message: &str) {
        let _ = writeln!(self.output, "{message}");
        let _ = self.output.flush();
    }
}

/// One bind read back from Hyprland. `label` is `Super+Shift+.`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveBind {
    pub description: String,
    pub label: String,
}

/// What the session says about accessibility, after [`BUS_REREADS`].
#[derive(Debug, PartialEq, Eq)]
enum Accessibility {
    On,
    Off,
    /// IsEnabled gave no answer on any read. Holds the last error.
    Unknown(String),
}

/// Waits before each IsEnabled read. A read can fail while at-spi-bus-launcher starts,
/// and IsEnabled can be false for a moment between two event watches.
const BUS_REREADS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(100),
    Duration::from_millis(250),
];

/// Live session actions. The default host is [`SystemHost`]. Tests supply a stand-in.
pub trait SetupHost: Send + Sync {
    /// One read of `org.a11y.Status.IsEnabled`. `Err` means the bus gave no answer.
    fn accessibility_enabled(&self) -> impl Future<Output = Result<bool, String>> + Send;
    /// The saved `org.gnome.desktop.interface toolkit-accessibility` switch, or `None`
    /// when it cannot be read. at-spi-bus-launcher writes it whenever IsEnabled is
    /// turned on, and since at-spi2-core 2.61 it keeps it when IsEnabled drops back
    /// because no program is listening.
    fn accessibility_setting(&self) -> impl Future<Output = Option<bool>> + Send {
        async { None }
    }
    fn enable_accessibility(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn addon_version(&self) -> impl Future<Output = Option<String>> + Send;
    fn restart_input_method(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn reload_keys(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn daemon_reload(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn live_binds(&self) -> impl Future<Output = Result<Vec<LiveBind>, String>> + Send;
    fn apply_session_environment(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn clear_session_environment(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn stop_daemon(&self) -> impl Future<Output = Result<(), String>> + Send;
    /// Refresh MIME handler registration after a batch of launcher changes.
    fn refresh_desktop_database(
        &self,
        _directory: &Path,
    ) -> impl Future<Output = Result<(), String>> + Send {
        async { Ok(()) }
    }
    /// Open apps that can need a restart, with their current readability.
    /// `launcher_classes` are the window classes of the discovered app launchers.
    fn restart_apps(
        &self,
        launcher_classes: Vec<String>,
    ) -> impl Future<Output = Result<Vec<AppRestart>, String>> + Send;
}

/// Talks to the signed-in session. Constructed only from [`OmarchySetup::from_env`].
pub struct SystemHost;

impl SetupHost for SystemHost {
    async fn accessibility_enabled(&self) -> Result<bool, String> {
        accessibility_enabled().await
    }

    async fn accessibility_setting(&self) -> Option<bool> {
        let output = command_output(
            "gsettings",
            &[
                "get",
                "org.gnome.desktop.interface",
                "toolkit-accessibility",
            ],
        )
        .await
        .ok()?;
        match output.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    async fn enable_accessibility(&self) -> Result<(), String> {
        set_accessibility_enabled(true).await
    }

    async fn addon_version(&self) -> Option<String> {
        let connection = zbus::Connection::session().await.ok()?;
        Addon::connect(&connection).await.ok()?.version().await
    }

    async fn restart_input_method(&self) -> Result<(), String> {
        run(
            "systemctl",
            &["--user", "restart", "omarchy-fcitx5.service"],
        )
        .await
    }

    async fn reload_keys(&self) -> Result<(), String> {
        run("hyprctl", &["reload"]).await
    }

    async fn daemon_reload(&self) -> Result<(), String> {
        run("systemctl", &["--user", "daemon-reload"]).await
    }

    async fn live_binds(&self) -> Result<Vec<LiveBind>, String> {
        let json = command_output("hyprctl", &["binds", "-j"]).await?;
        Ok(crate::hyprland::described_binds(&json)?
            .into_iter()
            .map(|(description, label)| LiveBind { description, label })
            .collect())
    }

    async fn apply_session_environment(&self) -> Result<(), String> {
        let assignments = session_assignments();
        let mut systemctl = vec!["--user", "set-environment"];
        systemctl.extend(assignments.iter().map(String::as_str));
        run("systemctl", &systemctl).await?;
        let dbus: Vec<&str> = assignments.iter().map(String::as_str).collect();
        run("dbus-update-activation-environment", &dbus).await
    }

    async fn clear_session_environment(&self) -> Result<(), String> {
        run(
            "systemctl",
            &[
                "--user",
                "unset-environment",
                "GNOME_ACCESSIBILITY",
                "QT_LINUX_ACCESSIBILITY_ALWAYS_ON",
                "ACCESSIBILITY_ENABLED",
            ],
        )
        .await
    }

    async fn stop_daemon(&self) -> Result<(), String> {
        run("systemctl", &["--user", "stop", "gram.service"]).await
    }

    async fn refresh_desktop_database(&self, directory: &Path) -> Result<(), String> {
        let result = tokio::process::Command::new("update-desktop-database")
            .arg(directory)
            .output()
            .await;
        match result {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => Err(format!(
                "update-desktop-database exited with {}",
                output.status
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("Cannot refresh desktop launchers: {error}")),
        }
    }

    async fn restart_apps(&self, launcher_classes: Vec<String>) -> Result<Vec<AppRestart>, String> {
        let json = command_output("hyprctl", &["clients", "-j"]).await?;
        let windows = parse_open_windows(&json)?;
        let pids: HashSet<_> = restart_windows(&windows, &launcher_classes)
            .map(|window| window.pid)
            .collect();
        if pids.is_empty() {
            return Ok(Vec::new());
        }
        let connection = zbus::Connection::session()
            .await
            .map_err(|error| error.to_string())?;
        let atspi = crate::atspi::Atspi::connect(&connection)
            .await
            .map_err(|error| error.to_string())?;
        let readable = atspi
            .applications_present(&pids)
            .await
            .map_err(|error| error.to_string())?;
        Ok(apps_needing_restart(&windows, &readable, &launcher_classes))
    }
}

/// Verifies and repairs Correction assets on behalf of Setup without coupling
/// `gram-linux` to Proofbird or ONNX Runtime.
pub trait CorrectionAssetHandler: Send + Sync {
    fn verify(&self) -> Result<(), String>;
    fn repair(&self) -> Result<(), String>;
}

/// Paths for a package-managed system install (for example under `/usr/lib/gram`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemInstall {
    /// Install directory holding the payload (for example `/usr/lib/gram`).
    pub root: PathBuf,
    /// Executable path for shortcut bindings (for example `/usr/bin/gram`).
    pub binary: PathBuf,
    /// Add-on library path without `.so` (for example `/usr/lib/fcitx5/libgramaddon`).
    pub addon_library: PathBuf,
    /// System fcitx5 add-on descriptor (for example `/usr/share/fcitx5/addon/gram.conf`).
    pub addon_conf: PathBuf,
}

fn detect_system_install() -> Option<SystemInstall> {
    let root = if let Some(override_root) = env::var_os("GRAM_SYSTEM_ROOT") {
        if override_root.is_empty() {
            return None;
        }
        let dir = PathBuf::from(override_root);
        (dir.is_absolute() && dir.join(".package-managed").exists()).then_some(dir)?
    } else {
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .filter(|dir| dir.join(".package-managed").exists());
        exe_dir.or_else(|| {
            let dir = PathBuf::from("/usr/lib/gram");
            dir.join(".package-managed").exists().then_some(dir)
        })?
    };
    if !root.join("gram").is_file() {
        return None;
    }
    let binary = if Path::new("/usr/bin/gram").exists() {
        PathBuf::from("/usr/bin/gram")
    } else {
        root.join("gram")
    };
    let addon_library = if Path::new("/usr/lib/fcitx5/libgramaddon.so").exists() {
        PathBuf::from("/usr/lib/fcitx5/libgramaddon")
    } else {
        root.join("lib/libgramaddon")
    };
    Some(SystemInstall {
        root,
        binary,
        addon_library,
        addon_conf: PathBuf::from("/usr/share/fcitx5/addon/gram.conf"),
    })
}

pub struct OmarchySetup<H> {
    dirs: SetupDirs,
    host: H,
    assets: Option<Arc<dyn CorrectionAssetHandler>>,
    application_dirs: Vec<PathBuf>,
    /// Lists the files inside an AppImage. A bare name is looked up on `PATH`.
    appimage_inspector: PathBuf,
    system_install: Option<SystemInstall>,
    hotkeys: Option<HotkeySource>,
    last_error: Mutex<Option<(String, String)>>,
    /// One window-list read, shared by the Restarts check and the list on the page.
    listed_restarts: Mutex<Option<Result<Vec<AppRestart>, String>>>,
    seen_unreadable: Mutex<HashSet<String>>,
}

impl OmarchySetup<SystemHost> {
    /// The signed-in user's directories. Tests use [`OmarchySetup::new`] instead.
    pub fn from_env() -> Result<Self, String> {
        let home =
            crate::absolute_env("HOME").ok_or("Cannot locate the home directory: set HOME")?;
        let config = crate::xdg_dir("XDG_CONFIG_HOME", ".config")
            .ok_or("Cannot locate the config directory: set HOME or XDG_CONFIG_HOME")?;
        let data = crate::xdg_dir("XDG_DATA_HOME", ".local/share")
            .ok_or("Cannot locate the data directory: set HOME or XDG_DATA_HOME")?;
        // Tests point GRAM_OMARCHY at a temporary directory. Unset, this is the real Omarchy tree.
        let omarchy = crate::absolute_env("GRAM_OMARCHY")
            .unwrap_or_else(|| PathBuf::from("/usr/share/omarchy"));
        let mut engine = Self::new(
            SetupDirs {
                home,
                config,
                data,
                system_applications: PathBuf::from("/usr/share/applications"),
                omarchy,
            },
            SystemHost,
        );
        // Tests point GRAM_APPLICATION_DIRS at fixture `.desktop` directories so they do not
        // depend on which apps the host has in `/usr/share/applications`.
        engine.application_dirs = application_dirs_from(
            env::var_os("GRAM_APPLICATION_DIRS").as_deref(),
            env::var_os("XDG_DATA_DIRS").as_deref(),
        );
        engine.system_install = detect_system_install();
        Ok(engine)
    }
}

fn application_dirs_from(
    gram_application_dirs: Option<&std::ffi::OsStr>,
    xdg_data_dirs: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    if let Some(dirs) = gram_application_dirs {
        return env::split_paths(dirs)
            .filter(|dir| dir.is_absolute())
            .collect();
    }
    let configured = xdg_data_dirs.filter(|dirs| !dirs.is_empty());
    let search = configured.unwrap_or_else(|| std::ffi::OsStr::new("/usr/local/share:/usr/share"));
    env::split_paths(search)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("applications"))
        .collect()
}

impl<H: SetupHost> OmarchySetup<H> {
    pub fn new(dirs: SetupDirs, host: H) -> Self {
        Self {
            application_dirs: vec![dirs.system_applications.clone()],
            appimage_inspector: PathBuf::from("7z"),
            system_install: None,
            dirs,
            host,
            assets: None,
            hotkeys: None,
            last_error: Mutex::new(None),
            listed_restarts: Mutex::new(None),
            seen_unreadable: Mutex::new(HashSet::new()),
        }
    }

    /// Configure a package-managed system install fallback when no per-user
    /// `versions/current` install exists.
    pub fn with_system_install(mut self, install: SystemInstall) -> Self {
        self.system_install = Some(install);
        self
    }

    pub fn with_assets(mut self, assets: Arc<dyn CorrectionAssetHandler>) -> Self {
        self.assets = Some(assets);
        self
    }

    /// Replace `7z` as the program that lists an unknown AppImage.
    pub fn with_appimage_inspector(mut self, inspector: impl Into<PathBuf>) -> Self {
        self.appimage_inspector = inspector.into();
        self
    }

    pub fn config_home(&self) -> &Path {
        &self.dirs.config
    }

    pub fn data_home(&self) -> &Path {
        &self.dirs.data
    }

    /// Display path for `gram doctor`: the system package directory when a
    /// package-managed install is active, otherwise the ADR 0001 per-user path.
    pub fn install_path_display(&self) -> String {
        if let Some(system) = self.using_system_install() {
            system.root.display().to_string()
        } else {
            "~/.local/share/gram/versions/current".to_owned()
        }
    }

    pub fn steps(&self) -> Vec<SetupStep> {
        let mut steps = vec![
            SetupStep {
                id: "welcome".into(),
                title: "Welcome".into(),
                depends_on: Vec::new(),
                needs_app_restart: false,
            },
            SetupStep {
                id: "accessibility".into(),
                title: "Accessibility".into(),
                depends_on: Vec::new(),
                needs_app_restart: true,
            },
            SetupStep {
                id: "input-method".into(),
                title: "Input method".into(),
                depends_on: Vec::new(),
                needs_app_restart: false,
            },
            SetupStep {
                id: "keys".into(),
                title: "Keys".into(),
                depends_on: Vec::new(),
                needs_app_restart: false,
            },
        ];
        let mut try_deps = vec!["keys".into(), "accessibility".into()];
        if self.assets.is_some() {
            steps.push(SetupStep {
                id: "correction-assets".into(),
                title: "Correction assets".into(),
                depends_on: Vec::new(),
                needs_app_restart: false,
            });
            try_deps.push("correction-assets".into());
        }
        steps.push(SetupStep {
            id: "restarts".into(),
            title: "Restarts".into(),
            depends_on: vec!["accessibility".into()],
            needs_app_restart: false,
        });
        steps.push(SetupStep {
            id: "try-it".into(),
            title: "Try it".into(),
            depends_on: try_deps,
            needs_app_restart: false,
        });
        steps
    }

    /// Read the open-app list once. A refresh checks Restarts and draws the list
    /// from this, so Hyprland and AT-SPI are asked one time.
    pub async fn load_restarts(&self) -> Result<Vec<AppRestart>, String> {
        let result = self.read_restarts().await;
        *self.listed_restarts.lock().unwrap() = Some(result.clone());
        result
    }

    /// Drop the shared list so the next check reads the windows again.
    pub fn clear_listed_restarts(&self) {
        *self.listed_restarts.lock().unwrap() = None;
    }

    /// Open apps that need one restart. An error is the same one the Restarts step shows.
    pub async fn restart_list(&self) -> Result<Vec<AppRestart>, String> {
        if let Some(result) = self.listed_restarts.lock().unwrap().clone() {
            return result;
        }
        self.read_restarts().await
    }

    async fn read_restarts(&self) -> Result<Vec<AppRestart>, String> {
        let launcher_classes = self
            .launchers()
            .iter()
            .flat_map(|app| app.class_names().map(str::to_owned))
            .collect();
        let mut apps = self.host.restart_apps(launcher_classes).await?;
        let mut seen_unreadable = self.seen_unreadable.lock().unwrap();
        // Keep showing a tick if an app we asked the user to restart becomes readable.
        // Its old process can disappear from the list before the new one opens.
        apps.retain(|app| {
            let class = app.name.to_ascii_lowercase();
            if !app.readable {
                seen_unreadable.insert(class);
                true
            } else {
                seen_unreadable.contains(&class)
            }
        });
        Ok(apps)
    }

    pub async fn check(&self, id: &str) -> PlatformResult<SetupStatus> {
        if id == "keys" && self.uses_hyprland_conf() {
            return self.check_manual_keys().await;
        }
        // Said before any click, and ahead of a stale error: there is nothing Fix can do.
        if id == "keys" && self.omarchy() && self.keeps_gram_lua() {
            return Ok(SetupStatus::Manual {
                guidance: HAND_EDITED.into(),
            });
        }
        if let Some(error) = self.error_for(id) {
            return Ok(SetupStatus::NeedsFix { guidance: error });
        }
        if !self.omarchy() && !matches!(id, "welcome" | "restarts" | "try-it" | "correction-assets")
        {
            return Ok(SetupStatus::NeedsFix {
                guidance: missing_omarchy(id)?,
            });
        }
        match id {
            "welcome" | "try-it" => Ok(SetupStatus::Ready { warning: None }),
            "accessibility" => self.check_accessibility().await,
            "input-method" => self.check_input().await,
            "keys" => self.check_keys().await,
            "correction-assets" => match self.assets.as_ref().map(|assets| assets.verify()) {
                Some(Ok(())) => Ok(SetupStatus::Ready { warning: None }),
                Some(Err(guidance)) => Ok(SetupStatus::NeedsFix { guidance }),
                None => Err(PlatformError::Unsupported),
            },
            "restarts" => self.check_restarts().await,
            _ => Err(PlatformError::Unsupported),
        }
    }

    pub async fn fix(&self, id: &str, consent: &mut impl Consent) -> Result<(), String> {
        self.clear_error(id);
        if !known(id) {
            return Err("Operation unavailable here".into());
        }
        if !self.omarchy() && id != "correction-assets" {
            return Ok(());
        }
        let result = match id {
            "welcome" | "restarts" | "try-it" => Ok(()),
            "accessibility" => self.fix_accessibility(consent).await,
            "input-method" => self.fix_input(consent).await,
            "keys" => self.fix_keys(consent).await,
            "correction-assets" => self.fix_assets(consent),
            _ => Ok(()),
        };
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.set_error(id, error.clone());
                Err(error)
            }
        }
    }

    pub async fn reset(&self, id: &str, consent: &mut impl Consent) -> Result<(), String> {
        if !known(id) {
            return if self.omarchy() {
                Err("Operation unavailable here".into())
            } else {
                Ok(())
            };
        }
        let mut errors = Vec::new();
        if self.omarchy() {
            let result = match id {
                "welcome" | "restarts" | "try-it" | "correction-assets" => Ok(()),
                "accessibility" => self.reset_accessibility(consent).await,
                "input-method" => self.reset_input(consent).await,
                "keys" => self.reset_keys(consent).await,
                _ => Err("Operation unavailable here".into()),
            };
            if let Err(error) = result {
                push_step_error(&mut errors, id, error);
            }
        }
        if !self.omarchy()
            && id == "accessibility"
            && let Err(error) = self.reset_desktops(consent).await
        {
            push_step_error(&mut errors, id, error);
        }
        // The installer is not an Omarchy step. Clean it once, on the input-method
        // pass, including machines that are not Omarchy.
        if id == "input-method"
            && let Err(error) = self.remove_login_unit(consent).await
        {
            push_step_error(&mut errors, "login-unit", error);
        }
        finish_errors(errors)
    }

    fn omarchy(&self) -> bool {
        self.dirs.omarchy.is_dir()
    }

    /// Whether accessibility is on, read again before it counts as off or unknown.
    ///
    /// Since at-spi2-core 2.61, at-spi-bus-launcher sets IsEnabled only while some
    /// program has event listeners on the accessibility bus. gram's own watch is one
    /// such program, so IsEnabled drops to false each time a Fix or an Always-on watch
    /// ends. The switch the user turned on is still saved in toolkit-accessibility, so
    /// that counts as on. Before 2.61, IsEnabled reads that same setting.
    async fn accessibility(&self) -> Accessibility {
        let mut saved = None;
        let mut answered_off = false;
        let mut error = String::new();
        for (attempt, wait) in BUS_REREADS.iter().enumerate() {
            if attempt > 0 {
                tokio::time::sleep(*wait).await;
            }
            match self.host.accessibility_enabled().await {
                Ok(true) => return Accessibility::On,
                Ok(false) => {
                    if saved.is_none() {
                        saved = Some(self.host.accessibility_setting().await);
                    }
                    if saved == Some(Some(true)) {
                        return Accessibility::On;
                    }
                    answered_off = true;
                }
                Err(message) => error = message,
            }
        }
        if answered_off {
            Accessibility::Off
        } else {
            Accessibility::Unknown(error)
        }
    }

    async fn check_accessibility(&self) -> PlatformResult<SetupStatus> {
        let mut gaps = Vec::new();
        let mut notes = Vec::new();
        match self.accessibility().await {
            Accessibility::On => {}
            Accessibility::Off => gaps.push("Turn on the accessibility bus".to_owned()),
            Accessibility::Unknown(error) => notes.push(format!(
                "Cannot tell whether the accessibility bus is on ({error}). Check again in a moment"
            )),
        }
        for path in self.flag_paths() {
            if !has_flag(&read(&path).unwrap_or_default()) {
                let name = file_name(&path);
                gaps.push(format!("Add {FLAG} to {name}"));
            }
        }
        if !env_ok(&read(&self.env_path()).unwrap_or_default()) {
            gaps.push(
                "Set GNOME_ACCESSIBILITY, QT_LINUX_ACCESSIBILITY_ALWAYS_ON and ACCESSIBILITY_ENABLED for Firefox, GTK and Qt"
                    .to_owned(),
            );
        }
        if let Some(message) = self.blocking_environment() {
            gaps.push(message);
        }
        let launchers = self.launchers();
        for app in launchers.iter().filter(|app| !app.ready()) {
            let action = if self.launcher_drifted(app) {
                "Restore Text access for"
            } else {
                "Enable Text access for"
            };
            gaps.push(format!(
                "{action} {} ({}) with ACCESSIBILITY_ENABLED=1 and {FLAG}",
                app.name, app.id
            ));
        }
        for pref in self.firefox_prefs() {
            if pref_disables_accessibility(&read(&pref).unwrap_or_default()) {
                gaps.push(format!(
                    "Set accessibility.force_disabled to 0 in {}",
                    pref.display()
                ));
            }
        }
        if gaps.is_empty() {
            if launchers.is_empty() {
                notes.push("No bundled Electron app (such as Slack or T3 Code) is installed, so there is no desktop entry to override".to_owned());
            }
            let warning = (!notes.is_empty()).then(|| format!("{}.", notes.join(". ")));
            Ok(SetupStatus::Ready { warning })
        } else {
            gaps.extend(notes);
            Ok(SetupStatus::NeedsFix {
                guidance: gaps.join(". "),
            })
        }
    }

    async fn check_input(&self) -> PlatformResult<SetupStatus> {
        let mut gaps = Vec::new();
        if let Err(message) = self.library_line() {
            gaps.push(message);
        }
        if !self.library_so().is_file() {
            gaps.push(format!(
                "Install gram's add-on library at {}",
                self.library_so().display()
            ));
        }
        match self.host.addon_version().await {
            Some(version) if version == expected_addon_version() => {}
            Some(version) => gaps.push(format!(
                "The gram add-on answered {version}; expected {}",
                expected_addon_version()
            )),
            None => gaps.push(
                "The gram add-on did not answer. Restart fcitx5 after installing it".to_owned(),
            ),
        }
        finish(gaps, None)
    }

    async fn check_manual_keys(&self) -> PlatformResult<SetupStatus> {
        let hotkeys = match self.configured_hotkeys() {
            Ok(hotkeys) => hotkeys,
            Err(guidance) => return Ok(SetupStatus::NeedsFix { guidance }),
        };
        let binds = match self.host.live_binds().await {
            Ok(binds) => binds,
            Err(error) => {
                return Ok(SetupStatus::Manual {
                    guidance: format!(
                        "Cannot read Hyprland's binds: {error}\n{}",
                        self.hyprland_conf_guidance(&hotkeys)
                    ),
                });
            }
        };
        let clashes = bind_clashes(&binds, &hotkeys);
        let warning = (!clashes.is_empty()).then(|| clashes.join("; "));
        if live_key_gap(&binds, &hotkeys).is_none() {
            Ok(SetupStatus::Ready { warning })
        } else {
            let manual = self.hyprland_conf_guidance(&hotkeys);
            Ok(SetupStatus::Manual {
                guidance: match warning {
                    Some(warning) => format!("{warning}\n{manual}"),
                    None => manual,
                },
            })
        }
    }

    async fn check_keys(&self) -> PlatformResult<SetupStatus> {
        let hotkeys = match self.configured_hotkeys() {
            Ok(hotkeys) => hotkeys,
            Err(guidance) => return Ok(SetupStatus::NeedsFix { guidance }),
        };
        let file_gap = self.keys_gap(&hotkeys);
        let binds = match self.host.live_binds().await {
            Ok(binds) => binds,
            Err(error) => {
                let mut gaps = Vec::new();
                if let Some(gap) = file_gap {
                    gaps.push(gap);
                }
                gaps.push(format!("Read Hyprland's binds: {error}"));
                return finish(gaps, None);
            }
        };
        let clashes = bind_clashes(&binds, &hotkeys);
        let mut gaps = Vec::new();
        if let Some(gap) = &file_gap {
            gaps.push(gap.clone());
        } else if let Some(gap) = live_key_gap(&binds, &hotkeys) {
            gaps.push(gap);
        }
        if gaps.is_empty() {
            return finish(
                Vec::new(),
                (!clashes.is_empty()).then(|| clashes.join("; ")),
            );
        }
        if !clashes.is_empty() {
            let gap = gaps.last_mut().expect("a gap was just pushed");
            gap.push_str(". ");
            gap.push_str(&clashes.join("; "));
        }
        finish(gaps, None)
    }

    async fn fix_accessibility(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut failure = None;
        // Only a bus that answered "off" is turned on. A bus that gives no answer would
        // refuse the change too, and the check already says it cannot tell.
        if self.accessibility().await == Accessibility::Off {
            let approved = consent.approve(session_change(
                "Turn on the accessibility bus (org.a11y.Status.IsEnabled).",
            ));
            if approved && let Err(error) = self.host.enable_accessibility().await {
                failure = Some(error);
            }
        }
        for path in self.flag_paths() {
            let current = read(&path)?;
            if has_flag(&current) {
                continue;
            }
            let next = append_flag_block(&current);
            self.write_user(consent, &path, &next, &format!("# gram\n{FLAG}"))?;
        }
        let env_was_ready = env_ok(&read(&self.env_path())?);
        if !env_was_ready {
            self.write_own(consent, &self.env_path(), ENV_FILE, ENV_FILE)?;
        }
        if let Err(error) = self
            .fix_desktops(self.launchers().iter().filter(|app| !app.ready()), consent)
            .await
        {
            failure.get_or_insert(error);
        }
        for pref in self.firefox_prefs() {
            let current = read(&pref)?;
            if let Some(next) = enable_firefox(&current) {
                self.write_user(
                    consent,
                    &pref,
                    &next,
                    "user_pref(\"accessibility.force_disabled\", 0); // # gram",
                )?;
            }
        }
        // Session environment is last. A missing dbus-update-activation-environment
        // must not skip the Slack and Firefox edits above. Applying it is a session
        // change and needs a yes, including the first time the file is written.
        if env_ok(&read(&self.env_path())?) {
            let apply = consent.approve(session_change(
                "Apply GNOME_ACCESSIBILITY, QT_LINUX_ACCESSIBILITY_ALWAYS_ON and ACCESSIBILITY_ENABLED to this session.",
            ));
            if apply && let Err(error) = self.host.apply_session_environment().await {
                failure.get_or_insert(error);
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    async fn fix_input(&self, consent: &mut impl Consent) -> Result<(), String> {
        let system_conf_ready = self.using_system_install().is_some()
            && !self.addon_conf().exists()
            && self.library_line().is_ok();
        if !system_conf_ready {
            let conf = self.addon_conf_text();
            if read(&self.addon_conf())? != conf {
                self.write_own(consent, &self.addon_conf(), &conf, &conf)?;
            }
        }
        if !self.restart_input(consent).await? {
            return Ok(());
        }
        // The directory fallback is only useful once the library is on disk and
        // fcitx5 still did not load it. A missing library cannot be found by path.
        // The add-on registers a moment after fcitx5 restarts. Wait before deciding
        // it failed and writing the directory fallback.
        if self.library_so().is_file() && !self.addon_answers_soon().await {
            let drop_in = self.drop_in_text();
            let drop_in_path = self.drop_in_path();
            let already = read(&drop_in_path)? == drop_in;
            let written = if already {
                true
            } else {
                self.write_own(consent, &drop_in_path, &drop_in, &drop_in)?
            };
            // A declined override must not reload systemd.
            if written
                && consent.approve(session_change(
                    "Reload systemd user units so fcitx5 sees the add-on directory.",
                ))
            {
                self.host.daemon_reload().await?;
            }
            self.restart_input(consent).await?;
        }
        Ok(())
    }

    fn fix_assets(&self, consent: &mut impl Consent) -> Result<(), String> {
        let Some(assets) = &self.assets else {
            return Err("Correction assets check is unavailable".into());
        };
        if !consent.approve(PlannedChange {
            path: None,
            preview: "Verify Correction files, repair them if needed, and reload the engine."
                .into(),
            kind: ChangeKind::Own,
        }) {
            return Ok(());
        }
        assets.repair()
    }

    async fn fix_keys(&self, consent: &mut impl Consent) -> Result<(), String> {
        if self.uses_hyprland_conf() {
            return Ok(());
        }
        let hotkeys = self.configured_hotkeys()?;
        self.bind_keys(&hotkeys, consent).await
    }

    /// Write gram's Hyprland file for `hotkeys`, reload and check they are live. It never
    /// reads the configured shortcuts, so what the caller approved is what gets bound.
    async fn bind_keys(&self, hotkeys: &Hotkeys, consent: &mut impl Consent) -> Result<(), String> {
        let lua = gram_lua(hotkeys, &self.gram_bin());
        let mut changed = false;
        // Checked before anything else, so a refused fix changes nothing.
        if self.write_gram_lua(&lua, consent)? {
            changed = true;
        }
        if self.hyprland_lua().is_file() {
            let current = read(&self.hyprland_lua())?;
            if let Some(next) = ensure_require(&current)
                && self.write_user(consent, &self.hyprland_lua(), &next, REQUIRE)?
            {
                changed = true;
            }
        }
        let loaded = live_key_gap(&self.host.live_binds().await?, hotkeys).is_none();
        if changed || !loaded {
            let approved = consent.approve(session_change("Reload Hyprland so gram's keys load."));
            if approved {
                self.host.reload_keys().await?;
            }
        }
        Ok(())
    }

    async fn reset_accessibility(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut errors = Vec::new();
        for path in self.flag_paths() {
            match flag_needs_reset(&path) {
                Ok(false) => continue,
                Ok(true) => {
                    if consent.approve(user_change(
                        &path,
                        "Remove the # gram accessibility flag and gram's backup.",
                    )) {
                        note(&mut errors, reset_flag_file(&path));
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        let env = self.env_path();
        if env.is_file() && consent.approve(own_change(&env, "Remove gram's environment file.")) {
            match fs::remove_file(&env).map_err(|error| write_error(&env, error)) {
                Ok(()) => note(
                    &mut errors,
                    write_atomic(&self.session_unset_pending(), "pending\n"),
                ),
                Err(error) => errors.push(error),
            }
        }
        // A declined removal leaves the file, so the unset is not offered yet.
        // A declined or failed unset leaves the marker, so the next reset offers it again.
        // systemctl can drop the variables for later processes. dbus-update-activation-environment
        // has no unset, so programs activated on this login keep the old values until the next login.
        if self.session_unset_pending().is_file()
            && consent.approve(session_change(
                "Unset the accessibility variables for this session. The dbus activation environment cannot be cleared until the next login.",
            ))
        {
            match self.host.clear_session_environment().await {
                Ok(()) => note(
                    &mut errors,
                    fs::remove_file(self.session_unset_pending())
                        .map_err(|error| write_error(&self.session_unset_pending(), error)),
                ),
                Err(error) => errors.push(error),
            }
        }
        note(&mut errors, self.reset_desktops(consent).await);
        for pref in self.firefox_prefs() {
            match backed_change(&pref) {
                Ok(false) => continue,
                Ok(true) => {
                    if consent.approve(user_change(
                        &pref,
                        "Restore this Firefox preference from gram's backup.",
                    )) {
                        note(&mut errors, restore_backed_up(&pref));
                    }
                }
                Err(error) => errors.push(error),
            }
        }
        finish_errors(errors)
    }

    async fn reset_input(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut removed = false;
        let mut dropped = false;
        let drop_in = self.drop_in_path();
        for path in [self.addon_conf(), drop_in.clone()] {
            if !path.is_file() {
                continue;
            }
            let preview = if path == drop_in {
                "Remove gram's fcitx5 systemd override."
            } else {
                "Remove gram's fcitx5 add-on descriptor."
            };
            if !consent.approve(own_change(&path, preview)) {
                continue;
            }
            if let Err(error) = fs::remove_file(&path).map_err(|error| write_error(&path, error)) {
                errors.push(error);
                continue;
            }
            removed = true;
            dropped = dropped || path == drop_in;
            if path == drop_in {
                note(&mut errors, remove_dir_if_empty(path.parent()));
            }
        }
        if dropped
            && consent.approve(session_change(
                "Reload systemd user units so the fcitx5 override is gone.",
            ))
            && let Err(error) = self.host.daemon_reload().await
        {
            errors.push(error);
        }
        if removed && let Err(error) = self.restart_input(consent).await {
            errors.push(error);
        }
        finish_errors(errors)
    }

    /// The installer writes `gram.service` and the launch-at-login link.
    /// Neither is a setup step, but reset removes both.
    async fn remove_login_unit(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut errors = Vec::new();
        note(&mut errors, self.stop_running_daemon(consent).await);
        let unit = self.unit_path();
        let wants = self.wants_path();
        let mut removed = false;
        if present(&unit) && consent.approve(own_change(&unit, "Remove gram's systemd user unit."))
        {
            match fs::remove_file(&unit).map_err(|error| write_error(&unit, error)) {
                Ok(()) => removed = true,
                Err(error) => errors.push(error),
            }
        }
        if present(&wants)
            && consent.approve(own_change(&wants, "Remove gram's launch-at-login link."))
        {
            match fs::remove_file(&wants).map_err(|error| write_error(&wants, error)) {
                Ok(()) => {
                    removed = true;
                    note(&mut errors, remove_dir_if_empty(wants.parent()));
                }
                Err(error) => errors.push(error),
            }
        }
        if removed
            && consent.approve(session_change(
                "Reload systemd user units so gram no longer starts at login.",
            ))
            && let Err(error) = self.host.daemon_reload().await
        {
            errors.push(error);
        }
        note(&mut errors, self.remove_owned_install(consent));
        finish_errors(errors)
    }

    /// Ask before stopping a running daemon. A decline or a failed stop leaves it
    /// running until logout, and the rest of the cleanup still runs.
    async fn stop_running_daemon(&self, consent: &mut impl Consent) -> Result<(), String> {
        // `systemctl stop` fails with "not loaded" when no user or system unit was installed.
        // A versions directory alone is not a unit, whereas a system install ships
        // `/usr/lib/systemd/user/gram.service`.
        if !present(&self.unit_path()) && self.using_system_install().is_none() {
            return Ok(());
        }
        if !consent.approve(session_change(
            "Stop gram.service before its files are removed.",
        )) {
            consent.notify("gram keeps running until logout.");
            return Ok(());
        }
        if let Err(error) = self.host.stop_daemon().await {
            consent.notify("gram keeps running until logout.");
            return Err(format!("gram keeps running until logout: {error}"));
        }
        Ok(())
    }

    /// Installer files that are not settings, keys or models.
    fn remove_owned_install(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut errors = Vec::new();
        let desktop = self.dirs.data.join("applications/gram.desktop");
        if present(&desktop) && consent.approve(own_change(&desktop, "Remove gram's launcher.")) {
            note(
                &mut errors,
                fs::remove_file(&desktop).map_err(|error| write_error(&desktop, error)),
            );
        }
        let hicolor = self.dirs.data.join("icons/hicolor");
        let icons: Vec<PathBuf> = [
            "scalable/apps/gram.svg",
            "symbolic/apps/gram.tray-symbolic.svg",
            "symbolic/apps/gram.tray-muted-symbolic.svg",
            "symbolic/apps/gram.tray-needs-setup-symbolic.svg",
            // Tray icon names before #100.
            "symbolic/apps/gram-symbolic.svg",
            "symbolic/apps/gram-muted-symbolic.svg",
            "symbolic/apps/gram-needs-setup-symbolic.svg",
            "16x16/apps/gram.png",
            "22x22/apps/gram.png",
            "24x24/apps/gram.png",
            "32x32/apps/gram.png",
            "48x48/apps/gram.png",
            "64x64/apps/gram.png",
            "128x128/apps/gram.png",
            "256x256/apps/gram.png",
            "512x512/apps/gram.png",
        ]
        .into_iter()
        .map(|rel| hicolor.join(rel))
        .filter(|path| present(path))
        .collect();
        if !icons.is_empty() && consent.approve(own_change(&hicolor, "Remove gram's icons.")) {
            for icon in icons {
                note(
                    &mut errors,
                    fs::remove_file(&icon).map_err(|error| write_error(&icon, error)),
                );
            }
        }
        for name in ["first-run", "install-complete", "setup-complete"] {
            let marker = self.dirs.data.join("gram").join(name);
            if present(&marker)
                && consent.approve(own_change(&marker, format!("Remove gram's {name} marker.")))
            {
                note(
                    &mut errors,
                    fs::remove_file(&marker).map_err(|error| write_error(&marker, error)),
                );
            }
        }
        let versions = self.versions_dir();
        let bin = self.command_link();
        if link_points_into(&bin, &versions)
            && consent.approve(own_change(&bin, "Remove the gram command link."))
        {
            note(
                &mut errors,
                fs::remove_file(&bin).map_err(|error| write_error(&bin, error)),
            );
        }
        // A declined descriptor, drop-in, unit or command link can still name a file
        // inside versions. Leave the tree until nothing points into it, and say which.
        if present(&versions) {
            let reasons = self.install_reference_reasons();
            if !reasons.is_empty() {
                let verb = if reasons.len() == 1 {
                    "points"
                } else {
                    "point"
                };
                consent.notify(&format!(
                    "gram's installed files stay because {} still {verb} into them.",
                    english_list(&reasons)
                ));
            } else if consent.approve(own_change(&versions, "Remove gram's installed files.")) {
                note(
                    &mut errors,
                    fs::remove_dir_all(&versions).map_err(|error| write_error(&versions, error)),
                );
            }
        }
        finish_errors(errors)
    }

    async fn reset_keys(&self, consent: &mut impl Consent) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut removed = false;
        let hyprland = self.hyprland_lua();
        if hyprland.is_file() {
            match read(&hyprland) {
                Ok(current) => {
                    match restored_text(&hyprland, &current, ensure_require, strip_require) {
                        Ok(next) if next != current => {
                            match hyprland_restore_preview(&hyprland, &next) {
                                Ok(mut preview) => {
                                    if has_require(&current) && self.keeps_gram_lua() {
                                        preview.push('\n');
                                        preview.push_str(KEPT_BINDS_STOP);
                                    }
                                    if consent.approve(user_change(&hyprland, preview)) {
                                        let write = if next.is_empty() {
                                            restore_when_result_is_empty(&hyprland)
                                        } else {
                                            write_atomic(&hyprland, &next)
                                        };
                                        match write {
                                            Ok(()) => {
                                                note(&mut errors, discard_backup(&hyprland));
                                                removed = true;
                                            }
                                            Err(error) => errors.push(error),
                                        }
                                    }
                                }
                                Err(error) => errors.push(error),
                            }
                        }
                        Ok(_) => note(&mut errors, discard_backup(&hyprland)),
                        Err(error) => errors.push(error),
                    }
                }
                Err(error) => errors.push(error),
            }
        } else {
            note(&mut errors, discard_backup(&hyprland));
        }
        // gram.lua is what `require("hypr.gram")` loads. Remove it only after that line is gone.
        let require_remains = hyprland.is_file()
            && match read(&hyprland) {
                Ok(text) => has_require(&text),
                Err(_) => true,
            };
        if !require_remains {
            match self.remove_gram_lua(consent) {
                Ok(gone) => removed |= gone,
                Err(error) => errors.push(error),
            }
        }
        if removed
            && consent.approve(session_change(
                "Reload Hyprland so gram's keys are removed.",
            ))
            && let Err(error) = self.host.reload_keys().await
        {
            errors.push(error);
        }
        finish_errors(errors)
    }

    fn write_user(
        &self,
        consent: &mut impl Consent,
        path: &Path,
        contents: &str,
        preview: &str,
    ) -> Result<bool, String> {
        if !consent.approve(user_change(path, preview)) {
            return Ok(false);
        }
        backup(path)?;
        write_atomic(path, contents)?;
        Ok(true)
    }

    fn write_own(
        &self,
        consent: &mut impl Consent,
        path: &Path,
        contents: &str,
        preview: &str,
    ) -> Result<bool, String> {
        if !consent.approve(own_change(path, preview)) {
            return Ok(false);
        }
        write_atomic(path, contents)?;
        Ok(true)
    }

    async fn addon_answers(&self) -> bool {
        self.host.addon_version().await.as_deref() == Some(expected_addon_version())
    }

    async fn addon_answers_soon(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if self.addon_answers().await {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn check_restarts(&self) -> PlatformResult<SetupStatus> {
        let apps = match self.restart_list().await {
            Ok(apps) => apps,
            Err(error) => {
                return Ok(SetupStatus::NeedsFix {
                    guidance: format!("Cannot list open apps: {error}"),
                });
            }
        };
        let pending: Vec<_> = apps
            .iter()
            .filter(|app| !app.readable)
            .map(|app| app.name.as_str())
            .collect();
        if pending.is_empty() {
            Ok(SetupStatus::Ready { warning: None })
        } else {
            Ok(SetupStatus::NeedsFix {
                guidance: format!("Restart {}", pending.join(" and ")),
            })
        }
    }

    async fn restart_input(&self, consent: &mut impl Consent) -> Result<bool, String> {
        let approved = consent.approve(session_change(
            "Restart fcitx5 so the gram add-on can load. This interrupts input for a moment.",
        ));
        if !approved {
            return Ok(false);
        }
        self.host.restart_input_method().await?;
        Ok(true)
    }

    fn flag_paths(&self) -> Vec<PathBuf> {
        let mut paths = vec![
            self.dirs.config.join("chromium-flags.conf"),
            self.dirs.config.join("electron-flags.conf"),
        ];
        for (flags_file, desktop_files) in OPTIONAL_FLAG_FILES {
            let path = self.dirs.config.join(flags_file);
            if path.is_file()
                || backup_path(&path).is_file()
                || desktop_files
                    .iter()
                    .any(|file| self.has_desktop_entry(file))
            {
                paths.push(path);
            }
        }
        if let Ok(entries) = fs::read_dir(&self.dirs.config) {
            let mut extra = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    let name = file_name(path);
                    name.starts_with("electron")
                        && name.ends_with("-flags.conf")
                        && name != "electron-flags.conf"
                })
                .collect::<Vec<_>>();
            extra.sort();
            paths.extend(extra);
        }
        paths
    }

    fn env_path(&self) -> PathBuf {
        self.dirs.config.join("environment.d/gram.conf")
    }

    fn applications(&self) -> PathBuf {
        self.dirs.data.join("applications")
    }

    fn system_desktop(&self, id: &str) -> Option<PathBuf> {
        self.application_dirs
            .iter()
            .map(|directory| directory.join(id))
            .find(|path| path.is_file())
    }

    fn has_desktop_entry(&self, file: &str) -> bool {
        std::iter::once(self.applications())
            .chain(self.application_dirs.iter().cloned())
            .map(|dir| dir.join(file))
            .find(|path| path.is_file())
            .is_some_and(|path| !desktop::hidden(&read(&path).unwrap_or_default()))
    }

    fn launchers(&self) -> Vec<desktop::Launcher> {
        let mut roots = vec![self.applications()];
        roots.extend(self.application_dirs.iter().cloned());
        desktop::discover(&roots, &self.appimage_inspector)
    }

    fn launcher_target(&self, app: &desktop::Launcher) -> PathBuf {
        if app.path.starts_with(self.applications()) {
            app.path.clone()
        } else {
            self.applications().join(&app.id)
        }
    }

    fn launcher_drifted(&self, app: &desktop::Launcher) -> bool {
        let target = self.launcher_target(app);
        app.managed() || backup_path(&target).exists() || desktop_source_path(&target).exists()
    }

    fn desktop_groups(launchers: &[desktop::Launcher]) -> BTreeMap<&str, Vec<&desktop::Launcher>> {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for launcher in launchers {
            groups
                .entry(launcher.group.as_str())
                .or_default()
                .push(launcher);
        }
        for group in groups.values_mut() {
            // Use the display name and ID from a visible launcher when there is one.
            group.sort_by_key(|app| app.no_display);
        }
        groups
    }

    fn desktop_offer(&self, group: &[&desktop::Launcher]) -> Option<DesktopSetupApp> {
        let first = group.first()?;
        let missing: Vec<_> = group.iter().filter(|app| !app.ready()).collect();
        if missing.is_empty() {
            return None;
        }
        Some(DesktopSetupApp {
            id: first.id.clone(),
            name: first.name.clone(),
            repair: missing.iter().any(|app| self.launcher_drifted(app)),
            changes: missing
                .iter()
                .map(|app| DesktopSetupChange {
                    path: self.launcher_target(app).display().to_string(),
                    preview: self.desktop_change_preview(app),
                })
                .collect(),
        })
    }

    /// The current per-app launcher changes shown in Settings.
    pub fn desktop_offers(&self) -> Vec<DesktopSetupApp> {
        let launchers = self.launchers();
        let mut offers: Vec<_> = Self::desktop_groups(&launchers)
            .values()
            .filter_map(|group| self.desktop_offer(group))
            .collect();
        offers.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        offers
    }

    /// The one app whose windows carry this class, and whether its launchers are ready.
    pub fn desktop_for_class(&self, class: &str) -> Option<(String, bool)> {
        let launchers = self.launchers();
        let groups = Self::desktop_groups(&launchers);
        let mut matching = groups
            .values()
            .filter(|group| group.iter().any(|app| app.matches_class(class)));
        let group = matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        Some((group[0].name.clone(), group.iter().all(|app| app.ready())))
    }

    /// The user approved precisely the launcher changes that Settings displayed.
    pub async fn enable_desktop(&self, offer: &DesktopSetupApp) -> Result<(), String> {
        let launchers = self.launchers();
        let groups = Self::desktop_groups(&launchers);
        let group = groups
            .values()
            .find(|group| group[0].id == offer.id)
            .filter(|group| self.desktop_offer(group).as_ref() == Some(offer))
            .ok_or("The app launcher changed. Review the current changes and try again.")?;
        let mut consent = Offered {
            offer,
            changed: false,
        };
        self.fix_desktops(
            group.iter().copied().filter(|app| !app.ready()),
            &mut consent,
        )
        .await?;
        if consent.changed {
            return Err(
                "The app launcher changed. Review the current changes and try again.".into(),
            );
        }
        Ok(())
    }

    async fn fix_desktops<'a>(
        &self,
        launchers: impl IntoIterator<Item = &'a desktop::Launcher>,
        consent: &mut impl Consent,
    ) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut changed = false;
        let mut launchers: Vec<_> = launchers.into_iter().collect();
        // A symlink must be replaced before anything it points through changes under it,
        // so the longest chains go first.
        launchers.sort_by_cached_key(|app| std::cmp::Reverse(link_depth(&app.path)));
        for app in launchers {
            match self.fix_desktop(app, consent) {
                Ok(written) => changed |= written,
                Err(error) => errors.push(error),
            }
        }
        if changed {
            note(
                &mut errors,
                self.host
                    .refresh_desktop_database(&self.applications())
                    .await,
            );
        }
        finish_errors(errors)
    }

    fn desktop_change_preview(&self, app: &desktop::Launcher) -> String {
        // A write that cannot be planned says why in place of its changes.
        self.plan_write(app, &self.launcher_target(app))
            .map_or_else(|error| error, |plan| plan.preview)
    }

    /// Show what writing one launcher will do and, with a yes, do exactly that. If
    /// the launcher or gram's saved files change meanwhile, ask again.
    fn fix_desktop(
        &self,
        app: &desktop::Launcher,
        consent: &mut impl Consent,
    ) -> Result<bool, String> {
        let path = self.launcher_target(app);
        let mut plan = self.plan_write(app, &path)?;
        for _ in 0..3 {
            if !consent.approve(user_change(&path, plan.preview.clone())) {
                return Ok(false);
            }
            let _lock = desktop_lock(&self.applications())?;
            let now = self.plan_write(app, &path)?;
            if now == plan {
                self.write_desktop_override(app, &path, plan)?;
                return Ok(true);
            }
            plan = now;
        }
        Err(format!("{} keeps changing. Try again.", path.display()))
    }

    /// What writing this launcher would do, from the files as they are now.
    fn plan_write(&self, app: &desktop::Launcher, path: &Path) -> Result<Planned, String> {
        let changed = || {
            format!(
                "{} changed before gram could update it. Try again.",
                app.path.display()
            )
        };
        let in_place = app.path == path;
        if !in_place && path.symlink_metadata().is_ok() {
            return Err(changed());
        }
        let current = app.reload(&self.appimage_inspector).ok_or_else(changed)?;
        let recovery = Recovery::of(path);
        let action = if !in_place {
            WriteAction::FromSystem
        } else {
            match self.ownership(&app.id, path) {
                Ok(Saved::File(_)) => WriteAction::Owned(Kind::File, None),
                Ok(Saved::Link(_)) => WriteAction::Owned(Kind::Symlink, None),
                Ok(Saved::Generated(system)) => WriteAction::Owned(Kind::Generated, system),
                // Settings gram may have written must not become part of an "original".
                Err(_)
                    if (recovery.exist() || desktop::managed(&current.source))
                        && desktop::carries_settings(
                            &current.source,
                            recovery.original().as_deref(),
                        ) =>
                {
                    if path.is_symlink() {
                        return Err(format!(
                            "{} is a symlink with accessibility settings that gram did not leave there. gram will not replace it; edit it by hand.",
                            path.display()
                        ));
                    }
                    WriteAction::Retain
                }
                Err(_) => WriteAction::SaveCurrent,
            }
        };
        let note = match &action {
            WriteAction::FromSystem if recovery.backup.symlink_metadata().is_ok() => {
                "gram creates this file from the system launcher and discards its older saved copy."
            }
            WriteAction::FromSystem => "gram creates this file from the system launcher.",
            WriteAction::Owned(_, Some(_)) if recovery.backup.symlink_metadata().is_ok() => {
                "gram saves the system launcher this file was generated from and discards its saved copy of its own override."
            }
            WriteAction::Owned(_, Some(_)) => {
                "gram saves the system launcher this file was generated from."
            }
            WriteAction::Owned(_, None) => "gram keeps the copy it saved earlier.",
            WriteAction::SaveCurrent if recovery.exist() => {
                "This launcher changed since gram wrote it. gram replaces its saved copy with the current file."
            }
            WriteAction::SaveCurrent => "gram saves a copy of the current file first.",
            WriteAction::Retain => {
                "This launcher changed and still has accessibility settings. gram edits it and leaves its saved files as they are; gram reset may leave it for you to clean up."
            }
        };
        let link = if action == WriteAction::SaveCurrent && path.is_symlink() {
            " The symlink here becomes a regular file; the file it points to is not changed."
        } else {
            ""
        };
        Ok(Planned {
            preview: format!("{}\n{note}{link}", desktop_preview(&current)),
            next: current.override_text(),
            source: current.source,
            action,
        })
    }

    fn write_desktop_override(
        &self,
        app: &desktop::Launcher,
        path: &Path,
        plan: Planned,
    ) -> Result<(), String> {
        let recovery = Recovery::of(path);
        // Every write replaces the launcher entry itself, never what a symlink names.
        let kind = match plan.action {
            WriteAction::FromSystem => {
                save_desktop(&app.path, &recovery.source, &plan.source)?;
                remove_desktop_file(&recovery.backup)?;
                Kind::Generated
            }
            WriteAction::Owned(kind, system) => {
                if let Some((system_path, system)) = system {
                    // An earlier gram generated this override without keeping its source.
                    save_desktop(&system_path, &recovery.source, &system)?;
                    remove_desktop_file(&recovery.backup)?;
                }
                kind
            }
            WriteAction::SaveCurrent => {
                if let Ok(link) = fs::read_link(path) {
                    // Preserve both the existing symlink and its bytes at the time of approval.
                    save_desktop(path, &recovery.source, &plan.source)?;
                    replace_desktop_link(&link, &recovery.backup)?;
                    Kind::Symlink
                } else {
                    save_desktop(path, &recovery.backup, &plan.source)?;
                    remove_desktop_file(&recovery.source)?;
                    Kind::File
                }
            }
            // The saved files stay as they are, present or not.
            WriteAction::Retain => return save_desktop(&app.path, path, &plan.next),
        };
        save_desktop(&app.path, &recovery.kind, kind.name())?;
        save_desktop(&app.path, &recovery.written, &plan.next)?;
        save_desktop(&app.path, path, &plan.next)
    }

    /// What reset may restore, only when the launcher is exactly what gram wrote.
    fn ownership(&self, id: &str, path: &Path) -> Result<Saved, NotOwned> {
        let recovery = Recovery::of(path);
        // Gram writes regular files. A symlink here is someone else's, whatever it names.
        if !is_regular_file(path) {
            return Err(NotOwned::Changed);
        }
        let current = fs::read(path).map_err(|_| NotOwned::Changed)?;
        if recovery.recorded() {
            let written = fs::read(&recovery.written).map_err(|_| NotOwned::UnreadableRecord)?;
            if written != current {
                return Err(NotOwned::Changed);
            }
            let kind = fs::read_to_string(&recovery.kind)
                .ok()
                .and_then(|name| Kind::named(&name))
                .ok_or(NotOwned::UnreadableRecord)?;
            return recovery.saved(kind).ok_or(NotOwned::NoSavedCopy);
        }
        // No record. Released versions never kept a source copy, so one here means
        // the record is lost.
        if recovery.source.symlink_metadata().is_ok() {
            return Err(NotOwned::Changed);
        }
        let system = self
            .system_desktop(id)
            .and_then(|system| read(&system).ok().map(|text| (system, text)));
        let wrote = |bytes: &[u8], original: &str, user_file: bool| {
            desktop::legacy_overrides(id, original, user_file, system.is_some())
                .iter()
                .any(|output| output.as_bytes() == bytes)
        };
        let generated = system
            .as_ref()
            .filter(|(_, text)| wrote(&current, text, false));
        if recovery.backup.symlink_metadata().is_ok() {
            if !is_regular_file(&recovery.backup) {
                return Err(NotOwned::Changed);
            }
            let saved = fs::read_to_string(&recovery.backup).map_err(|_| NotOwned::Changed)?;
            // Some released versions also backed up the override they had generated.
            let own_override = system
                .as_ref()
                .is_some_and(|(_, text)| wrote(saved.as_bytes(), text, false));
            if own_override {
                return generated
                    .map(|found| Saved::Generated(Some(found.clone())))
                    .ok_or(NotOwned::Changed);
            }
            return if wrote(&current, &saved, true) {
                Ok(Saved::File(saved))
            } else {
                Err(NotOwned::Changed)
            };
        }
        generated
            .map(|found| Saved::Generated(Some(found.clone())))
            .ok_or(NotOwned::Changed)
    }

    fn desktop_id(&self, path: &Path) -> String {
        let relative = path.strip_prefix(self.applications()).unwrap_or(path);
        relative.to_string_lossy().replace('/', "-")
    }

    async fn reset_desktops(&self, consent: &mut impl Consent) -> Result<(), String> {
        let directory = self.applications();
        let mut errors = Vec::new();
        let mut changed = false;
        for path in desktop_reset_paths(&directory) {
            match self.reset_desktop_override(&path, consent) {
                Ok(updated) => changed |= updated,
                Err(error) => errors.push(error),
            }
        }
        if changed {
            note(
                &mut errors,
                self.host.refresh_desktop_database(&directory).await,
            );
        }
        finish_errors(errors)
    }

    fn reset_desktop_override(
        &self,
        path: &Path,
        consent: &mut impl Consent,
    ) -> Result<bool, String> {
        let id = self.desktop_id(path);
        let recovery = Recovery::of(path);
        if let Err(reason) = self.ownership(&id, path) {
            let current = read(path).unwrap_or_default();
            // Without saved files, only a launcher that looks like gram's is worth a word.
            if recovery.exist()
                || (desktop::managed(&current) && desktop::has_launch_flags(&current))
            {
                consent.notify(&kept_launcher(path, &recovery, reason));
            }
            return Ok(false);
        }
        if !consent.approve(user_change(
            path,
            "Remove gram's changes to this app launcher.",
        )) {
            return Ok(false);
        }
        let _lock = desktop_lock(&self.applications())?;
        // It can change while the question is open.
        let saved = match self.ownership(&id, path) {
            Ok(saved) => saved,
            Err(reason) => {
                consent.notify(&kept_launcher(path, &recovery, reason));
                return Ok(false);
            }
        };
        match saved {
            Saved::Link(link) => replace_desktop_link(&link, path)?,
            Saved::File(original) => {
                save_desktop(&recovery.backup, path, &original)?;
                if desktop::managed(&original) && desktop::has_launch_flags(&original) {
                    // The file gram last saved already carried settings from before.
                    consent.notify(&format!(
                        "Restored {}. It already had accessibility settings when gram saved it. {}",
                        path.display(),
                        inspection_steps(&original, None)
                    ));
                }
            }
            Saved::Generated(_) => remove_desktop_file(path)?,
        }
        remove_desktop_file(&recovery.backup)?;
        remove_desktop_file(&recovery.source)?;
        remove_desktop_file(&recovery.written)?;
        remove_desktop_file(&recovery.kind)?;
        Ok(true)
    }

    fn firefox_prefs(&self) -> Vec<PathBuf> {
        let root = self.dirs.home.join(".mozilla/firefox");
        let Ok(entries) = fs::read_dir(&root) else {
            return Vec::new();
        };
        let mut paths = entries
            .flatten()
            .map(|entry| entry.path().join("user.js"))
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    fn blocking_environment(&self) -> Option<String> {
        let directory = self.dirs.config.join("environment.d");
        let Ok(entries) = fs::read_dir(&directory) else {
            return None;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if file_name(&path) == "gram.conf" {
                continue;
            }
            let Ok(text) = read(&path) else {
                continue;
            };
            let blocks = text.lines().any(|line| {
                let line = line.trim();
                !line.starts_with('#')
                    && (line.starts_with("NO_AT_BRIDGE=") || line.starts_with("GTK_A11Y=none"))
            });
            if blocks {
                return Some(format!(
                    "Unset NO_AT_BRIDGE and GTK_A11Y=none in {}. Setup cannot change that file. GTK stays on the accessibility bus only when those are unset",
                    path.display()
                ));
            }
        }
        None
    }

    fn using_system_install(&self) -> Option<&SystemInstall> {
        let user_bin = installed_binary(&self.dirs.data);
        let user_addon = self
            .dirs
            .data
            .join("gram/versions/current/lib/libgramaddon.so");
        (!user_bin.exists() && !user_addon.exists())
            .then_some(self.system_install.as_ref())
            .flatten()
    }

    fn addon_conf(&self) -> PathBuf {
        self.dirs.data.join("fcitx5/addon/gram.conf")
    }

    fn library(&self) -> PathBuf {
        if let Some(system) = self.using_system_install() {
            return system.addon_library.clone();
        }
        self.dirs
            .data
            .join("gram/versions/current/lib/libgramaddon")
    }

    fn gram_bin(&self) -> PathBuf {
        if let Some(system) = self.using_system_install() {
            return system.binary.clone();
        }
        installed_binary(&self.dirs.data)
    }

    fn library_so(&self) -> PathBuf {
        self.library().with_extension("so")
    }

    fn drop_in_path(&self) -> PathBuf {
        self.dirs
            .config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf")
    }

    fn addon_conf_text(&self) -> String {
        include_str!("../../../data/gram-addon.conf.in")
            .replace("@LIBRARY@", &self.library().display().to_string())
    }

    fn drop_in_text(&self) -> String {
        let library = self.library();
        let directory = library
            .parent()
            .unwrap_or(Path::new("/usr/lib/fcitx5"))
            .display();
        format!("[Service]\nEnvironment=FCITX_ADDON_DIRS={directory}:/usr/lib/fcitx5\n")
    }

    fn library_line(&self) -> Result<(), String> {
        if let Some(system) = self.using_system_install()
            && !self.addon_conf().exists()
        {
            let text = read(&system.addon_conf).unwrap_or_default();
            if let Some(line) = text.lines().find(|line| line.starts_with("Library=")) {
                let path = line.trim_start_matches("Library=");
                if path == "libgramaddon"
                    || (Path::new(path).is_absolute()
                        && !path.ends_with(".so")
                        && Path::new(path) == system.addon_library)
                {
                    return Ok(());
                }
            }
        }
        let text = read(&self.addon_conf()).unwrap_or_default();
        let Some(line) = text.lines().find(|line| line.starts_with("Library=")) else {
            return Err(
                "Install the gram fcitx5 add-on descriptor with an absolute Library= path"
                    .to_owned(),
            );
        };
        let path = line.trim_start_matches("Library=");
        if Path::new(path).is_absolute()
            && !path.ends_with(".so")
            && Path::new(path) == self.library()
        {
            Ok(())
        } else {
            Err(format!(
                "Set Library={} in the gram add-on descriptor (absolute path, no .so)",
                self.library().display()
            ))
        }
    }

    fn gram_lua(&self) -> PathBuf {
        self.dirs.config.join("hypr/gram.lua")
    }

    fn hyprland_lua(&self) -> PathBuf {
        self.dirs.config.join("hypr/hyprland.lua")
    }

    fn hyprland_conf(&self) -> PathBuf {
        self.dirs.config.join("hypr/hyprland.conf")
    }

    fn uses_hyprland_conf(&self) -> bool {
        !self.hyprland_lua().is_file() && self.hyprland_conf().is_file()
    }

    fn hyprland_conf_guidance(&self, hotkeys: &Hotkeys) -> String {
        let mut lines = conf_lines(hotkeys, &self.gram_bin());
        lines.push("layerrule = no_anim on, match:namespace gram-status".to_owned());
        format!(
            "Hyprland's hyprland.conf is not configured automatically. Add these lines to {} and reload Hyprland:\n{}",
            self.hyprland_conf().display(),
            lines.join("\n")
        )
    }

    fn session_unset_pending(&self) -> PathBuf {
        self.dirs.config.join("gram/session-env-pending")
    }

    fn unit_path(&self) -> PathBuf {
        self.dirs.config.join("systemd/user/gram.service")
    }

    fn wants_path(&self) -> PathBuf {
        self.dirs
            .config
            .join("systemd/user/graphical-session.target.wants/gram.service")
    }

    fn versions_dir(&self) -> PathBuf {
        self.dirs.data.join("gram/versions")
    }

    fn command_link(&self) -> PathBuf {
        self.dirs.home.join(".local/bin/gram")
    }

    fn install_reference_reasons(&self) -> Vec<&'static str> {
        let versions = self.versions_dir();
        let mut reasons = Vec::new();
        if file_points_into(&self.addon_conf(), &versions) {
            reasons.push("the add-on descriptor");
        }
        if file_points_into(&self.drop_in_path(), &versions) {
            reasons.push("the fcitx5 override");
        }
        if file_points_into(&self.unit_path(), &versions) {
            reasons.push("the systemd unit");
        }
        if link_points_into(&self.command_link(), &versions) {
            reasons.push("the gram command link");
        }
        reasons
    }

    fn keys_gap(&self, hotkeys: &Hotkeys) -> Option<String> {
        let mut gaps = Vec::new();
        if read(&self.gram_lua()).unwrap_or_default() != gram_lua(hotkeys, &self.gram_bin()) {
            let [fix, review, rewrite] = Trigger::ALL.map(|trigger| hotkeys.get(trigger));
            gaps.push(format!(
                "Write gram's Hyprland file with {fix}, {review}, {rewrite} and the no_anim layer rule"
            ));
        }
        if !self.hyprland_lua().is_file() {
            gaps.push(
                "Hyprland's hyprland.lua is missing, so gram cannot add its require line"
                    .to_owned(),
            );
        } else if !has_require(&read(&self.hyprland_lua()).unwrap_or_default()) {
            gaps.push("Add require(\"hypr.gram\") to hyprland.lua".to_owned());
        }
        (!gaps.is_empty()).then(|| gaps.join(". "))
    }

    fn error_for(&self, id: &str) -> Option<String> {
        self.last_error
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|(step, error)| (step == id).then(|| error.clone()))
    }

    fn set_error(&self, id: &str, error: String) {
        *self.last_error.lock().unwrap() = Some((id.to_owned(), error));
    }

    fn clear_error(&self, id: &str) {
        let mut slot = self.last_error.lock().unwrap();
        if slot.as_ref().is_some_and(|(step, _)| step == id) {
            *slot = None;
        }
    }
}

/// Runs setup without connecting to Hyprland or AT-SPI. `gram setup` and `gram doctor` use this.
/// The consent is the one `gram setup` shows. The Settings page does not use `fix_setup`;
/// it calls [`OmarchySetup::fix`] with the consent on screen.
pub struct SetupAdapter<H, C = Accept> {
    inner: Arc<OmarchySetup<H>>,
    consent: tokio::sync::Mutex<C>,
}

impl<H: SetupHost, C: Consent> SetupAdapter<H, C> {
    pub fn with_consent(inner: OmarchySetup<H>, consent: C) -> Self {
        Self::sharing(Arc::new(inner), consent)
    }

    /// Share the engine a page already holds, so a check and a fix see the same files.
    pub fn sharing(inner: Arc<OmarchySetup<H>>, consent: C) -> Self {
        Self {
            inner,
            consent: tokio::sync::Mutex::new(consent),
        }
    }
}

impl<H: SetupHost, C: Consent> PlatformAdapter for SetupAdapter<H, C> {
    async fn read(&self, _: &FieldId) -> PlatformResult<TextSnapshot> {
        Err(PlatformError::Unsupported)
    }

    async fn locate(&self, _: &FieldId, _: LocateTarget) -> PlatformResult<FieldGeometry> {
        Err(PlatformError::Unsupported)
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        Err(PlatformError::Unsupported)
    }

    async fn replace(&self, _: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        Err(PlatformError::Unsupported)
    }

    async fn watch(&self) -> PlatformResult<EventStream<Invalidation>> {
        Err(PlatformError::Unsupported)
    }

    async fn setup_steps(&self) -> PlatformResult<Vec<SetupStep>> {
        Ok(self.inner.steps())
    }

    async fn check_setup(&self, id: &str) -> PlatformResult<SetupStatus> {
        self.inner.check(id).await
    }

    async fn fix_setup(&self, id: &str) -> Result<(), SetupError> {
        let mut consent = self.consent.lock().await;
        self.inner
            .fix(id, &mut *consent)
            .await
            .map_err(SetupError::Failed)
    }

    async fn reset_setup(&self, id: &str) -> Result<(), SetupError> {
        let mut consent = self.consent.lock().await;
        self.inner
            .reset(id, &mut *consent)
            .await
            .map_err(SetupError::Failed)
    }

    fn hotkey_policy(&self) -> HotkeyPolicy {
        crate::hotkey_policy()
    }

    async fn bind_label(&self, _: Trigger) -> PlatformResult<String> {
        Err(PlatformError::Unsupported)
    }

    fn undo_label(&self) -> String {
        "Ctrl+Z".to_owned()
    }

    async fn can_catch_keys(&self, _: &FieldId) -> PlatformResult<bool> {
        Err(PlatformError::Unsupported)
    }

    async fn catch_keys(
        &self,
        _: &FieldId,
        _: &[CaughtKey],
        _: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        Err(PlatformError::Unsupported)
    }

    async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        Err(PlatformError::Unsupported)
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        Err(PlatformError::Unsupported)
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        Err(PlatformError::Unsupported)
    }

    async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
        Err(PlatformError::Unsupported)
    }

    async fn store_secret(&self, _: SecretStore, _: &str, _: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }

    async fn read_secret(&self, _: SecretStore, _: &str) -> PlatformResult<Option<String>> {
        Err(PlatformError::Unsupported)
    }

    async fn autostart_enabled(&self) -> PlatformResult<bool> {
        Err(PlatformError::Unsupported)
    }

    async fn set_autostart(&self, _: bool) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }

    async fn install_and_restart(&self, _: &VerifiedBuild) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }
}

fn finish(gaps: Vec<String>, warning: Option<String>) -> PlatformResult<SetupStatus> {
    if gaps.is_empty() {
        Ok(SetupStatus::Ready { warning })
    } else {
        Ok(SetupStatus::NeedsFix {
            guidance: gaps.join(". "),
        })
    }
}

fn known(id: &str) -> bool {
    matches!(
        id,
        "welcome"
            | "accessibility"
            | "input-method"
            | "keys"
            | "correction-assets"
            | "restarts"
            | "try-it"
    )
}

fn missing_omarchy(id: &str) -> PlatformResult<String> {
    Ok(match id {
        "accessibility" => {
            "Omarchy was not detected. The accessibility bus, Chromium and Electron flags, Firefox, GTK and Qt settings, and the Slack override are missing."
        }
        "input-method" => {
            "Omarchy was not detected. omarchy-fcitx5.service is not available, so the gram add-on is not installed."
        }
        "keys" => {
            "Omarchy was not detected. Hyprland's Lua config is not available, so gram's keys are not installed."
        }
        _ => return Err(PlatformError::Unsupported),
    }
    .to_owned())
}

/// Installed binary path under `data` (`$XDG_DATA_HOME` or `~/.local/share`).
pub fn installed_binary(data: &Path) -> PathBuf {
    data.join("gram/versions/current/gram")
}

/// Resolve an absolute path to the `gram` binary from the user data dir, a
/// package-managed system install, or the running exe.
pub fn default_installed_binary() -> Option<PathBuf> {
    if let Some(data) = crate::xdg_dir("XDG_DATA_HOME", ".local/share") {
        let user = installed_binary(&data);
        if user.exists() {
            return Some(user);
        }
        if let Some(system) = detect_system_install() {
            return Some(system.binary);
        }
        return Some(user);
    }
    env::current_exe().ok()
}

fn shell_quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    let safe = !text.is_empty()
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'.' | b'-' | b'_' | b'/' | b'@' | b'%' | b'+' | b'=' | b',' | b':'
                )
        });
    if safe {
        text.into_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn lua_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn trigger_command(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Fix => "fix",
        Trigger::Review => "review",
        Trigger::Rewrite => "rewrite",
    }
}

/// Format one `hl.bind(...)` line invoking `gram_bin` with an absolute path.
pub fn lua_bind_line(chord: &str, trigger: Trigger, gram_bin: &Path) -> String {
    let cmd = format!(
        "{} trigger {}",
        shell_quote(gram_bin),
        trigger_command(trigger)
    );
    format!(
        "hl.bind(\"{chord}\", hl.dsp.exec_cmd(\"{}\"), {{ description = \"{}\" }})",
        lua_escape(&cmd),
        crate::bind_description(trigger)
    )
}

fn has_flag(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        !line.is_empty()
            && !line.starts_with('#')
            && line.split_whitespace().any(|word| word == FLAG)
    })
}

fn env_ok(text: &str) -> bool {
    let has = |key: &str| text.lines().any(|line| line.trim() == key);
    has("GNOME_ACCESSIBILITY=1")
        && has("QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1")
        && has("ACCESSIBILITY_ENABLED=1")
        && !text.contains("NO_AT_BRIDGE")
        && !text.contains("GTK_A11Y=")
}

fn append_flag_block(current: &str) -> String {
    let mut next = current.to_owned();
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str("# gram\n");
    next.push_str(FLAG);
    next.push('\n');
    next
}

fn strip_flag_block(text: &str) -> String {
    let lines = split_keep(text);
    let mut kept = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].0.trim() == "# gram" {
            if lines
                .get(index + 1)
                .is_some_and(|(line, _)| line.trim() == FLAG)
            {
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        kept.push(lines[index]);
        index += 1;
    }
    join_keep(&kept)
}

fn pref_disables_accessibility(text: &str) -> bool {
    text.lines().any(disables_accessibility)
}

fn disables_accessibility(line: &str) -> bool {
    let line = line.trim();
    !line.starts_with("//")
        && line.contains("accessibility.force_disabled")
        && (line.contains(", 1)") || line.contains(", true)"))
}

fn enable_firefox(text: &str) -> Option<String> {
    if !pref_disables_accessibility(text) {
        return None;
    }
    let lines = text
        .lines()
        .map(|line| {
            if disables_accessibility(line) {
                "user_pref(\"accessibility.force_disabled\", 0); // # gram".to_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>();
    Some(finish_lines(
        &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        true,
    ))
}

/// Optional Chromium-family and Electron-wrapper flag files written only when the
/// corresponding desktop entry is installed (or the flags file already exists).
const OPTIONAL_FLAG_FILES: &[(&str, &[&str])] = &[
    (
        "chrome-flags.conf",
        &["google-chrome.desktop", "com.google.Chrome.desktop"],
    ),
    ("brave-flags.conf", &["brave-browser.desktop"]),
    ("vivaldi-stable.conf", &["vivaldi-stable.desktop"]),
    (
        "claude-desktop-flags.conf",
        &["com.anthropic.Claude.desktop", "claude-desktop.desktop"],
    ),
    (
        "code-flags.conf",
        &[
            "code.desktop",
            "code-oss.desktop",
            "visual-studio-code.desktop",
        ],
    ),
];

fn desktop_preview(app: &desktop::Launcher) -> String {
    app.override_text()
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with("Exec=") || line.starts_with("DBusActivatable="))
        .collect::<Vec<_>>()
        .join("\n")
}

fn desktop_source_path(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.gram-source", file_name(path)))
}

/// The files gram keeps next to a launcher it wrote.
struct Recovery {
    /// The user's own file, or their symlink, as it was.
    backup: PathBuf,
    /// What an override was generated from, or the contents behind a saved symlink.
    source: PathBuf,
    /// The exact bytes gram wrote.
    written: PathBuf,
    /// What the launcher was before gram: [`Kind::name`].
    kind: PathBuf,
}

impl Recovery {
    fn of(path: &Path) -> Self {
        let beside = |suffix: &str| path.with_file_name(format!("{}.{suffix}", file_name(path)));
        Self {
            backup: backup_path(path),
            source: desktop_source_path(path),
            written: beside("gram-written"),
            kind: beside("gram-kind"),
        }
    }

    /// The saved files that are there.
    fn surviving(&self) -> Vec<&Path> {
        [&self.backup, &self.source, &self.written, &self.kind]
            .into_iter()
            .map(PathBuf::as_path)
            .filter(|path| path.symlink_metadata().is_ok())
            .collect()
    }

    fn exist(&self) -> bool {
        !self.surviving().is_empty()
    }

    /// Gram recorded what it wrote here, even if part of the record is now lost.
    fn recorded(&self) -> bool {
        [&self.written, &self.kind]
            .iter()
            .any(|path| path.symlink_metadata().is_ok())
    }

    /// What putting the launcher back means, only with the copy that kind needs.
    fn saved(&self, kind: Kind) -> Option<Saved> {
        match kind {
            Kind::File if is_regular_file(&self.backup) => {
                fs::read_to_string(&self.backup).ok().map(Saved::File)
            }
            Kind::File => None,
            Kind::Symlink => fs::read_link(&self.backup).ok().map(Saved::Link),
            Kind::Generated => (is_regular_file(&self.source)
                && self.backup.symlink_metadata().is_err())
            .then_some(Saved::Generated(None)),
        }
    }

    /// The text of the launcher as it was before gram.
    fn original(&self) -> Option<String> {
        if is_regular_file(&self.backup)
            && let Ok(saved) = fs::read_to_string(&self.backup)
            // Some released versions also backed up their own override.
            && !(desktop::managed(&saved) && desktop::has_launch_flags(&saved))
        {
            return Some(saved);
        }
        fs::read_to_string(&self.source).ok()
    }
}

fn is_regular_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}

/// What a launcher was before gram wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Symlink,
    /// There was no user launcher: gram generated one from the system's.
    Generated,
}

impl Kind {
    const ALL: [Self; 3] = [Self::File, Self::Symlink, Self::Generated];

    fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Symlink => "symlink",
            Self::Generated => "generated",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

enum Saved {
    Link(PathBuf),
    File(String),
    /// With the system launcher, when no copy of the source was kept.
    Generated(Option<(PathBuf, String)>),
}

enum NotOwned {
    Changed,
    UnreadableRecord,
    NoSavedCopy,
}

/// One approved launcher write: what was read, what will be written and what
/// happens to the saved files.
#[derive(PartialEq, Eq)]
struct Planned {
    action: WriteAction,
    source: String,
    next: String,
    preview: String,
}

#[derive(PartialEq, Eq)]
enum WriteAction {
    /// A new user override of a system launcher.
    FromSystem,
    /// The launcher is exactly what gram wrote.
    Owned(Kind, Option<(PathBuf, String)>),
    /// The current file becomes the saved copy.
    SaveCurrent,
    /// The launcher changed and still holds settings, so the saved files stay.
    Retain,
}

/// Approves only the changes a Settings offer showed.
struct Offered<'a> {
    offer: &'a DesktopSetupApp,
    changed: bool,
}

impl Consent for Offered<'_> {
    fn approve(&mut self, change: PlannedChange) -> bool {
        let shown = self.offer.changes.iter().any(|shown| {
            change.preview == shown.preview
                && change
                    .path
                    .as_ref()
                    .is_some_and(|path| path.display().to_string() == shown.path)
        });
        self.changed |= !shown;
        shown
    }
}

fn kept_launcher(path: &Path, recovery: &Recovery, reason: NotOwned) -> String {
    let saved = if recovery.exist() {
        let paths: Vec<_> = recovery
            .surviving()
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        format!(" Files gram saved: {}.", paths.join(", "))
    } else {
        String::new()
    };
    if path.symlink_metadata().is_err() {
        return format!(
            "{} is gone, so gram restored nothing.{saved}",
            path.display()
        );
    }
    let why = match reason {
        _ if !recovery.exist() => "gram cannot tell that it wrote this file".to_owned(),
        _ if path.is_symlink() => "it is a symlink, which gram does not follow".to_owned(),
        NotOwned::Changed => "it changed since gram wrote it".to_owned(),
        NotOwned::NoSavedCopy => "gram's saved copy of the original is missing".to_owned(),
        NotOwned::UnreadableRecord => format!(
            "gram cannot read its record of what it wrote ({})",
            recovery.written.display()
        ),
    };
    let current = fs::read_to_string(path).unwrap_or_default();
    format!(
        "Left {} in place: {why}. {}{saved}",
        path.display(),
        inspection_steps(&current, Some(recovery))
    )
}

/// What to look at before taking anything out of a launcher by hand.
fn inspection_steps(current: &str, recovery: Option<&Recovery>) -> String {
    let original = recovery.and_then(Recovery::original);
    // Only gram's own record can show that gram turned D-Bus activation off.
    let recorded_off = recovery
        .and_then(|recovery| fs::read_to_string(&recovery.written).ok())
        .is_some_and(|written| desktop::dbus_activatable(&written) == Some(false))
        && original.as_deref().and_then(desktop::dbus_activatable) == Some(true);
    let dbus = if recorded_off {
        " Also check DBusActivatable: gram's record shows it changed true to false."
    } else if desktop::dbus_activatable(current).is_some()
        || original
            .as_deref()
            .and_then(desktop::dbus_activatable)
            .is_some()
    {
        " Also check DBusActivatable: gram cannot tell whether it set the current value."
    } else {
        ""
    };
    format!(
        "Inspect the ACCESSIBILITY_ENABLED=1 env assignment and {FLAG} on its Exec= lines.{dbus} gram cannot tell which of these settings are its own, so compare before you edit."
    )
}

/// How many symlinks lead from `path` to a file.
fn link_depth(path: &Path) -> usize {
    let mut current = path.to_path_buf();
    // The kernel gives up on longer chains.
    (0..40)
        .take_while(|_| {
            let Ok(target) = fs::read_link(&current) else {
                return false;
            };
            current = current.parent().unwrap_or(Path::new(".")).join(target);
            true
        })
        .count()
}

fn desktop_reset_paths(root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(dir) = directories.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                directories.push(path);
                continue;
            }
            let name = file_name(&path);
            let name = name
                .strip_suffix(".gram-backup")
                .or_else(|| name.strip_suffix(".gram-source"))
                .or_else(|| name.strip_suffix(".gram-written"))
                .or_else(|| name.strip_suffix(".gram-kind"))
                .unwrap_or(&name);
            if name.ends_with(".desktop") {
                paths.push(path.with_file_name(name));
            }
        }
    }
    paths.sort_unstable();
    paths.dedup();
    paths
}

fn desktop_lock(directory: &Path) -> Result<fs::File, String> {
    fs::create_dir_all(directory).map_err(|error| write_error(directory, error))?;
    let dir = fs::File::open(directory).map_err(|error| write_error(directory, error))?;
    dir.lock().map_err(|error| write_error(directory, error))?;
    Ok(dir)
}

fn desktop_temporary(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    path.with_extension(format!(
        "gram-new-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn replace_desktop_link(link: &Path, path: &Path) -> Result<(), String> {
    let temporary = desktop_temporary(path);
    std::os::unix::fs::symlink(link, &temporary).map_err(|error| write_error(&temporary, error))?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(temporary);
        return Err(write_error(path, error));
    }
    Ok(())
}

fn save_desktop(source: &Path, path: &Path, text: &str) -> Result<(), String> {
    let permissions = fs::metadata(source)
        .map_err(|error| write_error(source, error))?
        .permissions();
    let temporary = desktop_temporary(path);
    let mut file =
        fs::File::create_new(&temporary).map_err(|error| write_error(&temporary, error))?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.set_permissions(permissions)?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(|error| write_error(path, error))
}

fn remove_desktop_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(write_error(path, error)),
    }
}

fn ensure_require(text: &str) -> Option<String> {
    if has_require(text) {
        return None;
    }
    let mut next = text.to_owned();
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(REQUIRE);
    next.push('\n');
    Some(next)
}

fn has_require(text: &str) -> bool {
    text.lines().any(|line| line.trim() == REQUIRE)
}

fn strip_require(text: &str) -> String {
    let kept = split_keep(text)
        .into_iter()
        .filter(|(line, _)| line.trim() != REQUIRE)
        .collect::<Vec<_>>();
    join_keep(&kept)
}

fn text_has_gram_tag(text: &str) -> bool {
    split_keep(text).iter().any(|(line, _)| gram_tag(line))
}

/// `# gram` is gram's tag. `# grammar` is not.
fn gram_tag(line: &str) -> bool {
    line.trim_end().ends_with("# gram")
}

/// Line text plus its original ending (`\n`, `\r\n`, or nothing).
fn split_keep(text: &str) -> Vec<(&str, &str)> {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(index) = rest.find('\n') {
            let ending_at = if index > 0 && rest.as_bytes()[index - 1] == b'\r' {
                index - 1
            } else {
                index
            };
            lines.push((&rest[..ending_at], &rest[ending_at..=index]));
            rest = &rest[index + 1..];
        } else {
            lines.push((rest, ""));
            break;
        }
    }
    lines
}

fn join_keep(lines: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (text, ending) in lines {
        out.push_str(text);
        out.push_str(ending);
    }
    out
}

fn english_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first, second] => format!("{first} and {second}"),
        [head @ .., last] => format!("{}, and {last}", head.join(", ")),
    }
}

fn finish_lines(lines: &[&str], trailing_newline: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut text = lines.join("\n");
    if trailing_newline {
        text.push('\n');
    }
    text
}

fn backup(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Ok(());
    }
    let backup = backup_path(path);
    if backup.exists() {
        return Ok(());
    }
    write_backup(path, &backup)
}

fn write_backup(path: &Path, backup: &Path) -> Result<(), String> {
    if let Some(parent) = backup.parent() {
        fs::create_dir_all(parent).map_err(|error| write_error(parent, error))?;
    }
    let meta =
        fs::metadata(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    let bytes =
        fs::read(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))?;
    let temporary = backup.with_extension("gram-new");
    fs::write(&temporary, bytes).map_err(|error| write_error(&temporary, error))?;
    fs::set_permissions(&temporary, meta.permissions())
        .map_err(|error| write_error(&temporary, error))?;
    fs::rename(&temporary, backup).map_err(|error| write_error(backup, error))
}

fn backup_path(path: &Path) -> PathBuf {
    let name = file_name(path);
    path.with_file_name(format!("{name}.gram-backup"))
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), String> {
    let path = write_target(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| write_error(parent, error))?;
    }
    let temporary = path.with_extension("gram-new");
    fs::write(&temporary, contents).map_err(|error| write_error(&temporary, error))?;
    fs::rename(&temporary, &path).map_err(|error| write_error(&path, error))
}

/// A symlinked path is written through to its target. Replacing the symlink
/// itself would turn the user's link into a regular file.
fn write_target(path: &Path) -> PathBuf {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return path.to_path_buf();
    };
    if !meta.file_type().is_symlink() {
        return path.to_path_buf();
    }
    if let Ok(target) = path.canonicalize() {
        return target;
    }
    match fs::read_link(path) {
        Ok(target) if target.is_absolute() => target,
        Ok(target) => path.parent().unwrap_or(Path::new(".")).join(target),
        Err(_) => path.to_path_buf(),
    }
}

fn read(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Ok(String::new());
    }
    fs::read_to_string(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))
}

fn write_error(path: &Path, error: std::io::Error) -> String {
    format!("Cannot write {}: {error}", path.display())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

async fn run(program: &str, args: &[&str]) -> Result<(), String> {
    command_output(program, args).await.map(|_| ())
}

async fn command_output(program: &str, args: &[&str]) -> Result<String, String> {
    let output = tokio::process::Command::new(program)
        .args(args)
        .output()
        .await
        .map_err(|error| format!("Cannot run {program}: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        Err(format!("{program} failed: {stderr}"))
    }
}

/// One open window, as Hyprland lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWindow {
    pub class: String,
    pub pid: u32,
    pub mapped: bool,
}

fn restart_windows<'a>(
    windows: &'a [OpenWindow],
    launcher_classes: &'a [String],
) -> impl Iterator<Item = &'a OpenWindow> {
    windows.iter().filter(|window| {
        let class = window.class.trim();
        window.mapped
            && (is_chromium_class(class)
                || launcher_classes
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(class)))
    })
}

/// Group open Chromium and Electron windows by class, including the classes of
/// discovered app launchers. A class is readable only when each open instance
/// has an accessibility tree.
pub fn apps_needing_restart(
    windows: &[OpenWindow],
    readable_pids: &HashSet<u32>,
    launcher_classes: &[String],
) -> Vec<AppRestart> {
    let mut apps: Vec<AppRestart> = Vec::new();
    for window in restart_windows(windows, launcher_classes) {
        let name = window.class.trim();
        let readable = readable_pids.contains(&window.pid);
        if let Some(app) = apps
            .iter_mut()
            .find(|app| app.name.eq_ignore_ascii_case(name))
        {
            app.readable &= readable;
        } else {
            apps.push(AppRestart {
                name: name.into(),
                readable,
            });
        }
    }
    apps
}

/// A focused window whose process has no accessibility root, and whose class
/// grows one after a single restart. `LinuxPlatform::focus` returns
/// [`PlatformError::NeedsRestart`] only then.
pub fn focus_needs_restart(class: &str, root_present: bool) -> bool {
    !root_present && is_chromium_class(class)
}

pub(crate) fn is_chromium_class(class: &str) -> bool {
    let class = class.trim().to_lowercase();
    matches!(
        class.as_str(),
        "chromium"
            | "google-chrome"
            | "brave"
            | "brave-browser"
            | "vivaldi-stable"
            | "slack"
            | "signal"
            | "discord"
            | "electron"
            | "code"
            | "code-oss"
            | "vesktop"
            | "t3code"
            | "t3 code"
            | "com.t3tools.t3code"
            | "claude"
            | "com.anthropic.claude"
            | "obsidian"
            | "md.obsidian.obsidian"
            | "cursor"
    ) || class.starts_with("chrome-")
        || class.contains("electron")
        || class.contains("chromium")
}

#[derive(serde::Deserialize)]
struct ListedWindow {
    #[serde(default)]
    class: String,
    #[serde(default)]
    pid: u32,
    #[serde(default = "listed_mapped")]
    mapped: bool,
}

fn listed_mapped() -> bool {
    true
}

fn parse_open_windows(json: &str) -> Result<Vec<OpenWindow>, String> {
    let listed: Vec<ListedWindow> =
        serde_json::from_str(json).map_err(|_| "Hyprland's window list is not valid".to_owned())?;
    Ok(listed
        .into_iter()
        .map(|window| OpenWindow {
            class: window.class,
            pid: window.pid,
            mapped: window.mapped,
        })
        .collect())
}

fn session_assignments() -> Vec<String> {
    [
        "GNOME_ACCESSIBILITY",
        "QT_LINUX_ACCESSIBILITY_ALWAYS_ON",
        "ACCESSIBILITY_ENABLED",
    ]
    .into_iter()
    .map(|key| format!("{key}=1"))
    .collect()
}

fn session_change(preview: impl Into<String>) -> PlannedChange {
    PlannedChange {
        path: None,
        preview: preview.into(),
        kind: ChangeKind::Session,
    }
}

fn user_change(path: &Path, preview: impl Into<String>) -> PlannedChange {
    PlannedChange {
        path: Some(path.to_owned()),
        preview: preview.into(),
        kind: ChangeKind::User,
    }
}

fn own_change(path: &Path, preview: impl Into<String>) -> PlannedChange {
    PlannedChange {
        path: Some(path.to_owned()),
        preview: preview.into(),
        kind: ChangeKind::Own,
    }
}

fn show_change(output: &mut impl Write, change: &PlannedChange) -> io::Result<()> {
    match &change.path {
        Some(path) => writeln!(output, "{}\n{}", path.display(), change.preview)?,
        None => writeln!(output, "{}", change.preview)?,
    }
    output.flush()
}

fn read_answer(input: &mut impl Read) -> String {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match input.read(&mut byte) {
            Ok(0) | Err(_) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => line.push(byte[0]),
        }
    }
    String::from_utf8_lossy(&line).trim().to_owned()
}

fn answer_is_yes(answer: &str) -> bool {
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

/// `--purge` removes settings, the fallback secrets file, keyring items and models.
/// A missing file is fine. A declined change is left in place. Other keyring items stay.
pub async fn purge_kept_data(
    config_home: &Path,
    data_home: &Path,
    connection: Option<&zbus::Connection>,
    consent: &mut impl Consent,
) -> Result<(), String> {
    let mut errors = Vec::new();
    let settings = config_home.join("gram/config.toml");
    if settings.is_file()
        && consent.approve(user_change(
            &settings,
            "Remove gram's settings (config.toml).",
        ))
        && let Err(error) = fs::remove_file(&settings)
    {
        errors.push(write_error(&settings, error));
    }
    #[cfg(feature = "local-only")]
    let _ = connection;
    #[cfg(not(feature = "local-only"))]
    {
        let secrets = config_home.join("gram/secrets");
        if secrets.is_file()
            && consent.approve(user_change(
                &secrets,
                "Remove gram's fallback secrets file.",
            ))
            && let Err(error) = fs::remove_file(&secrets)
        {
            errors.push(write_error(&secrets, error));
        }
        if let Some(connection) = connection {
            match crate::secrets::gram_keyring(connection).await {
                Ok(crate::secrets::GramKeyring::Present) => {
                    if consent.approve(session_change(
                        "Remove gram's API keys from the system keyring.",
                    )) && let Err(error) = crate::secrets::clear_keyring_on(connection).await
                    {
                        errors.push(error);
                    }
                }
                Ok(crate::secrets::GramKeyring::Absent | crate::secrets::GramKeyring::Empty) => {}
                Err(error) => errors.push(error),
            }
        }
    }
    for (relative, preview) in [
        (
            "gram/rewrite",
            "Remove the downloaded Rewrite model and its runtime.",
        ),
        (
            "gram/corrections",
            "Remove the downloaded Correction model.",
        ),
    ] {
        let path = data_home.join(relative);
        if path.exists()
            && consent.approve(user_change(&path, preview))
            && let Err(error) = fs::remove_dir_all(&path)
        {
            errors.push(write_error(&path, error));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(". "))
    }
}

fn present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn flag_needs_reset(path: &Path) -> Result<bool, String> {
    if backup_path(path).is_file() {
        return Ok(true);
    }
    if !path.is_file() {
        return Ok(false);
    }
    let current = read(path)?;
    Ok(strip_flag_block(&current) != current)
}

fn backed_change(path: &Path) -> Result<bool, String> {
    if backup_path(path).is_file() {
        return Ok(true);
    }
    if !path.is_file() {
        return Ok(false);
    }
    Ok(text_has_gram_tag(&read(path)?))
}

fn reset_flag_file(path: &Path) -> Result<(), String> {
    apply_restore(path, flag_produced, strip_flag_block)
}

fn restore_backed_up(path: &Path) -> Result<(), String> {
    apply_restore_with_backup(path, enable_firefox, restore_firefox_lines)
}

fn restore_firefox_lines(current: &str, original: Option<&str>) -> String {
    let mut originals = original
        .into_iter()
        .flat_map(split_keep)
        .map(|(line, _)| line)
        .filter(|line| disables_accessibility(line));
    let mut kept = Vec::new();
    for (line, ending) in split_keep(current) {
        if gram_tag(line) {
            if line.contains("accessibility.force_disabled")
                && let Some(prior) = originals.next()
            {
                kept.push((prior, ending));
            }
        } else {
            kept.push((line, ending));
        }
    }
    join_keep(&kept)
}

fn flag_produced(original: &str) -> Option<String> {
    if has_flag(original) {
        None
    } else {
        Some(append_flag_block(original))
    }
}

/// The bytes to write back. A backup is restored only when the file is still that
/// backup plus the lines gram added. Otherwise only gram's line is removed.
fn restored_text(
    path: &Path,
    current: &str,
    produced: impl Fn(&str) -> Option<String>,
    strip: impl Fn(&str) -> String,
) -> Result<String, String> {
    restored_text_with_backup(path, current, produced, |current, _| strip(current))
}

fn restored_text_with_backup(
    path: &Path,
    current: &str,
    produced: impl Fn(&str) -> Option<String>,
    fallback: impl Fn(&str, Option<&str>) -> String,
) -> Result<String, String> {
    let backup = backup_path(path);
    if backup.is_file() {
        let original = read(&backup)?;
        if current == original || produced(&original).as_deref() == Some(current) {
            return Ok(original);
        }
        return Ok(fallback(current, Some(&original)));
    }
    Ok(fallback(current, None))
}

fn apply_restore(
    path: &Path,
    produced: impl Fn(&str) -> Option<String>,
    strip: impl Fn(&str) -> String,
) -> Result<(), String> {
    apply_restore_with_backup(path, produced, |current, _| strip(current))
}

fn apply_restore_with_backup(
    path: &Path,
    produced: impl Fn(&str) -> Option<String>,
    fallback: impl Fn(&str, Option<&str>) -> String,
) -> Result<(), String> {
    if !path.is_file() && !backup_path(path).is_file() {
        return Ok(());
    }
    let current = if path.is_file() {
        read(path)?
    } else {
        String::new()
    };
    let next = restored_text_with_backup(path, &current, produced, fallback)?;
    if next.is_empty() {
        restore_when_result_is_empty(path)?;
    } else if next != current {
        write_atomic(path, &next)?;
    }
    discard_backup(path)
}

/// An empty backup is the file gram found. Write that empty file back.
/// Anything else that restores to nothing only contained gram's lines, so the file goes.
fn restore_when_result_is_empty(path: &Path) -> Result<(), String> {
    let backup = backup_path(path);
    if backup.is_file() && read(&backup)?.is_empty() {
        if path.exists() {
            write_atomic(path, "")?;
        }
        Ok(())
    } else if path.exists() {
        fs::remove_file(path).map_err(|error| write_error(path, error))
    } else {
        Ok(())
    }
}

fn hyprland_restore_preview(path: &Path, next: &str) -> Result<String, String> {
    if !next.is_empty() {
        return Ok("Remove the # gram line from hyprland.lua.".into());
    }
    let backup = backup_path(path);
    if backup.is_file() && read(&backup)?.is_empty() {
        return Ok("Restore hyprland.lua to the empty file gram found.".into());
    }
    Ok("Remove hyprland.lua. It only contains gram's require line.".into())
}

fn note(errors: &mut Vec<String>, result: Result<(), String>) {
    if let Err(error) = result {
        errors.push(error);
    }
}

fn push_step_error(errors: &mut Vec<String>, step: &str, error: String) {
    for line in error.lines().filter(|line| !line.is_empty()) {
        if line.starts_with(&format!("{step}:")) {
            errors.push(line.to_owned());
        } else {
            errors.push(format!("{step}: {line}"));
        }
    }
}

fn finish_errors(errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn remove_dir_if_empty(dir: Option<&Path>) -> Result<(), String> {
    let Some(dir) = dir else {
        return Ok(());
    };
    if !dir.is_dir() {
        return Ok(());
    }
    let empty = fs::read_dir(dir)
        .map_err(|error| write_error(dir, error))?
        .next()
        .is_none();
    if empty {
        fs::remove_dir(dir).map_err(|error| write_error(dir, error))?;
    }
    Ok(())
}

fn link_points_into(link: &Path, versions: &Path) -> bool {
    let Ok(target) = fs::read_link(link) else {
        return false;
    };
    let resolved = if target.is_absolute() {
        target
    } else {
        link.parent().unwrap_or(Path::new("/")).join(target)
    };
    normalize_lexical(&resolved).starts_with(normalize_lexical(versions))
}

fn file_points_into(path: &Path, versions: &Path) -> bool {
    let Ok(text) = read(path) else {
        return false;
    };
    let marker = format!("{}/", versions.display());
    text.contains(&marker)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn discard_backup(path: &Path) -> Result<(), String> {
    let backup = backup_path(path);
    if backup.is_file() {
        fs::remove_file(&backup).map_err(|error| write_error(&backup, error))?;
    }
    Ok(())
}

#[zbus::proxy(
    interface = "org.a11y.Status",
    default_service = "org.a11y.Bus",
    default_path = "/org/a11y/bus"
)]
trait A11yStatus {
    #[zbus(property)]
    fn is_enabled(&self) -> zbus::Result<bool>;

    #[zbus(property)]
    fn set_is_enabled(&self, value: bool) -> zbus::Result<()>;
}

async fn accessibility_enabled() -> Result<bool, String> {
    let proxy = a11y_proxy().await?;
    proxy
        .is_enabled()
        .await
        .map_err(|error| format!("Cannot read the accessibility bus: {error}"))
}

async fn set_accessibility_enabled(enabled: bool) -> Result<(), String> {
    let proxy = a11y_proxy().await?;
    proxy
        .set_is_enabled(enabled)
        .await
        .map_err(|error| format!("Cannot turn on the accessibility bus: {error}"))
}

async fn a11y_proxy() -> Result<A11yStatusProxy<'static>, String> {
    let connection = zbus::Connection::session()
        .await
        .map_err(|error| format!("Cannot reach the session bus: {error}"))?;
    A11yStatusProxy::builder(&connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|error| format!("Cannot reach the accessibility bus: {error}"))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn signal_window_class_matches_exactly_for_cold_focus() {
        assert!(is_chromium_class("signal"));
        assert!(is_chromium_class(" Signal "));
        assert!(!is_chromium_class("signal-monitor"));
        assert!(!is_chromium_class("other-signal"));
    }

    #[test]
    fn gram_application_dirs_overrides_xdg_data_dirs() {
        let dirs = application_dirs_from(
            Some(OsStr::new("/tmp/fixture-apps:relative/path:/tmp/more-apps")),
            Some(OsStr::new("/usr/share")),
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/tmp/fixture-apps"),
                PathBuf::from("/tmp/more-apps")
            ]
        );
        assert!(
            application_dirs_from(Some(OsStr::new("")), Some(OsStr::new("/usr/share"))).is_empty()
        );
        assert_eq!(
            application_dirs_from(None, Some(OsStr::new("/usr/share"))),
            vec![PathBuf::from("/usr/share/applications")]
        );
    }
}
