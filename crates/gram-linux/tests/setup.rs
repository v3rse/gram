#![cfg(target_os = "linux")]

use std::{
    collections::VecDeque,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use gram_core::{AppRestart, SetupMode, platform::SetupStatus, run_setup, setup::StepState};
use gram_linux::{
    Accept, ChangeKind, Consent, CorrectionAssetHandler, Decline, LiveBind, OmarchySetup,
    OpenWindow, PlannedChange, SetupAdapter, SetupDirs, SetupHost, SystemInstall, TerminalConsent,
    apps_needing_restart, expected_addon_version, focus_needs_restart, purge_kept_data,
};

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let path = base.join(format!(
            "gram-setup-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct HostState {
    log: Mutex<Vec<String>>,
    /// `org.a11y.Status.IsEnabled` once `bus_reads` is used up.
    bus: Mutex<bool>,
    /// Answers for the next IsEnabled reads, in order, before `bus` is used.
    bus_reads: Mutex<VecDeque<Result<bool, String>>>,
    bus_read_count: AtomicU64,
    /// The saved `toolkit-accessibility` setting; `None` when it cannot be read.
    saved_setting: Mutex<Option<bool>>,
    version: Mutex<Option<String>>,
    release_addon: bool,
    release_after_reload: bool,
    restarts: Mutex<u32>,
    binds: Mutex<Vec<LiveBind>>,
    load_gram_binds: AtomicBool,
    fail_session: Mutex<Option<String>>,
    fail: Mutex<Vec<String>>,
    /// `addon_version` returns nothing this many times, then the stored version.
    late_answers: Mutex<u32>,
    restart_list: Mutex<Vec<AppRestart>>,
    restart_error: Mutex<Option<String>>,
    restart_calls: AtomicU64,
    restart_classes: Mutex<Vec<String>>,
    desktop_refreshes: AtomicU64,
}

struct Recorder(Arc<HostState>);

impl Recorder {
    fn rejected(&self, action: &str) -> Result<(), String> {
        if self
            .0
            .fail
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == action)
        {
            Err(format!("{action} failed"))
        } else {
            Ok(())
        }
    }
}

impl SetupHost for Recorder {
    async fn accessibility_enabled(&self) -> Result<bool, String> {
        self.0.bus_read_count.fetch_add(1, Ordering::SeqCst);
        let scripted = self.0.bus_reads.lock().unwrap().pop_front();
        scripted.unwrap_or_else(|| Ok(*self.0.bus.lock().unwrap()))
    }

    async fn accessibility_setting(&self) -> Option<bool> {
        *self.0.saved_setting.lock().unwrap()
    }

    async fn enable_accessibility(&self) -> Result<(), String> {
        self.0
            .log
            .lock()
            .unwrap()
            .push("enable-accessibility".into());
        *self.0.bus.lock().unwrap() = true;
        // at-spi-bus-launcher saves the switch in toolkit-accessibility as well.
        *self.0.saved_setting.lock().unwrap() = Some(true);
        Ok(())
    }

    async fn addon_version(&self) -> Option<String> {
        let mut left = self.0.late_answers.lock().unwrap();
        if *left > 0 {
            *left -= 1;
            return None;
        }
        self.0.version.lock().unwrap().clone()
    }

    async fn restart_input_method(&self) -> Result<(), String> {
        self.rejected("restart-fcitx5")?;
        self.0.log.lock().unwrap().push("restart-fcitx5".into());
        let mut restarts = self.0.restarts.lock().unwrap();
        *restarts += 1;
        let release = self.0.release_addon || (self.0.release_after_reload && *restarts >= 2);
        if release {
            *self.0.version.lock().unwrap() = Some(expected_addon_version().to_owned());
        }
        Ok(())
    }

    async fn reload_keys(&self) -> Result<(), String> {
        self.rejected("reload-hyprland")?;
        self.0.log.lock().unwrap().push("reload-hyprland".into());
        if self.0.load_gram_binds.load(Ordering::Relaxed) {
            let mut binds = self.0.binds.lock().unwrap();
            binds.retain(|bind| !bind.description.starts_with("gram "));
            binds.extend(gram_binds());
        }
        Ok(())
    }

    async fn daemon_reload(&self) -> Result<(), String> {
        self.rejected("daemon-reload")?;
        self.0.log.lock().unwrap().push("daemon-reload".into());
        Ok(())
    }

    async fn live_binds(&self) -> Result<Vec<LiveBind>, String> {
        Ok(self.0.binds.lock().unwrap().clone())
    }

    async fn apply_session_environment(&self) -> Result<(), String> {
        if let Some(error) = self.0.fail_session.lock().unwrap().clone() {
            return Err(error);
        }
        self.0.log.lock().unwrap().push("apply-session".into());
        Ok(())
    }

    async fn clear_session_environment(&self) -> Result<(), String> {
        self.rejected("clear-session")?;
        self.0.log.lock().unwrap().push("clear-session".into());
        Ok(())
    }

    async fn stop_daemon(&self) -> Result<(), String> {
        self.rejected("stop-daemon")?;
        self.0.log.lock().unwrap().push("stop-daemon".into());
        Ok(())
    }

    async fn refresh_desktop_database(&self, _: &Path) -> Result<(), String> {
        self.0.desktop_refreshes.fetch_add(1, Ordering::Relaxed);
        self.rejected("refresh-desktop-database")
    }

    async fn restart_apps(&self, classes: Vec<String>) -> Result<Vec<AppRestart>, String> {
        *self.0.restart_classes.lock().unwrap() = classes;
        self.0.restart_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(error) = self.0.restart_error.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(self.0.restart_list.lock().unwrap().clone())
    }
}

fn gram_binds() -> Vec<LiveBind> {
    ["gram fix", "gram review", "gram rewrite"]
        .into_iter()
        .zip(["Super+.", "Super+Shift+.", "Super+Alt+."])
        .map(|(description, label)| LiveBind {
            description: description.into(),
            label: label.into(),
        })
        .collect()
}

struct Home {
    _root: TempRoot,
    config: PathBuf,
    data: PathBuf,
    state: Arc<HostState>,
    setup: OmarchySetup<Recorder>,
}

struct HostOptions {
    omarchy: bool,
    library: bool,
    release_addon: bool,
    release_after_reload: bool,
}

fn home(omarchy: bool, library: bool) -> Home {
    home_with(HostOptions {
        omarchy,
        library,
        release_addon: library,
        release_after_reload: false,
    })
}

fn home_with(options: HostOptions) -> Home {
    let root = TempRoot::new();
    let config = root.0.join("config");
    let data = root.0.join("data");
    let applications = root.0.join("applications");
    let marker = root.0.join("omarchy");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&applications).unwrap();
    if options.omarchy {
        fs::create_dir_all(&marker).unwrap();
    }
    fs::create_dir_all(config.join("hypr")).unwrap();
    fs::write(
        config.join("hypr/hyprland.lua"),
        "require(\"hypr.bindings\")\n",
    )
    .unwrap();
    fs::write(
        applications.join("slack.desktop"),
        "[Desktop Entry]\nName=Slack\nExec=/usr/bin/slack %U\nType=Application\n",
    )
    .unwrap();
    if options.library {
        let library = data.join("gram/versions/current/lib/libgramaddon.so");
        fs::create_dir_all(library.parent().unwrap()).unwrap();
        fs::write(&library, "addon").unwrap();
    }
    let state = Arc::new(HostState {
        log: Mutex::new(Vec::new()),
        bus: Mutex::new(false),
        bus_reads: Mutex::new(VecDeque::new()),
        bus_read_count: AtomicU64::new(0),
        saved_setting: Mutex::new(None),
        version: Mutex::new(None),
        release_addon: options.release_addon,
        release_after_reload: options.release_after_reload,
        restarts: Mutex::new(0),
        binds: Mutex::new(Vec::new()),
        load_gram_binds: AtomicBool::new(true),
        fail_session: Mutex::new(None),
        fail: Mutex::new(Vec::new()),
        late_answers: Mutex::new(0),
        restart_list: Mutex::new(Vec::new()),
        restart_error: Mutex::new(None),
        restart_calls: AtomicU64::new(0),
        restart_classes: Mutex::new(Vec::new()),
        desktop_refreshes: AtomicU64::new(0),
    });
    let setup = OmarchySetup::new(
        SetupDirs {
            home: root.0.join("home"),
            config: config.clone(),
            data: data.clone(),
            system_applications: applications,
            omarchy: marker,
        },
        Recorder(state.clone()),
    );
    Home {
        _root: root,
        config,
        data,
        state,
        setup,
    }
}

impl Home {
    fn write_system_app(&self, file: &str, contents: &str) -> PathBuf {
        let path = self._root.0.join("applications").join(file);
        fs::write(&path, contents).unwrap();
        path
    }

    fn user_app_path(&self, file: &str) -> PathBuf {
        self.data.join("applications").join(file)
    }

    fn write_user_app(&self, file: &str, contents: &str) -> PathBuf {
        let path = self.user_app_path(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    fn fake_appimage(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self._root.0.join("apps").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

#[tokio::test]
async fn setup_on_a_fresh_omarchy_home_writes_tagged_backups_and_passes_the_same_checks() {
    let home = home(true, true);
    fs::create_dir_all(home._root.0.join("home/.mozilla/firefox/profile")).unwrap();
    fs::write(
        home._root.0.join("home/.mozilla/firefox/profile/user.js"),
        "user_pref(\"accessibility.force_disabled\", 1);\n",
    )
    .unwrap();
    fs::write(
        home.config.join("electron43-flags.conf"),
        "--ozone-platform=wayland\n",
    )
    .unwrap();
    let chromium = home.config.join("chromium-flags.conf");
    let hyprland = home.config.join("hypr/hyprland.lua");
    let original_hyprland = fs::read_to_string(&hyprland).unwrap();
    let log = home.state.clone();

    home.setup
        .fix("accessibility", &mut |change: PlannedChange| {
            if change.path.as_ref() == Some(&chromium) {
                assert!(change.preview.contains("# gram"));
                assert!(
                    !fs::read_to_string(&chromium)
                        .unwrap_or_default()
                        .contains("# gram")
                );
            }
            true
        })
        .await
        .unwrap();
    home.setup
        .fix("keys", &mut |change: PlannedChange| {
            if change.preview.contains("Reload Hyprland") {
                log.log
                    .lock()
                    .unwrap()
                    .push(format!("shown: {}", change.preview));
            }
            if change.path.as_ref() == Some(&hyprland) {
                assert_eq!(
                    fs::read_to_string(&hyprland).unwrap(),
                    original_hyprland,
                    "the require line is shown before it is written"
                );
                assert!(change.preview.contains("# gram"));
            }
            true
        })
        .await
        .unwrap();
    home.setup
        .fix("input-method", &mut |change: PlannedChange| {
            if change.preview.contains("Restart fcitx5") {
                log.log.lock().unwrap().push("shown: restart".into());
            }
            true
        })
        .await
        .unwrap();

    let flags = fs::read_to_string(&chromium).unwrap();
    assert_eq!(flags, "# gram\n--force-renderer-accessibility\n");
    assert!(
        fs::read_to_string(home.config.join("electron-flags.conf"))
            .unwrap()
            .contains("--force-renderer-accessibility")
    );
    let electron43 = fs::read_to_string(home.config.join("electron43-flags.conf")).unwrap();
    assert!(electron43.contains("--ozone-platform=wayland"));
    assert!(electron43.contains("# gram\n--force-renderer-accessibility\n"));
    assert_eq!(
        fs::read_to_string(home.config.join("electron43-flags.conf.gram-backup")).unwrap(),
        "--ozone-platform=wayland\n"
    );
    let env = fs::read_to_string(home.config.join("environment.d/gram.conf")).unwrap();
    assert_eq!(
        env,
        "GNOME_ACCESSIBILITY=1\nQT_LINUX_ACCESSIBILITY_ALWAYS_ON=1\nACCESSIBILITY_ENABLED=1\n"
    );
    assert!(!env.contains("NO_AT_BRIDGE"));
    assert!(!env.contains("GTK_A11Y"));
    let slack = fs::read_to_string(home.data.join("applications/slack.desktop")).unwrap();
    assert!(slack.lines().next().unwrap().contains("# gram"));
    assert!(slack.contains("ACCESSIBILITY_ENABLED=1"));
    assert!(slack.contains("--force-renderer-accessibility"));
    assert!(slack.contains("%U"));
    let firefox =
        fs::read_to_string(home._root.0.join("home/.mozilla/firefox/profile/user.js")).unwrap();
    assert!(firefox.contains("accessibility.force_disabled\", 0"));
    assert!(firefox.contains("# gram"));
    assert!(
        fs::read_to_string(
            home._root
                .0
                .join("home/.mozilla/firefox/profile/user.js.gram-backup"),
        )
        .unwrap()
        .contains(", 1)")
    );

    let gram_lua = fs::read_to_string(home.config.join("hypr/gram.lua")).unwrap();
    let expected_bin = home.data.join("gram/versions/current/gram");
    assert!(
        gram_lua.contains(&format!("{} trigger fix", expected_bin.display())),
        "{gram_lua}"
    );
    assert!(gram_lua.contains("SUPER + PERIOD"));
    assert!(gram_lua.contains("SUPER + SHIFT + PERIOD"));
    assert!(gram_lua.contains("SUPER + ALT + PERIOD"));
    assert!(gram_lua.contains("description = \"gram fix\""));
    assert!(gram_lua.contains("description = \"gram review\""));
    assert!(gram_lua.contains("description = \"gram rewrite\""));
    assert!(gram_lua.contains("namespace = \"gram-status\""));
    assert!(gram_lua.contains("no_anim = true"));
    assert!(!gram_lua.contains("CTRL"));
    let hyprland_text = fs::read_to_string(&hyprland).unwrap();
    assert_eq!(hyprland_text.matches("# gram").count(), 1);
    assert!(hyprland_text.contains("require(\"hypr.gram\") -- # gram"));
    assert_eq!(
        fs::read_to_string(home.config.join("hypr/hyprland.lua.gram-backup")).unwrap(),
        original_hyprland
    );

    let conf = fs::read_to_string(home.data.join("fcitx5/addon/gram.conf")).unwrap();
    let library = home.data.join("gram/versions/current/lib/libgramaddon");
    assert!(library.is_absolute());
    assert_eq!(
        conf,
        include_str!("../../../data/gram-addon.conf.in")
            .replace("@LIBRARY@", &library.display().to_string())
    );
    assert!(conf.contains(&format!("Library={}", library.display())));
    assert!(
        !conf
            .lines()
            .any(|line| line.starts_with("Library=") && line.ends_with(".so"))
    );
    assert!(
        !home
            .config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf")
            .exists()
    );

    let events = home.state.log.lock().unwrap().clone();
    let shown = events
        .iter()
        .position(|event| event == "shown: restart")
        .unwrap();
    let restarted = events
        .iter()
        .position(|event| event == "restart-fcitx5")
        .unwrap();
    assert!(shown < restarted);
    assert!(
        events
            .iter()
            .any(|event| event.starts_with("shown: Reload Hyprland"))
    );
    assert!(events.iter().any(|event| event == "reload-hyprland"));
    assert!(events.iter().any(|event| event == "enable-accessibility"));
    assert!(events.iter().any(|event| event == "apply-session"));

    assert!(matches!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
    assert!(matches!(
        home.setup.check("input-method").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
    assert!(matches!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));

    home.setup.fix("keys", &mut |_| true).await.unwrap();
    assert_eq!(
        fs::read_to_string(&hyprland)
            .unwrap()
            .matches("# gram")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(home.config.join("hypr/hyprland.lua.gram-backup")).unwrap(),
        original_hyprland
    );
}

#[tokio::test]
async fn gram_setup_and_gram_doctor_share_the_steps_and_a_clash_is_reported() {
    let home = home(true, true);
    home.state.binds.lock().unwrap().push(LiveBind {
        description: "omarchy.emojis".into(),
        label: "Super+.".into(),
    });
    let adapter = SetupAdapter::with_consent(home.setup, Accept);
    let before = run_setup(&adapter, SetupMode::Check).await.unwrap();
    assert!(!before.ok());
    assert!(
        before
            .render()
            .contains("Accessibility: Turn on the accessibility bus")
    );
    assert!(before.render().contains("omarchy.emojis"));
    assert!(!before.render().contains("✓ Super+."));

    let after = run_setup(&adapter, SetupMode::Fix).await.unwrap();
    assert!(after.ok(), "{}", after.render());
    assert!(
        after
            .render()
            .contains("Accessibility: ✓ Restart the affected apps once. If an app still has no accessibility tree, log in again.")
    );
    assert!(after.render().contains("Input method: ✓"));
    assert!(
        after
            .render()
            .contains("Keys: ✓ Super+. is already bound to omarchy.emojis")
    );
    assert!(!after.render().contains("SUPER + CTRL"));
}

#[tokio::test]
async fn a_missing_add_on_library_keeps_the_absolute_path_and_skips_the_fallback() {
    let home = home(true, false);
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let conf = fs::read_to_string(home.data.join("fcitx5/addon/gram.conf")).unwrap();
    let library = home.data.join("gram/versions/current/lib/libgramaddon");
    assert!(conf.contains(&format!("Library={}", library.display())));
    assert!(!library.display().to_string().ends_with(".so"));
    assert!(
        !home
            .config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf")
            .exists()
    );
    let events = home.state.log.lock().unwrap().clone();
    assert!(events.iter().any(|event| event == "restart-fcitx5"));
    assert!(!events.iter().any(|event| event == "daemon-reload"));
    let status = home.setup.check("input-method").await.unwrap();
    let SetupStatus::NeedsFix { guidance } = status else {
        panic!("expected the missing library to keep the step failing");
    };
    assert!(guidance.contains(&library.with_extension("so").display().to_string()));
}

#[tokio::test]
async fn reset_removes_gram_lines_and_gram_files() {
    let home = home(true, true);
    for id in ["accessibility", "input-method", "keys"] {
        home.setup.fix(id, &mut |_| true).await.unwrap();
    }
    for id in ["accessibility", "input-method", "keys"] {
        home.setup.reset(id, &mut |_| true).await.unwrap();
    }
    assert!(!home.config.join("chromium-flags.conf").exists());
    assert!(!home.config.join("environment.d/gram.conf").exists());
    assert!(!home.data.join("applications/slack.desktop").exists());
    assert!(!home.data.join("fcitx5/addon/gram.conf").exists());
    assert!(!home.config.join("hypr/gram.lua").exists());
    assert_eq!(
        fs::read_to_string(home.config.join("hypr/hyprland.lua")).unwrap(),
        "require(\"hypr.bindings\")\n"
    );
    assert!(!home.config.join("hypr/hyprland.lua.gram-backup").exists());
    let events = home.state.log.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .filter(|event| *event == "restart-fcitx5")
            .count()
            >= 2
    );
    assert!(
        events
            .iter()
            .filter(|event| *event == "reload-hyprland")
            .count()
            >= 2
    );
    assert!(events.iter().any(|event| event == "clear-session"));
}

#[tokio::test]
async fn another_setup_is_told_what_is_missing_and_its_files_stay_untouched() {
    let home = home(false, false);
    let before = fs::read_to_string(home.config.join("hypr/hyprland.lua")).unwrap();
    let adapter = SetupAdapter::with_consent(home.setup, Accept);
    let report = run_setup(&adapter, SetupMode::Fix).await.unwrap();
    assert!(!report.ok());
    assert!(report.render().contains("Omarchy was not detected"));
    assert!(report.render().contains("omarchy-fcitx5.service"));
    assert!(report.render().contains("Hyprland"));
    assert_eq!(
        fs::read_to_string(home.config.join("hypr/hyprland.lua")).unwrap(),
        before
    );
    assert!(!home.config.join("hypr/gram.lua").exists());
    assert!(!home.config.join("chromium-flags.conf").exists());
    assert!(home.state.log.lock().unwrap().is_empty());
}

const BUS_OFF: &str = "Turn on the accessibility bus";

async fn accessibility_text(home: &Home) -> String {
    match home.setup.check("accessibility").await.unwrap() {
        SetupStatus::Ready { warning } => warning.unwrap_or_default(),
        SetupStatus::NeedsFix { guidance } | SetupStatus::Manual { guidance } => guidance,
    }
}

fn bus_turned_on(home: &Home) -> bool {
    home.state
        .log
        .lock()
        .unwrap()
        .iter()
        .any(|event| event == "enable-accessibility")
}

/// Since at-spi2-core 2.61, IsEnabled is false whenever no program has event listeners on
/// the accessibility bus, for example after gram's own watch ends. The switch the user
/// turned on stays in toolkit-accessibility, so that is not a gap.
#[tokio::test]
async fn an_idle_accessibility_bus_with_the_saved_switch_on_is_not_a_gap() {
    let home = home(true, true);
    *home.state.saved_setting.lock().unwrap() = Some(true);

    assert!(!accessibility_text(&home).await.contains(BUS_OFF));

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!bus_turned_on(&home));
    assert!(matches!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
}

#[tokio::test]
async fn accessibility_off_in_the_bus_and_the_saved_switch_is_a_gap_that_fix_turns_on() {
    let home = home(true, true);
    *home.state.saved_setting.lock().unwrap() = Some(false);

    assert!(accessibility_text(&home).await.contains(BUS_OFF));

    let mut shown = Vec::new();
    home.setup
        .fix("accessibility", &mut |change: PlannedChange| {
            shown.push(change.preview.clone());
            true
        })
        .await
        .unwrap();
    assert!(
        shown
            .iter()
            .any(|text| text.contains("org.a11y.Status.IsEnabled"))
    );
    assert!(bus_turned_on(&home));
    assert!(!accessibility_text(&home).await.contains(BUS_OFF));
}

#[tokio::test]
async fn a_failed_bus_read_is_tried_again_before_the_check_decides() {
    let home = home(true, true);
    home.state.bus_reads.lock().unwrap().extend([
        Err("Cannot read the accessibility bus: timeout".into()),
        Ok(true),
    ]);

    let text = accessibility_text(&home).await;
    assert!(!text.contains(BUS_OFF), "{text}");
    assert!(!text.contains("Cannot read"), "{text}");
    assert_eq!(home.state.bus_read_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_briefly_false_bus_is_read_again_before_the_check_warns() {
    let home = home(true, true);
    home.state
        .bus_reads
        .lock()
        .unwrap()
        .extend([Ok(false), Ok(true)]);

    assert!(!accessibility_text(&home).await.contains(BUS_OFF));
}

#[tokio::test]
async fn a_bus_that_cannot_be_read_is_reported_as_unknown_not_off() {
    let home = home(true, true);
    home.state.bus_reads.lock().unwrap().extend(
        std::iter::repeat_with(|| Err("Cannot reach the accessibility bus: no reply".into()))
            .take(20),
    );

    let text = accessibility_text(&home).await;
    assert!(!text.contains(BUS_OFF), "{text}");
    assert!(
        text.contains("Cannot tell whether the accessibility bus is on"),
        "{text}"
    );
    assert!(text.contains("no reply"), "{text}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!bus_turned_on(&home));
}

#[tokio::test]
async fn a_bus_that_cannot_be_read_still_passes_once_everything_else_is_ready() {
    let home = home(true, true);
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    home.state.bus_reads.lock().unwrap().extend(
        std::iter::repeat_with(|| Err("Cannot reach the accessibility bus: no reply".into()))
            .take(20),
    );

    let SetupStatus::Ready {
        warning: Some(warning),
    } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("an unreadable bus is a warning, not a gap");
    };
    assert!(warning.contains("Cannot tell whether the accessibility bus is on"));
}

#[tokio::test]
async fn a_gtk_accessibility_opt_out_is_reported_and_left_alone() {
    let home = home(true, true);
    let other = home.config.join("environment.d/session.conf");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "GTK_A11Y=none\n").unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "GTK_A11Y=none\n");
    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected the opt-out to fail the accessibility check");
    };
    assert!(guidance.contains("GTK_A11Y=none"));
    assert!(guidance.contains("session.conf"));
    assert!(guidance.contains("Setup cannot change that file"));
}

#[tokio::test]
async fn a_declined_user_file_is_not_written() {
    let home = home(true, true);
    let chromium = home.config.join("chromium-flags.conf");
    home.setup
        .fix("accessibility", &mut |change: PlannedChange| {
            change.path.as_ref() != Some(&chromium)
        })
        .await
        .unwrap();
    assert!(!chromium.exists());
    assert!(
        fs::read_to_string(home.config.join("electron-flags.conf"))
            .unwrap()
            .contains("--force-renderer-accessibility")
    );
    assert!(home.config.join("environment.d/gram.conf").is_file());
}

#[tokio::test]
async fn a_declined_restart_leaves_fcitx5_running() {
    let home = home(true, true);
    home.setup
        .fix("input-method", &mut |change: PlannedChange| {
            change.kind != ChangeKind::Session
        })
        .await
        .unwrap();
    assert!(home.data.join("fcitx5/addon/gram.conf").is_file());
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "restart-fcitx5")
    );
}

#[tokio::test]
async fn a_silent_add_on_gets_the_directory_fallback_after_the_first_restart() {
    let home = home_with(HostOptions {
        omarchy: true,
        library: true,
        release_addon: false,
        release_after_reload: true,
    });
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let library = home.data.join("gram/versions/current/lib/libgramaddon");
    let drop_in = fs::read_to_string(
        home.config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf"),
    )
    .unwrap();
    assert!(drop_in.contains(&format!(
        "Environment=FCITX_ADDON_DIRS={}:/usr/lib/fcitx5",
        library.parent().unwrap().display()
    )));
    let events = home.state.log.lock().unwrap().clone();
    let first = events
        .iter()
        .position(|event| event == "restart-fcitx5")
        .unwrap();
    let reload = events
        .iter()
        .position(|event| event == "daemon-reload")
        .unwrap();
    let second = events
        .iter()
        .rposition(|event| event == "restart-fcitx5")
        .unwrap();
    assert!(first < reload && reload < second);
    assert!(matches!(
        home.setup.check("input-method").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));

    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(
        !home
            .config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf")
            .exists()
    );
    assert!(
        events_after(&home)
            .iter()
            .filter(|event| *event == "daemon-reload")
            .count()
            >= 2
    );
}

#[tokio::test]
async fn a_declined_drop_in_does_not_reload_systemd() {
    let home = home_with(HostOptions {
        omarchy: true,
        library: true,
        release_addon: false,
        release_after_reload: true,
    });
    let drop_in = home
        .config
        .join("systemd/user/omarchy-fcitx5.service.d/gram.conf");
    home.setup
        .fix("input-method", &mut |change: PlannedChange| {
            change.path.as_ref() != Some(&drop_in)
        })
        .await
        .unwrap();
    assert!(!drop_in.exists());
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "daemon-reload")
    );
}

#[tokio::test]
async fn a_declined_reset_leaves_every_file_and_does_not_reload() {
    let home = home(true, true);
    for id in ["accessibility", "input-method", "keys"] {
        home.setup.fix(id, &mut |_| true).await.unwrap();
    }
    let before = snapshot(&home._root.0);
    let events_before = home.state.log.lock().unwrap().len();
    for id in ["accessibility", "input-method", "keys"] {
        home.setup.reset(id, &mut |_| false).await.unwrap();
    }
    assert_eq!(snapshot(&home._root.0), before);
    assert_eq!(home.state.log.lock().unwrap().len(), events_before);
}

fn kept_paths(home: &Home) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let settings = home.config.join("gram/config.toml");
    let secrets = home.config.join("gram/secrets");
    let model = home.data.join("gram/rewrite/models/rev/model.gguf");
    let correction = home.data.join("gram/corrections/proofbird/rev/model.onnx");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::create_dir_all(correction.parent().unwrap()).unwrap();
    fs::write(&settings, "sounds = true\n").unwrap();
    fs::write(&secrets, "{\"openai\":\"stored\"}\n").unwrap();
    fs::write(&model, "model").unwrap();
    fs::write(&correction, "correction").unwrap();
    (settings, secrets, model, correction)
}

#[tokio::test]
async fn purge_removes_settings_the_secrets_file_and_models() {
    let home = home(true, true);
    let (settings, secrets, model, correction) = kept_paths(&home);
    purge_kept_data(&home.config, &home.data, None, &mut |_| true)
        .await
        .unwrap();
    assert!(!settings.exists());
    assert_eq!(secrets.exists(), cfg!(feature = "local-only"));
    assert!(!model.exists());
    assert!(!correction.exists());
    purge_kept_data(&home.config, &home.data, None, &mut |_| true)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_declined_purge_keeps_settings_the_secrets_file_and_models() {
    let home = home(true, true);
    let (settings, secrets, model, correction) = kept_paths(&home);
    purge_kept_data(&home.config, &home.data, None, &mut |_| false)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), "sounds = true\n");
    assert!(secrets.is_file());
    assert!(model.is_file());
    assert!(correction.is_file());
}

#[tokio::test]
async fn reset_removes_the_user_unit_and_keeps_settings_keys_and_models() {
    let home = home(true, true);
    let unit = home.config.join("systemd/user/gram.service");
    let wants = home
        .config
        .join("systemd/user/graphical-session.target.wants/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::create_dir_all(wants.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    std::os::unix::fs::symlink("../gram.service", &wants).unwrap();
    let settings = home.config.join("gram/config.toml");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, "sounds = true\n").unwrap();
    let secrets = home.config.join("gram/secrets");
    fs::write(&secrets, "{\"openai\":\"stored\"}\n").unwrap();
    let model = home.data.join("gram/rewrite/models/rev/model.gguf");
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::write(&model, "model").unwrap();
    let correction = home.data.join("gram/corrections/proofbird/rev/model.onnx");
    fs::create_dir_all(correction.parent().unwrap()).unwrap();
    fs::write(&correction, "correction").unwrap();
    let desktop = home.data.join("applications/gram.desktop");
    fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    fs::write(&desktop, "[Desktop Entry]\nName=gram\n").unwrap();
    let marker = home.data.join("gram/first-run");
    fs::write(&marker, "").unwrap();
    let bin = home._root.0.join("home/.local/bin/gram");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(home.data.join("gram/versions/current/gram"), &bin).unwrap();
    let other = home._root.0.join("home/.local/bin/other");
    fs::write(&other, "keep").unwrap();

    for id in ["accessibility", "input-method", "keys"] {
        home.setup.reset(id, &mut |_| true).await.unwrap();
    }
    assert!(!unit.exists());
    assert!(!desktop.exists());
    assert!(!marker.exists());
    assert!(fs::symlink_metadata(&bin).is_err());
    assert!(other.is_file());
    assert!(!home.data.join("gram/versions").exists());
    assert!(
        !fs::symlink_metadata(&wants).is_ok(),
        "launch-at-login link was not removed"
    );
    assert!(
        home.state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "daemon-reload")
    );
    assert_eq!(fs::read_to_string(&settings).unwrap(), "sounds = true\n");
    assert!(secrets.is_file());
    assert!(model.is_file());
    assert!(correction.is_file());

    for id in ["accessibility", "input-method", "keys"] {
        home.setup.reset(id, &mut |_| true).await.unwrap();
    }
}

#[tokio::test]
async fn reset_twice_leaves_the_restored_files_alone() {
    let home = home(true, true);
    let flags = home.config.join("chromium-flags.conf");
    let original = "--ozone-platform=wayland\n";
    fs::write(&flags, original).unwrap();
    for id in ["accessibility", "input-method", "keys"] {
        home.setup.fix(id, &mut |_| true).await.unwrap();
    }
    for _ in 0..2 {
        for id in ["accessibility", "input-method", "keys"] {
            home.setup.reset(id, &mut |_| true).await.unwrap();
        }
    }
    assert_eq!(fs::read_to_string(&flags).unwrap(), original);
    assert!(
        !flags
            .with_file_name("chromium-flags.conf.gram-backup")
            .exists()
    );
    assert!(!home.config.join("hypr/gram.lua").exists());
    assert_eq!(
        fs::read_to_string(home.config.join("hypr/hyprland.lua")).unwrap(),
        "require(\"hypr.bindings\")\n"
    );
    assert!(!home.config.join("hypr/hyprland.lua.gram-backup").exists());
    assert!(!home.config.join("environment.d/gram.conf").exists());
    assert!(!home.data.join("fcitx5/addon/gram.conf").exists());
}

#[tokio::test]
async fn reset_tells_the_user_the_activation_environment_lasts_until_login() {
    let home = home(true, true);
    fs::create_dir_all(home.config.join("environment.d")).unwrap();
    fs::write(
        home.config.join("environment.d/gram.conf"),
        "GNOME_ACCESSIBILITY=1\n",
    )
    .unwrap();
    let mut shown = Vec::new();
    let mut consent = TerminalConsent {
        yes: true,
        ask_own: true,
        input: Cursor::new(b""),
        output: &mut shown,
    };
    home.setup
        .reset("accessibility", &mut consent)
        .await
        .unwrap();
    let shown = String::from_utf8(shown).unwrap();
    assert!(
        shown.contains("next login"),
        "the reset prompt should say the activation environment stays: {shown}"
    );
}

#[tokio::test]
async fn reset_restores_the_firefox_pref_from_its_backup() {
    let home = home(true, true);
    let pref = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(pref.parent().unwrap()).unwrap();
    let original = "user_pref(\"accessibility.force_disabled\", 1);\nuser_pref(\"other\", true);\n";
    fs::write(&pref, original).unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(fs::read_to_string(&pref).unwrap().contains("# gram"));
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&pref).unwrap(), original);
    assert!(!pref.with_file_name("user.js.gram-backup").exists());
}

#[tokio::test]
async fn a_symlinked_flags_file_stays_a_symlink() {
    let home = home(true, true);
    let real = home._root.0.join("real-flags.conf");
    fs::write(&real, "--ozone-platform=wayland\n").unwrap();
    let link = home.config.join("chromium-flags.conf");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    let text = fs::read_to_string(&real).unwrap();
    assert!(text.contains("--ozone-platform=wayland"));
    assert!(text.contains("# gram\n--force-renderer-accessibility\n"));
}

#[tokio::test]
async fn unloaded_binds_fail_the_key_check_after_the_files_are_written() {
    let home = home(true, true);
    home.state.load_gram_binds.store(false, Ordering::Relaxed);
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    let SetupStatus::NeedsFix { guidance } = home.setup.check("keys").await.unwrap() else {
        panic!("expected a Lua load failure to fail the key check");
    };
    assert!(guidance.contains("not loaded in Hyprland"));
    assert!(guidance.contains("gram.lua did not load"));
    assert!(
        fs::read_to_string(home.config.join("hypr/gram.lua"))
            .unwrap()
            .contains("gram fix")
    );
}

#[tokio::test]
async fn a_session_environment_failure_is_reported_on_the_step() {
    let home = home(true, true);
    *home.state.fail_session.lock().unwrap() = Some("systemctl failed: not a user session".into());
    let adapter = SetupAdapter::with_consent(home.setup, Accept);
    let report = run_setup(&adapter, SetupMode::Fix).await.unwrap();
    assert!(
        report
            .render()
            .contains("Accessibility: systemctl failed: not a user session")
    );
    assert!(!report.ok());
    assert!(
        home.data.join("applications/slack.desktop").is_file(),
        "a session-environment failure must not skip the Slack override"
    );
}

#[tokio::test]
async fn a_new_environment_file_is_applied_only_with_consent() {
    let home = home(true, true);
    let env = home.config.join("environment.d/gram.conf");
    assert!(!env.exists());
    home.setup
        .fix("accessibility", &mut |change: PlannedChange| {
            change.kind != ChangeKind::Session
        })
        .await
        .unwrap();
    assert!(
        env.is_file(),
        "gram's own environment file is still written"
    );
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "apply-session"),
        "a declined session change must not apply the new file"
    );
}

#[tokio::test]
async fn an_already_correct_environment_file_is_applied_only_with_consent() {
    let home = home(true, true);
    let env = home.config.join("environment.d/gram.conf");
    fs::create_dir_all(env.parent().unwrap()).unwrap();
    fs::write(
        &env,
        "GNOME_ACCESSIBILITY=1\nQT_LINUX_ACCESSIBILITY_ALWAYS_ON=1\nACCESSIBILITY_ENABLED=1\n",
    )
    .unwrap();
    let mut asked = false;
    home.setup
        .fix("accessibility", &mut |change: PlannedChange| {
            if change.kind == ChangeKind::Session && change.preview.contains("this session") {
                asked = true;
                return false;
            }
            true
        })
        .await
        .unwrap();
    assert!(asked, "applying an existing environment file is shown");
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "apply-session")
    );
}

#[tokio::test]
async fn a_declined_fix_does_not_edit_user_files() {
    let home = home(true, true);
    let before = snapshot(&home._root.0);
    home.setup.fix("accessibility", &mut Decline).await.unwrap();
    assert_eq!(snapshot(&home._root.0), before);
}

#[tokio::test]
async fn a_late_add_on_answer_skips_the_directory_fallback() {
    let home = home_with(HostOptions {
        omarchy: true,
        library: true,
        release_addon: false,
        release_after_reload: false,
    });
    *home.state.version.lock().unwrap() = Some(expected_addon_version().to_owned());
    *home.state.late_answers.lock().unwrap() = 3;
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    assert!(
        !home
            .config
            .join("systemd/user/omarchy-fcitx5.service.d/gram.conf")
            .exists()
    );
}

#[test]
fn restarts_lists_only_open_apps_that_need_one() {
    let windows = [
        OpenWindow {
            class: "Slack".into(),
            pid: 1,
            mapped: true,
        },
        OpenWindow {
            class: "firefox".into(),
            pid: 2,
            mapped: true,
        },
        OpenWindow {
            class: "chromium".into(),
            pid: 3,
            mapped: true,
        },
        OpenWindow {
            class: "chromium".into(),
            pid: 4,
            mapped: true,
        },
        OpenWindow {
            class: "kitty".into(),
            pid: 5,
            mapped: true,
        },
        OpenWindow {
            class: "code".into(),
            pid: 6,
            mapped: false,
        },
    ];
    assert_eq!(
        apps_needing_restart(&windows, &[1, 3].into(), &[]),
        [
            AppRestart {
                name: "Slack".into(),
                readable: true,
            },
            AppRestart {
                name: "chromium".into(),
                readable: false,
            },
        ]
    );
    assert!(apps_needing_restart(&windows, &[1, 3, 4].into(), &[])[1].readable);
    // A discovered launcher adds its window class.
    let names: Vec<_> = apps_needing_restart(&windows, &[].into(), &["Kitty".into()])
        .into_iter()
        .map(|app| app.name)
        .collect();
    assert_eq!(names, ["Slack", "chromium", "kitty"]);
}

#[tokio::test]
async fn the_restarts_list_is_asked_about_discovered_launcher_classes() {
    let home = home(true, true);
    home.write_system_app(
        "signal-desktop.desktop",
        "[Desktop Entry]\nName=Signal\nType=Application\nExec=signal-desktop -- %u\nStartupWMClass=signal\n",
    );
    home.write_system_app(
        "acme.desktop",
        "[Desktop Entry]\nName=Acme Mail\nType=Application\nExec=/opt/acme/acmemail %U\nStartupWMClass=acme-window\nX-Electron=true\n",
    );
    home.setup.load_restarts().await.unwrap();
    let classes = home.state.restart_classes.lock().unwrap().clone();
    for expected in ["signal", "signal-desktop", "acme-window", "acmemail"] {
        assert!(classes.iter().any(|class| class == expected), "{classes:?}");
    }
}

#[test]
fn a_missing_accessibility_root_asks_for_a_restart_only_for_those_classes() {
    assert!(focus_needs_restart("Slack", false));
    assert!(focus_needs_restart("brave-browser", false));
    assert!(focus_needs_restart("chrome-discord.com__-Default", false));
    assert!(!focus_needs_restart("Slack", true));
    assert!(!focus_needs_restart("firefox", false));
    assert!(!focus_needs_restart("kitty", false));
    assert!(!focus_needs_restart("", false));
}

#[tokio::test]
async fn restarts_names_only_the_open_apps_gram_cannot_read_yet() {
    let home = home(true, true);
    *home.state.restart_list.lock().unwrap() = vec![
        AppRestart {
            name: "Slack".into(),
            readable: false,
        },
        AppRestart {
            name: "Chromium".into(),
            readable: true,
        },
    ];
    let status = home.setup.check("restarts").await.unwrap();
    let SetupStatus::NeedsFix { guidance } = status else {
        panic!("an unread app keeps the step open");
    };
    assert_eq!(guidance, "Restart Slack");
    assert_eq!(
        home.setup.restart_list().await.unwrap(),
        [AppRestart {
            name: "Slack".into(),
            readable: false
        },]
    );

    // The old Slack process leaves the window list while it restarts.
    let mut slack = home.state.restart_list.lock().unwrap().remove(0);
    assert!(home.setup.restart_list().await.unwrap().is_empty());
    slack.readable = true;
    home.state.restart_list.lock().unwrap().push(slack.clone());
    assert_eq!(home.setup.restart_list().await.unwrap(), [slack]);
    assert!(matches!(
        home.setup.check("restarts").await.unwrap(),
        SetupStatus::Ready { warning: None }
    ));
}

#[tokio::test]
async fn a_window_list_error_is_the_restart_step_and_the_list() {
    let home = home(true, true);
    *home.state.restart_error.lock().unwrap() = Some("hyprctl failed: down".into());
    let SetupStatus::NeedsFix { guidance } = home.setup.check("restarts").await.unwrap() else {
        panic!("a failed window list keeps the step open");
    };
    assert_eq!(guidance, "Cannot list open apps: hyprctl failed: down");
    assert_eq!(
        home.setup.restart_list().await.unwrap_err(),
        "hyprctl failed: down"
    );
}

#[tokio::test]
async fn one_refresh_lists_open_apps_once() {
    let home = home(true, true);
    home.setup.load_restarts().await.unwrap();
    home.setup.check("restarts").await.unwrap();
    home.setup.restart_list().await.unwrap();
    assert_eq!(home.state.restart_calls.load(Ordering::Relaxed), 1);
}

#[test]
fn try_it_waits_on_keys_and_accessibility() {
    let home = home(true, true);
    let step = home
        .setup
        .steps()
        .into_iter()
        .find(|step| step.id == "try-it")
        .unwrap();
    assert!(step.depends_on.iter().any(|id| id == "keys"));
    assert!(step.depends_on.iter().any(|id| id == "accessibility"));
}

#[tokio::test]
async fn gram_doctor_leaves_every_file_untouched() {
    let home = home(true, true);
    fs::write(home.config.join("notes.txt"), "keep\n").unwrap();
    let before = snapshot(&home._root.0);
    let adapter = SetupAdapter::with_consent(home.setup, Accept);
    let report = run_setup(&adapter, SetupMode::Check).await.unwrap();
    assert!(!report.ok());
    assert_eq!(snapshot(&home._root.0), before);
    assert!(home.state.log.lock().unwrap().is_empty());
}

#[test]
fn the_prompt_asks_before_a_user_file_and_yes_skips_the_question() {
    let user = PlannedChange {
        path: Some(PathBuf::from("/tmp/user.js")),
        preview: "user_pref".into(),
        kind: ChangeKind::User,
    };
    let mut declined = TerminalConsent {
        yes: false,
        ask_own: false,
        input: Cursor::new(b"\n"),
        output: Vec::new(),
    };
    assert!(!declined.approve(user.clone()));
    let shown = String::from_utf8(declined.output).unwrap();
    assert!(shown.contains("user_pref"));
    assert!(shown.contains("Apply this change? [y/N]"));

    let mut accepted = TerminalConsent {
        yes: false,
        ask_own: false,
        input: Cursor::new(b"y\n"),
        output: Vec::new(),
    };
    assert!(accepted.approve(user.clone()));

    let mut automatic = TerminalConsent {
        yes: true,
        ask_own: false,
        input: Cursor::new(b""),
        output: Vec::new(),
    };
    assert!(automatic.approve(user));

    let mut own = TerminalConsent {
        yes: false,
        ask_own: false,
        input: Cursor::new(b"n\n"),
        output: Vec::new(),
    };
    assert!(own.approve(PlannedChange {
        path: Some(PathBuf::from("/tmp/gram.conf")),
        preview: "GNOME_ACCESSIBILITY=1".into(),
        kind: ChangeKind::Own,
    }));

    let mut reset_own = TerminalConsent {
        yes: false,
        ask_own: true,
        input: Cursor::new(b"n\n"),
        output: Vec::new(),
    };
    assert!(!reset_own.approve(PlannedChange {
        path: Some(PathBuf::from("/tmp/gram.conf")),
        preview: "Remove gram's installed files.".into(),
        kind: ChangeKind::Own,
    }));
    let mut reset_yes = TerminalConsent {
        yes: true,
        ask_own: true,
        input: Cursor::new(b""),
        output: Vec::new(),
    };
    assert!(reset_yes.approve(PlannedChange {
        path: Some(PathBuf::from("/tmp/gram.conf")),
        preview: "Remove gram's installed files.".into(),
        kind: ChangeKind::Own,
    }));
}

#[tokio::test]
async fn a_failed_session_clear_still_restores_later_files() {
    let home = home(true, true);
    let pref = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(pref.parent().unwrap()).unwrap();
    let original = "user_pref(\"accessibility.force_disabled\", 1);\nuser_pref(\"other\", true);\n";
    fs::write(&pref, original).unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    home.state
        .fail
        .lock()
        .unwrap()
        .extend(["clear-session".into(), "reload-hyprland".into()]);
    let mut errors = Vec::new();
    for id in ["accessibility", "keys"] {
        if let Err(error) = home.setup.reset(id, &mut |_| true).await {
            errors.push(error);
        }
    }
    let errors = errors.join("\n");
    assert!(
        errors.contains("clear-session failed"),
        "missing clear failure: {errors}"
    );
    assert!(
        errors.contains("reload-hyprland failed"),
        "missing reload failure: {errors}"
    );
    assert_eq!(fs::read_to_string(&pref).unwrap(), original);
    assert!(!home.config.join("hypr/gram.lua").exists());
    assert!(
        !fs::read_to_string(home.config.join("hypr/hyprland.lua"))
            .unwrap()
            .contains("hypr.gram")
    );
}

#[tokio::test]
async fn collected_reset_errors_name_their_step() {
    let home = home(true, true);
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let unit = home.config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    *home.state.fail.lock().unwrap() = vec!["restart-fcitx5".into(), "daemon-reload".into()];
    let error = home
        .setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap_err();
    let lines: Vec<_> = error.lines().collect();
    assert!(
        lines.iter().any(
            |line| line.starts_with("input-method: ") && line.contains("restart-fcitx5 failed")
        ),
        "{error}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("login-unit: ") && line.contains("daemon-reload failed")),
        "{error}"
    );
}

#[tokio::test]
async fn a_failed_restart_still_removes_the_service_files() {
    let home = home(true, true);
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let unit = home.config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    *home.state.fail.lock().unwrap() = vec!["restart-fcitx5".into()];
    let error = home
        .setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap_err();
    assert!(error.contains("restart-fcitx5 failed"), "{error}");
    assert!(
        !unit.exists(),
        "the unit is removed after a restart failure"
    );
    assert!(!home.data.join("fcitx5/addon/gram.conf").exists());
}

#[tokio::test]
async fn a_failed_daemon_reload_still_removes_the_install() {
    let home = home(true, true);
    let unit = home.config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    let desktop = home.data.join("applications/gram.desktop");
    fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    fs::write(&desktop, "[Desktop Entry]\nName=gram\n").unwrap();
    *home.state.fail.lock().unwrap() = vec!["daemon-reload".into()];
    let error = home
        .setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap_err();
    assert!(error.contains("daemon-reload failed"), "{error}");
    assert!(!unit.exists());
    assert!(!desktop.exists());
    assert!(!home.data.join("gram/versions").exists());
}

#[tokio::test]
async fn declining_the_hyprland_edit_leaves_gram_lua() {
    let home = home(true, true);
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    let hyprland = home.config.join("hypr/hyprland.lua");
    let lua = home.config.join("hypr/gram.lua");
    let before = home.state.log.lock().unwrap().len();
    home.setup
        .reset("keys", &mut |change: PlannedChange| {
            change.path.as_ref() != Some(&hyprland)
        })
        .await
        .unwrap();
    assert!(
        lua.is_file(),
        "gram.lua stays while hyprland.lua still requires it"
    );
    assert!(fs::read_to_string(&hyprland).unwrap().contains("hypr.gram"));
    assert_eq!(home.state.log.lock().unwrap().len(), before);
}

#[tokio::test]
async fn declining_the_add_on_descriptor_leaves_the_install_tree() {
    let home = home(true, true);
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let conf = home.data.join("fcitx5/addon/gram.conf");
    let versions = home.data.join("gram/versions");
    assert!(conf.is_file());
    assert!(versions.is_dir());
    home.setup
        .reset("input-method", &mut |change: PlannedChange| {
            change.path.as_ref() != Some(&conf)
        })
        .await
        .unwrap();
    assert!(conf.is_file());
    assert!(
        versions.is_dir(),
        "versions stays while the descriptor still points into it"
    );
    assert!(fs::read_to_string(&conf).unwrap().contains("Library="));
}

struct NoticeConsent {
    decline: PathBuf,
    notices: Vec<String>,
}

impl Consent for NoticeConsent {
    fn approve(&mut self, change: PlannedChange) -> bool {
        change.path.as_ref() != Some(&self.decline)
    }

    fn notify(&mut self, message: &str) {
        self.notices.push(message.to_owned());
    }
}

#[tokio::test]
async fn keeping_versions_says_which_file_still_points_into_them() {
    let home = home(true, true);
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let conf = home.data.join("fcitx5/addon/gram.conf");
    let versions = home.data.join("gram/versions");
    let mut consent = NoticeConsent {
        decline: conf.clone(),
        notices: Vec::new(),
    };
    home.setup
        .reset("input-method", &mut consent)
        .await
        .unwrap();
    assert!(conf.is_file());
    assert!(versions.is_dir());
    assert_eq!(
        consent.notices,
        ["gram's installed files stay because the add-on descriptor still points into them."]
    );
}

#[tokio::test]
async fn reset_restores_a_flag_file_that_had_no_trailing_newline() {
    let home = home(true, true);
    let flags = home.config.join("chromium-flags.conf");
    let original = "--ozone-platform=wayland";
    fs::write(&flags, original).unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read(&flags).unwrap(), original.as_bytes());
}

#[tokio::test]
async fn reset_restores_crlf_flag_and_hyprland_bytes() {
    let fixture = home(true, true);
    let flags = fixture.config.join("chromium-flags.conf");
    let flags_original = "--ozone-platform=wayland\r\n";
    fs::write(&flags, flags_original).unwrap();
    let hyprland = fixture.config.join("hypr/hyprland.lua");
    let hyprland_original = "require(\"hypr.bindings\")\r\n";
    fs::write(&hyprland, hyprland_original).unwrap();
    fixture
        .setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    fixture.setup.fix("keys", &mut |_| true).await.unwrap();
    fixture
        .setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    fixture.setup.reset("keys", &mut |_| true).await.unwrap();
    assert_eq!(fs::read(&flags).unwrap(), flags_original.as_bytes());
    assert_eq!(fs::read(&hyprland).unwrap(), hyprland_original.as_bytes());
    let bare = home(true, true);
    let bare_lua = bare.config.join("hypr/hyprland.lua");
    let bare_original = "require(\"hypr.bindings\")";
    fs::write(&bare_lua, bare_original).unwrap();
    bare.setup.fix("keys", &mut |_| true).await.unwrap();
    bare.setup.reset("keys", &mut |_| true).await.unwrap();
    assert_eq!(fs::read(&bare_lua).unwrap(), bare_original.as_bytes());
}

#[tokio::test]
async fn reset_restores_an_originally_empty_hyprland_file() {
    let home = home(true, true);
    let hyprland = home.config.join("hypr/hyprland.lua");
    fs::write(&hyprland, "").unwrap();
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    let backup = home.config.join("hypr/hyprland.lua.gram-backup");
    assert_eq!(fs::read(&backup).unwrap(), b"");
    assert!(fs::read_to_string(&hyprland).unwrap().contains("hypr.gram"));
    let mut previews = Vec::new();
    home.setup
        .reset("keys", &mut |change: PlannedChange| {
            if change.path.as_ref() == Some(&hyprland) {
                previews.push(change.preview.clone());
            }
            true
        })
        .await
        .unwrap();
    assert!(
        hyprland.is_file(),
        "an empty hyprland.lua is restored, not deleted"
    );
    assert_eq!(fs::read(&hyprland).unwrap(), b"");
    assert!(!backup.exists());
    assert_eq!(
        previews,
        ["Restore hyprland.lua to the empty file gram found."]
    );
}

#[tokio::test]
async fn reset_removes_a_require_only_hyprland_file_that_has_no_backup() {
    let home = home(true, true);
    let hyprland = home.config.join("hypr/hyprland.lua");
    fs::write(&hyprland, "require(\"hypr.gram\") -- # gram\n").unwrap();
    let mut previews = Vec::new();
    home.setup
        .reset("keys", &mut |change: PlannedChange| {
            if change.path.as_ref() == Some(&hyprland) {
                previews.push(change.preview.clone());
            }
            true
        })
        .await
        .unwrap();
    assert!(
        !hyprland.exists(),
        "a file that holds only gram's require line, with no backup, is removed"
    );
    assert_eq!(
        previews,
        ["Remove hyprland.lua. It only contains gram's require line."]
    );
}

#[tokio::test]
async fn reset_keeps_a_later_edit_and_its_line_endings() {
    let home = home(true, true);
    let flags = home.config.join("electron-flags.conf");
    fs::write(&flags, "alpha\r\n").unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let mut current = fs::read(&flags).unwrap();
    current.extend_from_slice(b"beta\r\n");
    fs::write(&flags, &current).unwrap();
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read(&flags).unwrap(), b"alpha\r\nbeta\r\n");

    let pref = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(pref.parent().unwrap()).unwrap();
    fs::write(
        &pref,
        "user_pref(\"accessibility.force_disabled\", 1);\r\nuser_pref(\"other\", true);\r\n",
    )
    .unwrap();
    fs::write(
        &pref,
        "user_pref(\"other\", true);\r\nuser_pref(\"accessibility.force_disabled\", 0); // # gram\r\nuser_pref(\"extra\", 1);\r\n",
    )
    .unwrap();
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(
        fs::read(&pref).unwrap(),
        b"user_pref(\"other\", true);\r\nuser_pref(\"extra\", 1);\r\n"
    );
}

#[tokio::test]
async fn the_command_link_is_removed_only_when_it_resolves_inside_this_install() {
    let home = home(true, true);
    let bin_dir = home._root.0.join("home/.local/bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let link = bin_dir.join("gram");
    fs::create_dir_all(home.data.join("gram/versions/current")).unwrap();
    fs::write(home.data.join("gram/versions/current/gram"), "binary").unwrap();
    std::os::unix::fs::symlink("../../../data/gram/versions/current/gram", &link).unwrap();
    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(
        fs::symlink_metadata(&link).is_err(),
        "a relative link into this install is removed"
    );

    let foreign = home._root.0.join("other/gram/versions/x/gram");
    fs::create_dir_all(foreign.parent().unwrap()).unwrap();
    fs::write(&foreign, "keep").unwrap();
    std::os::unix::fs::symlink("../../../other/gram/versions/x/gram", &link).unwrap();
    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(
        link.symlink_metadata().unwrap().file_type().is_symlink(),
        "a link into another versions tree stays"
    );
    assert_eq!(fs::read_to_string(&foreign).unwrap(), "keep");
}

#[tokio::test]
async fn reset_off_omarchy_still_removes_installer_files() {
    let home = home(false, false);
    let hyprland = fs::read(home.config.join("hypr/hyprland.lua")).unwrap();
    let unit = home.config.join("systemd/user/gram.service");
    let wants = home
        .config
        .join("systemd/user/graphical-session.target.wants/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::create_dir_all(wants.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    std::os::unix::fs::symlink("../gram.service", &wants).unwrap();
    let desktop = home.data.join("applications/gram.desktop");
    fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    fs::write(&desktop, "[Desktop Entry]\nName=gram\n").unwrap();
    let marker = home.data.join("gram/first-run");
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(&marker, "").unwrap();
    let versions = home.data.join("gram/versions/current");
    fs::create_dir_all(&versions).unwrap();
    fs::write(versions.join("gram"), "binary").unwrap();
    let link = home._root.0.join("home/.local/bin/gram");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(home.data.join("gram/versions/current/gram"), &link).unwrap();

    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(!unit.exists());
    assert!(
        !wants.parent().unwrap().exists(),
        "an empty wants directory gram created is removed"
    );
    assert!(!desktop.exists());
    assert!(!marker.exists());
    assert!(!home.data.join("gram/versions").exists());
    assert!(fs::symlink_metadata(&link).is_err());
    assert_eq!(
        fs::read(home.config.join("hypr/hyprland.lua")).unwrap(),
        hyprland
    );
}

#[tokio::test]
async fn reset_does_not_stop_gram_when_no_unit_is_installed() {
    let home = home(true, true);
    assert!(home.data.join("gram/versions").is_dir());
    assert!(!home.config.join("systemd/user/gram.service").exists());
    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.contains("stop")),
        "a versions directory alone is not a running unit"
    );
}

#[tokio::test]
async fn reset_asks_to_stop_gram_before_removing_the_install() {
    let home = home(true, true);
    let unit = home.config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    let mut prompts = Vec::new();
    home.setup
        .reset("input-method", &mut |change: PlannedChange| {
            prompts.push(change.preview.clone());
            true
        })
        .await
        .unwrap();
    let stop = prompts.iter().position(|preview| {
        preview.contains("gram.service") && preview.to_lowercase().contains("stop")
    });
    let tree = prompts
        .iter()
        .position(|preview| preview.contains("installed files"));
    assert!(
        stop.is_some() && tree.is_some() && stop.unwrap() < tree.unwrap(),
        "{prompts:?}"
    );
    assert!(
        home.state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.contains("stop")),
        "stopping gram is a session action the host records"
    );
}

#[tokio::test]
async fn declining_to_stop_gram_says_it_keeps_running_until_logout() {
    let home = home(true, true);
    let unit = home.config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    let versions = home.data.join("gram/versions");
    assert!(versions.is_dir());
    let answers = "n\n".repeat(40);
    let mut shown = Vec::new();
    let mut consent = TerminalConsent {
        yes: false,
        ask_own: true,
        input: Cursor::new(answers.as_bytes()),
        output: &mut shown,
    };
    home.setup
        .reset("input-method", &mut consent)
        .await
        .unwrap();
    let shown = String::from_utf8(shown).unwrap();
    assert!(
        shown.contains("gram keeps running until logout."),
        "{shown}"
    );
    assert!(versions.is_dir());
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.contains("stop"))
    );
}

#[tokio::test]
async fn declining_the_environment_file_does_not_offer_to_unset_session_variables() {
    let home = home(true, true);
    let env = home.config.join("environment.d/gram.conf");
    fs::create_dir_all(env.parent().unwrap()).unwrap();
    fs::write(&env, "GNOME_ACCESSIBILITY=1\n").unwrap();
    let mut prompts = Vec::new();
    home.setup
        .reset("accessibility", &mut |change: PlannedChange| {
            prompts.push(change.preview.clone());
            false
        })
        .await
        .unwrap();
    assert!(
        prompts
            .iter()
            .any(|preview| preview.contains("environment file"))
    );
    assert!(
        !prompts.iter().any(|preview| preview.contains("Unset")),
        "{prompts:?}"
    );
    assert!(env.is_file());
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "clear-session")
    );
}

#[tokio::test]
async fn a_declined_session_unset_is_offered_again() {
    let home = home(true, true);
    let env = home.config.join("environment.d/gram.conf");
    fs::create_dir_all(env.parent().unwrap()).unwrap();
    fs::write(
        &env,
        "GNOME_ACCESSIBILITY=1\nQT_LINUX_ACCESSIBILITY_ALWAYS_ON=1\nACCESSIBILITY_ENABLED=1\n",
    )
    .unwrap();
    home.setup
        .reset("accessibility", &mut |change: PlannedChange| {
            !change.preview.contains("Unset")
        })
        .await
        .unwrap();
    assert!(!env.exists());
    assert!(
        !home
            .state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "clear-session")
    );
    let mut prompts = Vec::new();
    home.setup
        .reset("accessibility", &mut |change: PlannedChange| {
            prompts.push(change.preview.clone());
            true
        })
        .await
        .unwrap();
    assert!(
        prompts.iter().any(|preview| preview.contains("Unset")),
        "{prompts:?}"
    );
    assert!(
        home.state
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|event| event == "clear-session")
    );
}

#[tokio::test]
async fn a_grammar_comment_is_not_grams_tag() {
    let home = home(true, true);
    let pref = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(pref.parent().unwrap()).unwrap();
    fs::write(
        &pref,
        "user_pref(\"spell\", 1); // # grammar\nuser_pref(\"accessibility.force_disabled\", 0); // # gram\n",
    )
    .unwrap();
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    let text = fs::read_to_string(&pref).unwrap();
    assert!(text.contains("# grammar"), "{text}");
    assert!(
        !text.lines().any(|line| line.trim_end().ends_with("# gram")),
        "{text}"
    );
}

#[tokio::test]
async fn reset_removes_an_empty_drop_in_directory_and_keeps_a_shared_one() {
    let home = home_with(HostOptions {
        omarchy: true,
        library: true,
        release_addon: false,
        release_after_reload: true,
    });
    home.setup.fix("input-method", &mut |_| true).await.unwrap();
    let dir = home.config.join("systemd/user/omarchy-fcitx5.service.d");
    assert!(dir.join("gram.conf").is_file());
    home.setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(!dir.exists(), "an empty drop-in directory is removed");

    let shared = home_with(HostOptions {
        omarchy: true,
        library: true,
        release_addon: false,
        release_after_reload: true,
    });
    shared
        .setup
        .fix("input-method", &mut |_| true)
        .await
        .unwrap();
    let shared_dir = shared.config.join("systemd/user/omarchy-fcitx5.service.d");
    fs::write(shared_dir.join("other.conf"), "[Service]\n").unwrap();
    shared
        .setup
        .reset("input-method", &mut |_| true)
        .await
        .unwrap();
    assert!(!shared_dir.join("gram.conf").exists());
    assert_eq!(
        fs::read_to_string(shared_dir.join("other.conf")).unwrap(),
        "[Service]\n"
    );
}

#[tokio::test]
async fn reset_keys_discards_a_stray_backup_when_hyprland_already_matches_it() {
    let home = home(true, true);
    let hyprland = home.config.join("hypr/hyprland.lua");
    let backup = home.config.join("hypr/hyprland.lua.gram-backup");
    fs::create_dir_all(hyprland.parent().unwrap()).unwrap();
    fs::write(&hyprland, "").unwrap();
    fs::write(&backup, "").unwrap();
    home.setup.reset("keys", &mut |_| true).await.unwrap();
    assert_eq!(fs::read(&hyprland).unwrap(), b"");
    assert!(!backup.exists(), "stray .gram-backup should be discarded");
}

#[tokio::test]
async fn reset_keys_keeps_gram_lua_when_hyprland_lua_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;

    let home = home(true, true);
    home.setup.fix("keys", &mut |_| true).await.unwrap();
    let hyprland = home.config.join("hypr/hyprland.lua");
    let gram_lua = home.config.join("hypr/gram.lua");
    assert!(gram_lua.is_file());
    fs::set_permissions(&hyprland, fs::Permissions::from_mode(0o000)).unwrap();

    let error = home.setup.reset("keys", &mut |_| true).await.unwrap_err();
    fs::set_permissions(&hyprland, fs::Permissions::from_mode(0o644)).unwrap();

    assert!(!error.is_empty());
    assert!(
        gram_lua.is_file(),
        "gram.lua must stay when hyprland.lua could not be read"
    );
}

#[tokio::test]
async fn reset_restores_original_firefox_pref_even_after_later_user_edits() {
    let home = home(true, true);
    let pref = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(pref.parent().unwrap()).unwrap();
    let original = "user_pref(\"accessibility.force_disabled\", 1);\nuser_pref(\"other\", true);\n";
    fs::write(&pref, original).unwrap();

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();

    let mut edited = fs::read_to_string(&pref).unwrap();
    edited.push_str("user_pref(\"later.setting\", 42);\n");
    fs::write(&pref, edited).unwrap();

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();

    let restored = fs::read_to_string(&pref).unwrap();
    assert_eq!(
        restored,
        "user_pref(\"accessibility.force_disabled\", 1);\nuser_pref(\"other\", true);\nuser_pref(\"later.setting\", 42);\n"
    );
    assert!(!pref.with_file_name("user.js.gram-backup").exists());
}

#[tokio::test]
async fn setup_checks_and_repairs_correction_assets_when_handler_is_attached() {
    struct FakeAssets {
        ok: AtomicBool,
        repaired: Mutex<u32>,
    }

    impl CorrectionAssetHandler for FakeAssets {
        fn verify(&self) -> Result<(), String> {
            if self.ok.load(Ordering::Relaxed) {
                Ok(())
            } else {
                Err("Missing config.json".into())
            }
        }

        fn repair(&self) -> Result<(), String> {
            *self.repaired.lock().unwrap() += 1;
            self.ok.store(true, Ordering::Relaxed);
            Ok(())
        }
    }

    let home = home(true, true);
    let assets = Arc::new(FakeAssets {
        ok: AtomicBool::new(false),
        repaired: Mutex::new(0),
    });
    let setup = home.setup.with_assets(assets.clone());

    let try_it = setup
        .steps()
        .into_iter()
        .find(|step| step.id == "try-it")
        .unwrap();
    assert!(
        try_it
            .depends_on
            .iter()
            .any(|dep| dep == "correction-assets")
    );
    let adapter = SetupAdapter::with_consent(
        setup,
        TerminalConsent {
            yes: true,
            ask_own: false,
            input: Cursor::new(Vec::<u8>::new()),
            output: Vec::<u8>::new(),
        },
    );
    let check_report = run_setup(&adapter, SetupMode::Check).await.unwrap();
    let asset_step = check_report
        .steps
        .iter()
        .find(|step| step.id == "correction-assets")
        .unwrap();
    assert!(matches!(asset_step.state, StepState::NeedsFix { .. }));
    let try_step = check_report
        .steps
        .iter()
        .find(|step| step.id == "try-it")
        .unwrap();
    assert!(matches!(try_step.state, StepState::Blocked { .. }));

    let fix_report = run_setup(&adapter, SetupMode::Fix).await.unwrap();
    assert_eq!(*assets.repaired.lock().unwrap(), 1);
    let asset_step = fix_report
        .steps
        .iter()
        .find(|step| step.id == "correction-assets")
        .unwrap();
    assert!(matches!(asset_step.state, StepState::Ready { .. }));
}

#[tokio::test]
async fn hyprland_conf_is_detected_never_edited_and_shows_exact_paste_lines() {
    let home = home(true, true);
    fs::remove_file(home.config.join("hypr/hyprland.lua")).unwrap();
    let conf = home.config.join("hypr/hyprland.conf");
    let original = "bind = SUPER, Q, killactive,\n";
    fs::write(&conf, original).unwrap();

    let setup = Arc::new(home.setup);
    let adapter = SetupAdapter::sharing(setup.clone(), Accept);
    let expected_bin = home.data.join("gram/versions/current/gram");
    let expected = [
        format!(
            "bindd = SUPER, period, gram fix, exec, {} trigger fix",
            expected_bin.display()
        ),
        format!(
            "bindd = SUPER SHIFT, period, gram review, exec, {} trigger review",
            expected_bin.display()
        ),
        format!(
            "bindd = SUPER ALT, period, gram rewrite, exec, {} trigger rewrite",
            expected_bin.display()
        ),
        "layerrule = no_anim on, match:namespace gram-status".into(),
    ]
    .join("\n");
    for mode in [SetupMode::Check, SetupMode::Fix] {
        let report = run_setup(&adapter, mode).await.unwrap();
        let keys = report.steps.iter().find(|step| step.id == "keys").unwrap();
        assert!(matches!(keys.state, StepState::Manual { .. }));
        assert!(!keys.applied_fix);
        let rendered = report.render();
        assert!(
            rendered.contains("not configured automatically"),
            "{rendered}"
        );
        assert!(rendered.contains(&format!("\n{expected}\n")), "{rendered}");
    }

    setup.fix("keys", &mut |_| true).await.unwrap();
    assert_eq!(fs::read_to_string(&conf).unwrap(), original);
    assert!(!home.config.join("hypr/gram.lua").exists());

    // Once the user adds the binds and reloads Hyprland, live binds satisfy the check.
    *home.state.binds.lock().unwrap() = vec![
        LiveBind {
            label: "Super+.".into(),
            description: "gram fix".into(),
        },
        LiveBind {
            label: "Super+Shift+.".into(),
            description: "gram review".into(),
        },
        LiveBind {
            label: "Super+Alt+.".into(),
            description: "gram rewrite".into(),
        },
    ];
    let status = setup.check("keys").await.unwrap();
    assert!(matches!(status, SetupStatus::Ready { warning: None }));
}

#[tokio::test]
async fn reset_leaves_slack_with_a_later_user_edit() {
    let home = home(true, true);
    let slack = home.data.join("applications/slack.desktop");
    fs::create_dir_all(slack.parent().unwrap()).unwrap();
    let original =
        "[Desktop Entry]\nName=Slack\nExec=/usr/bin/slack --custom %U\nType=Application\n";
    fs::write(&slack, original).unwrap();

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let mut edited = fs::read_to_string(&slack).unwrap();
    assert!(edited.contains("ACCESSIBILITY_ENABLED=1"));
    assert!(edited.contains("--force-renderer-accessibility"));
    edited.push_str("Comment=User note\n");
    let action = "[Desktop Action New]
Exec=/usr/bin/slack --new-window
";
    edited.insert_str(0, action);
    fs::write(&slack, edited).unwrap();

    assert_reset_keeps(&home, &slack).await;
}

#[tokio::test]
async fn chrome_and_claude_flags_are_configured_when_installed_and_removed_on_reset() {
    let home = home(true, true);
    let system_apps = home._root.0.join("applications");
    fs::write(
        system_apps.join("google-chrome.desktop"),
        "[Desktop Entry]\nName=Google Chrome\nExec=/usr/bin/google-chrome-stable %U\nType=Application\n",
    )
    .unwrap();
    let user_apps = home.data.join("applications");
    fs::create_dir_all(&user_apps).unwrap();
    fs::write(
        user_apps.join("com.anthropic.Claude.desktop"),
        "[Desktop Entry]\nName=Claude\nExec=claude-desktop %U\nType=Application\n",
    )
    .unwrap();

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected accessibility to report chrome-flags.conf and claude-desktop-flags.conf");
    };
    assert!(guidance.contains("chrome-flags.conf"), "{guidance}");
    assert!(guidance.contains("claude-desktop-flags.conf"), "{guidance}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(home.config.join("chrome-flags.conf")).unwrap(),
        "# gram\n--force-renderer-accessibility\n"
    );
    assert_eq!(
        fs::read_to_string(home.config.join("claude-desktop-flags.conf")).unwrap(),
        "# gram\n--force-renderer-accessibility\n"
    );
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    // Removing the browser desktop entry must not stop reset from cleaning up gram's flags file.
    fs::remove_file(system_apps.join("google-chrome.desktop")).unwrap();
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!home.config.join("chrome-flags.conf").exists());
    assert!(!home.config.join("claude-desktop-flags.conf").exists());
}

#[tokio::test]
async fn user_installed_electron_appimage_desktop_entry_is_overridden_and_restored() {
    let home = home(true, true);
    let user_apps = home.data.join("applications");
    fs::create_dir_all(&user_apps).unwrap();
    let t3 = user_apps.join("t3code.desktop");
    let original = concat!(
        "[Desktop Entry]\n",
        "Name=T3 Code (Nightly)\n",
        "Exec=\"/home/user/My Apps/T3-Code.AppImage\" %U\n",
        "TryExec=/home/user/My Apps/T3-Code.AppImage\n",
        "Type=Application\n",
        "StartupWMClass=t3code\n",
    );
    fs::write(&t3, original).unwrap();
    // Hidden stubs and Omarchy webapps must not be overridden.
    let hidden = user_apps.join("obsidian.desktop");
    fs::write(&hidden, "[Desktop Entry]\nHidden=true\n").unwrap();
    let webapp = user_apps.join("discord.desktop");
    fs::write(
        &webapp,
        "[Desktop Entry]\nName=Discord\nExec=omarchy-launch-webapp https://discord.com/app\nType=Application\n",
    )
    .unwrap();

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected accessibility to report T3 Code");
    };
    assert!(guidance.contains("T3 Code"), "{guidance}");
    assert!(!guidance.contains("Obsidian"), "{guidance}");
    assert!(!guidance.contains("Discord"), "{guidance}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let patched = fs::read_to_string(&t3).unwrap();
    assert!(patched.lines().next().unwrap().contains("# gram"));
    assert!(
        patched.contains(
            "Exec=env ACCESSIBILITY_ENABLED=1 \"/home/user/My Apps/T3-Code.AppImage\" --force-renderer-accessibility %U\n"
        ),
        "{patched}"
    );
    assert!(patched.contains("TryExec=/home/user/My Apps/T3-Code.AppImage\n"));
    assert_eq!(
        fs::read_to_string(&hidden).unwrap(),
        "[Desktop Entry]\nHidden=true\n"
    );
    assert!(!fs::read_to_string(&webapp).unwrap().contains("# gram"));
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&t3).unwrap(), original);
    assert!(!user_apps.join("t3code.desktop.gram-backup").exists());
}

#[test]
fn restart_detection_recognizes_t3code_claude_and_obsidian() {
    assert!(focus_needs_restart("t3code", false));
    assert!(focus_needs_restart("com.t3tools.T3Code", false));
    assert!(focus_needs_restart("com.anthropic.Claude", false));
    assert!(focus_needs_restart("md.obsidian.Obsidian", false));
    assert!(!focus_needs_restart("t3code", true));
}

#[tokio::test]
async fn vivaldi_and_code_oss_use_their_arch_flag_file_names() {
    let home = home(true, true);
    let system_apps = home._root.0.join("applications");
    fs::write(
        system_apps.join("vivaldi-stable.desktop"),
        "[Desktop Entry]\nName=Vivaldi\nExec=/usr/bin/vivaldi-stable %U\nType=Application\n",
    )
    .unwrap();
    fs::write(
        system_apps.join("code-oss.desktop"),
        "[Desktop Entry]\nName=Code - OSS\nExec=/usr/bin/code-oss %F\nType=Application\n",
    )
    .unwrap();

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected accessibility to report vivaldi-stable.conf and code-flags.conf");
    };
    assert!(guidance.contains("vivaldi-stable.conf"), "{guidance}");
    assert!(guidance.contains("code-flags.conf"), "{guidance}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(home.config.join("vivaldi-stable.conf")).unwrap(),
        "# gram\n--force-renderer-accessibility\n"
    );
    assert_eq!(
        fs::read_to_string(home.config.join("code-flags.conf")).unwrap(),
        "# gram\n--force-renderer-accessibility\n"
    );
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!home.config.join("vivaldi-stable.conf").exists());
    assert!(!home.config.join("code-flags.conf").exists());
}

#[tokio::test]
async fn reset_cleans_override_after_an_app_rewrites_its_desktop_entry_between_fixes() {
    let home = home(true, true);
    let user_apps = home.data.join("applications");
    fs::create_dir_all(&user_apps).unwrap();
    let t3 = user_apps.join("t3code.desktop");
    let v1 = "[Desktop Entry]\nName=T3 Code\nExec=/opt/T3-1.AppImage %U\nType=Application\n";
    let v2 = "[Desktop Entry]\nName=T3 Code\nExec=/opt/T3-2.AppImage %U\nType=Application\n";
    fs::write(&t3, v1).unwrap();

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(fs::read_to_string(&t3).unwrap().contains("T3-1.AppImage"));

    // Simulate the app's auto-updater rewriting t3code.desktop cleanly for v2.
    fs::write(&t3, v2).unwrap();
    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let patched_v2 = fs::read_to_string(&t3).unwrap();
    assert!(patched_v2.contains("T3-2.AppImage"), "{patched_v2}");
    assert!(patched_v2.contains("--force-renderer-accessibility"));

    // Reset must restore v2 cleanly without leaving ACCESSIBILITY_ENABLED=1 or the flag.
    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&t3).unwrap(), v2);
    assert!(!user_apps.join("t3code.desktop.gram-backup").exists());
}

#[tokio::test]
async fn an_unlisted_signal_system_launcher_is_discovered_fixed_and_restored() {
    let home = home(true, true);
    let original = concat!(
        "[Desktop Entry]\n",
        "Name=Signal\n",
        "GenericName=Signal\n",
        "Comment=Private messaging\n",
        "Exec=signal-desktop -- %u\n",
        "TryExec=signal-desktop\n",
        "Icon=signal-desktop\n",
        "Type=Application\n",
        "Categories=Network;InstantMessaging;\n",
        "Keywords=chat;messaging;\n",
        "StartupWMClass=Signal\n",
    );
    let system = home.write_system_app("signal-desktop.desktop", original);
    let user = home.user_app_path("signal-desktop.desktop");

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected the unlisted Signal launcher to need a desktop override");
    };
    assert!(guidance.contains("signal-desktop.desktop"), "{guidance}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let patched = fs::read_to_string(&user).unwrap();
    assert!(patched.lines().next().unwrap().contains("# gram"));
    assert_eq!(
        patched
            .lines()
            .find(|line| line.starts_with("Exec="))
            .unwrap(),
        "Exec=env ACCESSIBILITY_ENABLED=1 signal-desktop --force-renderer-accessibility -- %u"
    );
    assert!(patched.contains("Icon=signal-desktop\n"), "{patched}");
    assert_eq!(fs::read_to_string(&system).unwrap(), original);
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!user.exists());
    assert!(
        !home
            .data
            .join("applications/signal-desktop.desktop.gram-backup")
            .exists()
    );
    assert_eq!(fs::read_to_string(&system).unwrap(), original);
}

#[tokio::test]
async fn grok_bot_needs_approval_and_reset_removes_the_generated_launcher() {
    let home = home(true, true);
    let id = "grok-bot.desktop";
    let original = concat!(
        "[Desktop Entry]\nName=Grok Bot\nType=Application\n",
        "Exec=grok-bot %U\nTryExec=grok-bot\nStartupWMClass=grok-bot\n",
        "MimeType=x-scheme-handler/grokbot;x-scheme-handler/sand;\n",
    );
    let system = home.write_system_app(id, original);
    let user = home.user_app_path(id);
    home.setup.fix("accessibility", &mut Decline).await.unwrap();
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == id)
        .unwrap();
    assert_eq!(offer.changes.len(), 1);
    assert_eq!(offer.name, "Grok Bot");
    assert!(!user.exists());

    home.setup.enable_desktop(&offer).await.unwrap();
    let enabled = original.replace(
        "Exec=grok-bot %U",
        "Exec=env ACCESSIBILITY_ENABLED=1 grok-bot --force-renderer-accessibility %U",
    );
    assert_eq!(
        fs::read_to_string(&user).unwrap(),
        format!("# gram\n{enabled}")
    );
    assert!(home.setup.desktop_offers().iter().all(|app| app.id != id));
    assert!(!home.user_app_path("slack.desktop").exists());
    assert_eq!(fs::read_to_string(&system).unwrap(), original);

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert!(launcher_files(&user).iter().all(Option::is_none));
    assert_eq!(fs::read_to_string(system).unwrap(), original);
}

#[tokio::test]
async fn grok_bot_keeps_existing_arguments_and_later_edits() {
    let home = home(true, true);
    let user = home.write_user_app(
        "grok-bot.desktop",
        "[Desktop Entry]\nName=Grok Bot\nType=Application\nExec=/usr/bin/grok-bot --new-window -- %U\n",
    );
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    let patched = fs::read_to_string(&user).unwrap();
    assert!(
        patched.contains("/usr/bin/grok-bot --new-window --force-renderer-accessibility -- %U\n")
    );
    fs::write(&user, format!("{patched}# local edit\n")).unwrap();
    assert_reset_keeps(&home, &user).await;
}

#[test]
fn grok_bot_requires_both_the_desktop_id_and_program_and_respects_exclusions() {
    let home = home(true, true);
    for (id, command, extra) in [
        ("other.desktop", "/fixture/bin/grok-bot", ""),
        ("grok-bot.desktop", "/fixture/bin/other", ""),
        ("grok-bot.desktop", "sh -c grok-bot", ""),
        ("grok-bot.desktop", "grok-bot", "Hidden=true"),
        ("grok-bot.desktop", "grok-bot", "StartupWMClass=Bitwarden"),
    ] {
        home.write_system_app(
            id,
            &format!(
                "[Desktop Entry]\nName=Grok Bot\nType=Application\nExec={command} %U\n{extra}\n"
            ),
        );
        let offers = home.setup.desktop_offers();
        assert_eq!(offers.len(), 1, "{id} {command} {extra}");
        assert_eq!(offers[0].id, "slack.desktop");
    }
}

#[tokio::test]
async fn an_unlisted_non_electron_appimage_is_ignored() {
    let home = home(true, true);
    let image = home.fake_appimage(
        "KeePassXC.AppImage",
        b"ELF fake appimage without Electron resources\n",
    );
    let original = format!(
        "[Desktop Entry]\nName=KeePassXC\nExec=\"{}\" %U\nIcon=keepassxc\nType=Application\n",
        image.display()
    );
    let system = home.write_system_app("org.keepassxc.KeePassXC.desktop", &original);

    let status = home.setup.check("accessibility").await.unwrap();
    if let SetupStatus::NeedsFix { guidance } = &status {
        assert!(
            !guidance.contains("org.keepassxc.KeePassXC.desktop"),
            "{guidance}"
        );
        assert!(!guidance.contains("KeePassXC"), "{guidance}");
    }

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(
        !home
            .user_app_path("org.keepassxc.KeePassXC.desktop")
            .exists()
    );
    assert_eq!(fs::read_to_string(&system).unwrap(), original);
}

#[tokio::test]
async fn an_unlisted_electron_appimage_is_discovered_from_launcher_metadata() {
    let home = home(true, true);
    let image = home.fake_appimage("AcmeMail.AppImage", b"ELF fake appimage\n");
    let original = format!(
        "[Desktop Entry]\nName=Acme Mail\nExec=\"{}\" %U\nIcon=acme-mail\nType=Application\nX-Electron=true\n",
        image.display()
    );
    let system = home.write_system_app("acme-mail.desktop", &original);
    let user = home.user_app_path("acme-mail.desktop");

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected the Electron AppImage to need a desktop override");
    };
    assert!(guidance.contains("acme-mail.desktop"), "{guidance}");

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    let patched = fs::read_to_string(&user).unwrap();
    assert_eq!(
        patched
            .lines()
            .find(|line| line.starts_with("Exec="))
            .unwrap(),
        format!(
            "Exec=env ACCESSIBILITY_ENABLED=1 \"{}\" --force-renderer-accessibility %U",
            image.display()
        )
    );
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(!user.exists());
    assert_eq!(fs::read_to_string(&system).unwrap(), original);
}

#[tokio::test]
async fn visible_and_nodisplay_launchers_for_one_appimage_both_get_flags_in_one_pass() {
    let home = home(true, true);
    let image = home.fake_appimage("T3-Code.AppImage", b"ELF fake appimage\n");
    let exec = format!("Exec=\"{}\" -- %U\n", image.display());
    let visible =
        format!("[Desktop Entry]\nName=T3 Code\n{exec}Type=Application\nStartupWMClass=t3code\n");
    let nodisplay = format!(
        "[Desktop Entry]\nName=T3 Code\n{exec}Type=Application\nNoDisplay=true\nStartupWMClass=t3code\n"
    );
    let visible_system = home.write_system_app("t3code.desktop", &visible);
    let nodisplay_system = home.write_system_app("com.t3tools.T3Code.desktop", &nodisplay);

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();

    assert_eq!(home.state.desktop_refreshes.load(Ordering::Relaxed), 1);

    let expected = format!(
        "Exec=env ACCESSIBILITY_ENABLED=1 \"{}\" --force-renderer-accessibility -- %U",
        image.display()
    );
    for file in ["t3code.desktop", "com.t3tools.T3Code.desktop"] {
        let patched = fs::read_to_string(home.user_app_path(file)).unwrap();
        assert_eq!(
            patched
                .lines()
                .find(|line| line.starts_with("Exec="))
                .unwrap(),
            expected,
            "{file}"
        );
    }
    assert_eq!(
        home.setup.check("accessibility").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );
    assert_eq!(fs::read_to_string(&visible_system).unwrap(), visible);
    assert_eq!(fs::read_to_string(&nodisplay_system).unwrap(), nodisplay);

    home.setup
        .reset("accessibility", &mut |_| true)
        .await
        .unwrap();
    for file in ["t3code.desktop", "com.t3tools.T3Code.desktop"] {
        assert!(!home.user_app_path(file).exists(), "{file}");
    }
    assert_eq!(home.state.desktop_refreshes.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn an_updater_replaced_user_launcher_is_reported_and_reset_keeps_its_bytes() {
    let home = home(true, true);
    let first = "[Desktop Entry]\nName=T3 Code\nExec=\"/opt/T3-Code-1.AppImage\" -- %U\nType=Application\nStartupWMClass=t3code\n";
    let updated = "[Desktop Entry]\nName=T3 Code\nComment=Updated by the app\nExec=\"/opt/T3-Code-2.AppImage\" -- %U\nType=Application\nStartupWMClass=t3code\n";
    let user = home.write_user_app("t3code.desktop", first);

    home.setup
        .fix("accessibility", &mut |_| true)
        .await
        .unwrap();
    assert!(fs::read_to_string(&user).unwrap().contains("# gram"));

    // The app's own updater drops gram's override and writes a fresh entry.
    fs::write(&user, updated).unwrap();

    let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
    else {
        panic!("expected the updater's clean launcher to fail the check");
    };
    assert!(guidance.contains("T3 Code"), "{guidance}");

    assert_reset_keeps(&home, &user).await;
    assert_eq!(fs::read(&user).unwrap(), updated.as_bytes());
}

#[tokio::test]
async fn one_click_changes_only_the_displayed_app_and_rejects_a_stale_offer() {
    let home = home(true, true);
    let launcher = "[Desktop Entry]
Name=Signal
Type=Application
Exec=signal-desktop -- %u
DBusActivatable=true
";
    let system = home.write_system_app("signal.desktop", launcher);
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "signal.desktop")
        .unwrap();
    let user = home.user_app_path("signal.desktop");
    assert!(!user.exists());
    fs::write(&system, launcher.replace(" -- ", " --new -- ")).unwrap();
    assert!(home.setup.enable_desktop(&offer).await.is_err());
    assert!(!user.exists());

    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "signal.desktop")
        .unwrap();
    assert!(offer.changes[0].preview.contains("DBusActivatable=false"));
    home.setup.enable_desktop(&offer).await.unwrap();
    let patched = fs::read_to_string(user).unwrap();
    assert!(patched.contains("signal-desktop --new --force-renderer-accessibility -- %u"));
    assert!(patched.contains("DBusActivatable=false"));
    assert!(!home.user_app_path("slack.desktop").exists());
    assert!(!home.config.join("chromium-flags.conf").exists());
    assert_eq!(home.state.desktop_refreshes.load(Ordering::Relaxed), 1);
    assert!(
        home.setup
            .desktop_offers()
            .iter()
            .all(|app| app.id != "signal.desktop")
    );
}

#[tokio::test]
async fn reset_restores_a_user_launcher_symlink_without_editing_its_target() {
    let home = home(true, true);
    let contents = "[Desktop Entry]
Name=Signal
Type=Application
Exec=signal-desktop -- %u
";
    let system = home.write_system_app("signal.desktop", contents);
    let user = home.user_app_path("signal.desktop");
    fs::create_dir_all(user.parent().unwrap()).unwrap();
    let target = Path::new("../../applications/signal.desktop");
    std::os::unix::fs::symlink(target, &user).unwrap();
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "signal.desktop")
        .unwrap();
    assert!(
        offer.changes[0].preview.contains("becomes a regular file"),
        "{offer:?}"
    );
    home.setup.enable_desktop(&offer).await.unwrap();
    assert!(!user.is_symlink());
    assert_eq!(fs::read_to_string(&system).unwrap(), contents);

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_link(&user).unwrap(), target);
    assert_eq!(fs::read_to_string(&user).unwrap(), contents);
}

#[tokio::test]
async fn reset_leaves_a_generated_override_that_the_user_edited() {
    let home = home(true, true);
    home.write_system_app(
        "signal.desktop",
        "[Desktop Entry]\nName=Signal\nType=Application\nExec=signal-desktop -- %u\n",
    );
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "signal.desktop")
        .unwrap();
    home.setup.enable_desktop(&offer).await.unwrap();
    let path = home.user_app_path("signal.desktop");
    let later = fs::read_to_string(&path)
        .unwrap()
        .replace("signal-desktop ", "signal-desktop --custom ");
    fs::write(&path, later).unwrap();

    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn repairing_an_old_generated_override_does_not_back_up_grams_own_flags() {
    let home = home(true, true);
    let system = home.write_system_app(
        "slack.desktop",
        "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack -- %u\n",
    );
    let old = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack -- --force-renderer-accessibility %u\n";
    let override_path = home.write_user_app("slack.desktop", old);
    let original = fs::read_to_string(&system).unwrap();
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "slack.desktop")
        .unwrap();
    assert!(offer.repair);
    assert!(
        offer.changes[0]
            .preview
            .contains("system launcher this file was generated from"),
        "{offer:?}"
    );
    home.setup.enable_desktop(&offer).await.unwrap();
    assert!(
        fs::read_to_string(&override_path)
            .unwrap()
            .contains("slack --force-renderer-accessibility -- %u")
    );

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert!(!override_path.exists());
    assert_eq!(fs::read_to_string(&system).unwrap(), original);
}

/// A user Slack launcher with an action, and what the released writer made of it.
fn released_slack_with_action() -> (String, String) {
    let original = "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack %U\nActions=Help;\n\n[Desktop Action Help]\nName=Help\nExec=xdg-open https://example.org\n";
    let written = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack --force-renderer-accessibility %U\nActions=Help;\n\n[Desktop Action Help]\nName=Help\nExec=env ACCESSIBILITY_ENABLED=1 xdg-open https://example.org --force-renderer-accessibility\n";
    (original.into(), written.into())
}

#[tokio::test]
async fn reset_restores_a_released_override_with_desktop_actions() {
    let home = home(true, true);
    let (original, written) = released_slack_with_action();
    let path = home.write_user_app("slack.desktop", &written);
    let backup = path.with_file_name("slack.desktop.gram-backup");
    fs::write(&backup, &original).unwrap();

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    assert!(!backup.exists());
}

#[tokio::test]
async fn a_released_override_written_through_a_symlink_is_left_alone() {
    let home = home(true, true);
    let (original, written) = released_slack_with_action();
    let path = home.user_app_path("slack.desktop");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // The released writer edited the target and kept no note of which file it was.
    let target = home._root.0.join("original.desktop");
    fs::write(&target, &written).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    fs::write(path.with_file_name("slack.desktop.gram-backup"), &original).unwrap();

    assert_reset_keeps(&home, &path).await;
    assert_eq!(fs::read_link(&path).unwrap(), target);
    assert_eq!(fs::read_to_string(&target).unwrap(), written);

    // Setup does not write through it either.
    let drifted = written.replace(" --force-renderer-accessibility %U", " %U");
    fs::write(&target, &drifted).unwrap();
    let before = launcher_files(&path);
    let error = home
        .setup
        .fix("accessibility", &mut Accept)
        .await
        .unwrap_err();
    assert!(error.contains("symlink"), "{error}");
    assert_eq!(launcher_files(&path), before);
    assert_eq!(fs::read_link(&path).unwrap(), target);
    assert_eq!(fs::read_to_string(&target).unwrap(), drifted);
}

#[tokio::test]
async fn resetting_a_regenerated_system_override_does_not_restore_a_deleted_user_launcher() {
    let home = home(true, true);
    let user = home.write_user_app(
        "slack.desktop",
        "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack --custom %U\n",
    );
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    fs::remove_file(&user).unwrap();
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    assert!(!fs::read_to_string(&user).unwrap().contains("--custom"));

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert!(!user.exists());
}

#[tokio::test]
async fn a_launcher_with_grams_flags_but_no_tag_keeps_its_original_backup() {
    let home = home(true, true);
    let original =
        "[Desktop Entry]\nName=Slack\nType=Application\nExec = slack %U\nDBusActivatable=true\n";
    let user = home.write_user_app("slack.desktop", original);
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    let changed = fs::read_to_string(&user).unwrap();
    assert!(changed.contains("slack --force-renderer-accessibility %U"));
    fs::write(
        &user,
        changed
            .replace("# gram\n", "")
            .replace("DBusActivatable=false", "DBusActivatable=true"),
    )
    .unwrap();
    home.setup.fix("accessibility", &mut Accept).await.unwrap();

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(user).unwrap(), original);
}

#[tokio::test]
async fn desktop_database_failure_does_not_skip_other_accessibility_changes() {
    let home = home(true, true);
    let prefs = home._root.0.join("home/.mozilla/firefox/profile/user.js");
    fs::create_dir_all(prefs.parent().unwrap()).unwrap();
    fs::write(&prefs, "user_pref(\"accessibility.force_disabled\", 1);\n").unwrap();
    home.state
        .fail
        .lock()
        .unwrap()
        .push("refresh-desktop-database".into());

    let error = home
        .setup
        .fix("accessibility", &mut Accept)
        .await
        .unwrap_err();
    assert!(error.contains("refresh-desktop-database"));
    assert!(
        fs::read_to_string(prefs)
            .unwrap()
            .contains("accessibility.force_disabled\", 0")
    );
    assert!(
        events_after(&home)
            .iter()
            .any(|event| event == "apply-session")
    );
}

const T3_V1: &str = "[Desktop Entry]\nName=T3 Code\nExec=/opt/T3-1.AppImage %U\nType=Application\n";

/// A user launcher that setup has enabled, with the text setup wrote.
async fn enabled_t3_launcher(home: &Home) -> (PathBuf, String) {
    let user = home.write_user_app("t3code.desktop", T3_V1);
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    let patched = fs::read_to_string(&user).unwrap();
    assert!(patched.starts_with("# gram\n"), "{patched}");
    assert!(patched.contains("ACCESSIBILITY_ENABLED=1"), "{patched}");
    (user, patched)
}

async fn assert_reset_leaves(home: &Home, user: &Path, expected: &str) {
    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(user).unwrap(), expected);
    for sidecar in ["gram-backup", "gram-source", "gram-written", "gram-kind"] {
        assert!(
            !user
                .with_file_name(format!("t3code.desktop.{sidecar}"))
                .exists(),
            "{sidecar}"
        );
    }
}

/// A launcher with every file gram keeps next to it, as bytes.
fn launcher_files(path: &Path) -> Vec<Option<Vec<u8>>> {
    let name = path.file_name().unwrap().to_str().unwrap();
    [
        "",
        ".gram-backup",
        ".gram-source",
        ".gram-written",
        ".gram-kind",
    ]
    .iter()
    .map(|suffix| fs::read(path.with_file_name(format!("{name}{suffix}"))).ok())
    .collect()
}

/// Reset must change neither the launcher nor gram's saved files, and must say so.
async fn assert_reset_keeps(home: &Home, user: &Path) -> String {
    let before = launcher_files(user);
    let output = reset_output(home).await;
    assert_eq!(launcher_files(user), before, "{output}");
    for expected in [
        format!("Left {} in place", user.display()),
        "ACCESSIBILITY_ENABLED=1".into(),
        "--force-renderer-accessibility".into(),
    ] {
        assert!(output.contains(&expected), "{expected}: {output}");
    }
    output
}

#[tokio::test]
async fn reset_leaves_a_launcher_whose_program_an_updater_changed() {
    for drop_tag in [false, true] {
        let home = home(true, true);
        let (user, patched) = enabled_t3_launcher(&home).await;
        let mut updated = patched.replace("T3-1", "T3-2");
        if drop_tag {
            updated = updated.replace("# gram\n", "");
        }
        fs::write(&user, updated).unwrap();

        assert_reset_keeps(&home, &user).await;
    }
}

#[tokio::test]
async fn reset_restores_the_update_that_a_repair_saved() {
    let home = home(true, true);
    let (user, _) = enabled_t3_launcher(&home).await;
    // The updater keeps the tag and writes a launcher without the flags.
    let update = format!("# gram\n{}", T3_V1.replace("T3-1", "T3-2"));
    fs::write(&user, &update).unwrap();
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "t3code.desktop")
        .unwrap();
    assert!(
        offer.changes[0].preview.contains("replaces its saved copy"),
        "{offer:?}"
    );
    // Without a yes, neither the launcher nor the saved copy changes.
    let before = launcher_files(&user);
    home.setup.fix("accessibility", &mut Decline).await.unwrap();
    assert_eq!(launcher_files(&user), before);

    home.setup.enable_desktop(&offer).await.unwrap();
    assert_reset_leaves(&home, &user, &update).await;
}

#[tokio::test]
async fn a_repair_of_a_launcher_that_kept_settings_leaves_the_saved_copy() {
    let home = home(true, true);
    let (user, patched) = enabled_t3_launcher(&home).await;
    let action = "\n[Desktop Action New]\nName=New\nExec=/opt/T3-1.AppImage --new %U\n";
    fs::write(&user, format!("{patched}{action}")).unwrap();
    let saved = launcher_files(&user)[1..].to_vec();
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "t3code.desktop")
        .unwrap();
    assert!(
        offer.changes[0].preview.contains("leaves its saved files"),
        "{offer:?}"
    );

    home.setup.enable_desktop(&offer).await.unwrap();
    assert_eq!(launcher_files(&user)[1..], saved);
    assert_reset_keeps(&home, &user).await;
}

#[tokio::test]
async fn a_symlinked_launcher_alias_needs_one_pass_in_either_direction() {
    for (alias, target) in [
        ("t3code.desktop", "com.t3tools.T3Code.desktop"),
        ("com.t3tools.T3Code.desktop", "t3code.desktop"),
    ] {
        let home = home(true, true);
        let target_path = home.write_user_app(target, T3_V1);
        let alias_path = home.user_app_path(alias);
        std::os::unix::fs::symlink(target, &alias_path).unwrap();

        home.setup.fix("accessibility", &mut Accept).await.unwrap();
        for path in [&alias_path, &target_path] {
            let patched = fs::read_to_string(path).unwrap();
            assert!(
                patched.contains("--force-renderer-accessibility"),
                "{alias}"
            );
        }
        assert_eq!(
            home.setup.check("accessibility").await.unwrap(),
            SetupStatus::Ready { warning: None }
        );

        home.setup
            .reset("accessibility", &mut Accept)
            .await
            .unwrap();
        assert_eq!(fs::read_link(&alias_path).unwrap(), Path::new(target));
        assert!(!target_path.is_symlink());
        assert_eq!(fs::read_to_string(&target_path).unwrap(), T3_V1);
    }
}

#[test]
fn a_window_class_matches_a_launcher_by_each_of_its_names() {
    let home = home(true, true);
    home.write_system_app(
        "org.acme.Mail.desktop",
        "[Desktop Entry]\nName=Acme Mail\nType=Application\nExec=/opt/acme/acmemail-bin %U\nStartupWMClass=acme-window\nX-Electron=true\n",
    );
    for class in ["ACME-window", "acme mail", "org.acme.mail", "acmemail-bin"] {
        assert_eq!(
            home.setup.desktop_for_class(class),
            Some(("Acme Mail".into(), false)),
            "{class}"
        );
    }
    for class in ["", "acme", "firefox"] {
        assert_eq!(home.setup.desktop_for_class(class), None, "{class}");
    }
}

#[tokio::test]
async fn two_launcher_aliases_are_one_app_that_is_ready_after_one_pass() {
    let home = home(true, true);
    for file in ["t3code.desktop", "com.t3tools.T3Code.desktop"] {
        home.write_system_app(
            file,
            "[Desktop Entry]\nName=T3 Code\nType=Application\nExec=/opt/T3-1.AppImage %U\nStartupWMClass=t3code\n",
        );
    }
    assert_eq!(
        home.setup.desktop_for_class("t3code"),
        Some(("T3 Code".into(), false))
    );
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    assert_eq!(
        home.setup.desktop_for_class("t3code"),
        Some(("T3 Code".into(), true))
    );
}

#[test]
fn an_ambiguous_or_shared_runtime_class_matches_no_app() {
    let home = home(true, true);
    for (file, name, program) in [
        ("one.desktop", "One", "/opt/one/one"),
        ("two.desktop", "Two", "/opt/two/two"),
    ] {
        home.write_system_app(
            file,
            &format!(
                "[Desktop Entry]\nName={name}\nType=Application\nExec={program} %U\nStartupWMClass=shared\nX-Electron=true\n"
            ),
        );
    }
    home.write_system_app(
        "notes.desktop",
        "[Desktop Entry]\nName=Notes\nType=Application\nExec=/usr/bin/electron39 /usr/lib/notes/app.asar\n",
    );
    assert_eq!(home.setup.desktop_for_class("shared"), None);
    assert_eq!(home.setup.desktop_for_class("electron39"), None);
    assert_eq!(
        home.setup.desktop_for_class("notes"),
        Some(("Notes".into(), false))
    );
}

/// A home with one system launcher for an unknown type-2 AppImage.
fn home_with_unknown_appimage(inspector: impl Into<PathBuf>) -> Home {
    let mut home = home(true, true);
    home.setup = home.setup.with_appimage_inspector(inspector);
    let image = home.fake_appimage("AcmeMail.AppImage", b"\x7fELF\x02\x01\x01\x00AI\x02\x00");
    home.write_system_app(
        "acme.desktop",
        &format!(
            "[Desktop Entry]\nName=Acme Mail\nType=Application\nExec=\"{}\" %U\n",
            image.display()
        ),
    );
    home
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[tokio::test]
async fn an_unknown_appimage_with_electron_files_is_offered() {
    let home = home_with_unknown_appimage(fixture("inspector-electron.sh"));
    assert!(
        home.setup
            .desktop_offers()
            .iter()
            .any(|app| app.id == "acme.desktop")
    );
}

#[tokio::test]
async fn an_unknown_appimage_is_skipped_when_it_cannot_be_inspected() {
    for inspector in [fixture("no-such-inspector"), fixture("inspector-fails.sh")] {
        let home = home_with_unknown_appimage(&inspector);
        assert!(
            home.setup
                .desktop_offers()
                .iter()
                .all(|app| app.id != "acme.desktop"),
            "{inspector:?}"
        );
        let SetupStatus::NeedsFix { guidance } = home.setup.check("accessibility").await.unwrap()
        else {
            panic!("Slack still needs its change");
        };
        assert!(!guidance.contains("Acme Mail"), "{guidance}");
        home.setup.fix("accessibility", &mut Accept).await.unwrap();
        assert!(home.user_app_path("slack.desktop").exists());
        assert!(!home.user_app_path("acme.desktop").exists());
        assert_eq!(
            home.setup.check("accessibility").await.unwrap(),
            SetupStatus::Ready { warning: None }
        );
    }
}

#[tokio::test]
async fn password_managers_are_never_offered_or_changed() {
    let home = home(true, true);
    // Each entry is recognizable by one of its desktop ID, name, window class or program.
    let managers = [
        ("1password.desktop", "Vault A", "", "/opt/a/vault-a"),
        ("vault-b.desktop", "Vault B", "Bitwarden", "/opt/b/vault-b"),
        ("vault-c.desktop", "Vault C", "", "/opt/c/proton-pass"),
        (
            "vault-d.desktop",
            "Vault D",
            "",
            "\"/opt/d/Enpass-6.9.AppImage\"",
        ),
        (
            "com.dashlane.Dashlane.desktop",
            "Vault E",
            "",
            "/opt/e/vault-e",
        ),
        ("vault-f.desktop", "KeePassXC", "", "/opt/f/vault-f"),
        (
            "org.keepassxc.KeePassXC.desktop",
            "Vault G",
            "",
            "/opt/g/vault-g",
        ),
    ];
    for (file, name, class, program) in managers {
        home.write_system_app(
            file,
            &format!(
                "[Desktop Entry]\nName={name}\nType=Application\nExec={program} %U\nStartupWMClass={class}\nX-Electron=true\n"
            ),
        );
    }
    // A name that only contains a manager's name inside a word is another app.
    home.write_system_app(
        "openpass.desktop",
        "[Desktop Entry]\nName=OpenPass\nType=Application\nExec=/opt/openpass/openpass %U\nX-Electron=true\n",
    );

    let offered: Vec<_> = home
        .setup
        .desktop_offers()
        .into_iter()
        .map(|app| app.id)
        .collect();
    assert_eq!(offered, ["openpass.desktop", "slack.desktop"]);
    assert_eq!(home.setup.desktop_for_class("Bitwarden"), None);
    // `Accept` is what `gram setup --yes` answers with.
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    for (file, ..) in managers {
        assert!(!home.user_app_path(file).exists(), "{file}");
    }
    assert!(home.user_app_path("openpass.desktop").exists());
}

#[tokio::test]
async fn reset_still_restores_a_password_manager_launcher_gram_recorded() {
    let home = home(true, true);
    let original = "[Desktop Entry]\nName=1Password\nType=Application\nExec=1password %U\n";
    let written = "# gram\n[Desktop Entry]\nName=1Password\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 1password --force-renderer-accessibility %U\n";
    let user = home.write_user_app("1password.desktop", written);
    for (suffix, contents) in [
        ("gram-backup", original),
        ("gram-written", written),
        ("gram-kind", "file"),
    ] {
        fs::write(
            user.with_file_name(format!("1password.desktop.{suffix}")),
            contents,
        )
        .unwrap();
    }

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(user).unwrap(), original);
}

#[tokio::test]
async fn reset_leaves_a_launcher_with_a_later_action_of_its_own() {
    let home = home(true, true);
    let (user, patched) = enabled_t3_launcher(&home).await;
    let action = "\n[Desktop Action New]\nName=New\nExec=env ACCESSIBILITY_ENABLED=1 /opt/T3-1.AppImage --force-renderer-accessibility --new %U\n";
    fs::write(&user, format!("{patched}{action}")).unwrap();

    assert_reset_keeps(&home, &user).await;
}

#[tokio::test]
async fn reset_leaves_dbus_activation_that_an_updater_added_before_a_repair() {
    for drop_tag in [false, true] {
        let home = home(true, true);
        let (user, patched) = enabled_t3_launcher(&home).await;
        let mut updated = format!("{patched}DBusActivatable=true\n");
        if drop_tag {
            updated = updated.replace("# gram\n", "");
        }
        fs::write(&user, updated).unwrap();
        home.setup.fix("accessibility", &mut Accept).await.unwrap();

        let output = assert_reset_keeps(&home, &user).await;
        assert!(output.contains("DBusActivatable"), "{output}");
    }
}

#[tokio::test]
async fn reset_remembers_the_first_edit_through_a_partial_repair() {
    let home = home(true, true);
    let (user, patched) = enabled_t3_launcher(&home).await;
    // The variable goes, gram's flag stays.
    fs::write(&user, patched.replace("env ACCESSIBILITY_ENABLED=1 ", "")).unwrap();
    home.setup.fix("accessibility", &mut Accept).await.unwrap();

    assert_reset_leaves(&home, &user, T3_V1).await;
}

#[tokio::test]
async fn a_quoted_env_assignment_does_not_hide_a_password_manager() {
    let home = home(true, true);
    home.write_system_app(
        "vault.desktop",
        "[Desktop Entry]\nName=Vault\nType=Application\nExec=env \"FOO=two words\" /opt/1password %U\nX-Electron=true\n",
    );
    assert!(
        home.setup
            .desktop_offers()
            .iter()
            .all(|app| app.id != "vault.desktop")
    );
    assert_eq!(home.setup.desktop_for_class("1password"), None);
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    assert!(!home.user_app_path("vault.desktop").exists());
}

#[tokio::test]
async fn a_quoted_disabled_variable_is_not_ready_and_other_quoting_is_kept() {
    for quoted in [
        "\"ACCESSIBILITY_ENABLED=0\"",
        "'ACCESSIBILITY_ENABLED=0'",
        "ACCESSIBILITY_ENABLED=\"0\"",
    ] {
        let home = home(true, true);
        let original = format!(
            "[Desktop Entry]\nName=Acme\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 \"FOO=two words\" {quoted} \"/opt/Acme App/acme\" \"--title=a \\\\$b\" --force-renderer-accessibility %U\nX-Electron=true\n"
        );
        let user = home.write_user_app("acme.desktop", &original);
        assert_eq!(
            home.setup.desktop_for_class("acme"),
            Some(("Acme".into(), false)),
            "{quoted}"
        );

        home.setup.fix("accessibility", &mut Accept).await.unwrap();
        let patched = fs::read_to_string(&user).unwrap();
        assert!(
            patched.contains("Exec=env ACCESSIBILITY_ENABLED=1 \"FOO=two words\" \"/opt/Acme App/acme\" \"--title=a \\\\$b\" --force-renderer-accessibility %U\n"),
            "{patched}"
        );
        assert_eq!(
            home.setup.desktop_for_class("acme"),
            Some(("Acme".into(), true))
        );

        home.setup
            .reset("accessibility", &mut Accept)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(&user).unwrap(), original);
    }
}

/// Run `gram reset` and return what it printed.
async fn reset_output(home: &Home) -> String {
    let mut consent = TerminalConsent {
        yes: true,
        ask_own: true,
        input: Cursor::new(Vec::new()),
        output: Vec::new(),
    };
    home.setup
        .reset("accessibility", &mut consent)
        .await
        .unwrap();
    String::from_utf8(consent.output).unwrap()
}

const SYSTEM_SLACK: &str =
    "[Desktop Entry]\nName=Slack\nType=Application\nExec=/usr/bin/slack %U\n";

#[tokio::test]
async fn reset_leaves_a_launcher_that_only_has_a_gram_comment() {
    // With and without a system launcher of the same name.
    for system in [false, true] {
        let home = home(true, true);
        if system {
            home.write_system_app("mine.desktop", SYSTEM_SLACK);
        }
        let comment = format!("# gram\n{SYSTEM_SLACK}");
        let user = home.write_user_app("mine.desktop", &comment);

        let output = reset_output(&home).await;
        assert_eq!(fs::read_to_string(&user).unwrap(), comment);
        assert!(!output.contains("mine.desktop"), "{output}");
    }
}

#[tokio::test]
async fn reset_skips_an_unreadable_launcher_that_is_not_grams() {
    let home = home(true, true);
    let other = home.write_user_app("other.desktop", "");
    fs::write(&other, b"[Desktop Entry]\nName=\xff\n").unwrap();

    reset_output(&home).await;
    assert!(other.exists());
}

#[tokio::test]
async fn reset_restores_a_launcher_that_had_its_own_gram_comment_before_setup() {
    let home = home(true, true);
    let original = format!("# gram\n{SYSTEM_SLACK}");
    let user = home.write_user_app("slack.desktop", &original);
    home.setup.fix("accessibility", &mut Accept).await.unwrap();

    reset_output(&home).await;
    assert_eq!(fs::read_to_string(&user).unwrap(), original);
}

#[tokio::test]
async fn reset_removes_an_old_generated_override_only_when_it_matches_the_system_launcher() {
    // What gram wrote before it kept any copy or record.
    let old = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 /usr/bin/slack --force-renderer-accessibility %U\n";
    for (system, removed) in [
        (Some(SYSTEM_SLACK.to_owned()), true),
        (Some(SYSTEM_SLACK.replace("%U", "--new %U")), false),
        (None, false),
        // The released writer also copied a system launcher that already had them.
        (Some(old.trim_start_matches("# gram\n").to_owned()), true),
    ] {
        let home = home(true, true);
        fs::remove_file(home._root.0.join("applications/slack.desktop")).unwrap();
        if let Some(system) = &system {
            home.write_system_app("slack.desktop", system);
        }
        let user = home.write_user_app("slack.desktop", old);

        let output = reset_output(&home).await;
        if removed {
            assert!(!user.exists(), "{system:?}");
        } else {
            assert_eq!(fs::read_to_string(&user).unwrap(), old, "{system:?}");
            assert!(output.contains("Left "), "{system:?}: {output}");
        }
    }
}

#[tokio::test]
async fn chained_launcher_aliases_need_one_click_and_reset_restores_both_links() {
    // The chain ends outside the launcher directory, or at another launcher in it.
    for end in ["../../elsewhere/t3.desktop", "z-t3.desktop"] {
        let home = home(true, true);
        let original = format!("{T3_V1}X-Electron=true\n");
        let last = home.user_app_path(end);
        fs::create_dir_all(home.user_app_path("")).unwrap();
        fs::create_dir_all(last.parent().unwrap()).unwrap();
        fs::write(&last, &original).unwrap();
        let links = [
            ("t3code.desktop", "com.t3tools.T3Code.desktop"),
            ("com.t3tools.T3Code.desktop", end),
        ];
        for (link, target) in links {
            std::os::unix::fs::symlink(target, home.user_app_path(link)).unwrap();
        }
        let offer = home
            .setup
            .desktop_offers()
            .into_iter()
            .find(|app| app.name == "T3 Code")
            .unwrap();

        home.setup.enable_desktop(&offer).await.unwrap();
        assert!(
            home.setup
                .desktop_offers()
                .iter()
                .all(|app| app.name != "T3 Code"),
            "{end}"
        );

        home.setup
            .reset("accessibility", &mut Accept)
            .await
            .unwrap();
        for (link, target) in links {
            assert_eq!(
                fs::read_link(home.user_app_path(link)).unwrap(),
                Path::new(target),
                "{end}"
            );
        }
        assert_eq!(fs::read_to_string(&last).unwrap(), original, "{end}");
    }
}

const SLACK_DBUS: &str =
    "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack %U\nDBusActivatable=true\n";

async fn enabled_slack(home: &Home, original: &str) -> (PathBuf, String) {
    let path = home.write_user_app("slack.desktop", original);
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "slack.desktop")
        .unwrap();
    home.setup.enable_desktop(&offer).await.unwrap();
    let patched = fs::read_to_string(&path).unwrap();
    (path, patched)
}

#[tokio::test]
async fn reset_leaves_a_replaced_variable_after_a_path_update() {
    let home = home(true, true);
    let original = "[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 \"ACCESSIBILITY_ENABLED=0\" slack --force-renderer-accessibility %U\n";
    let (path, patched) = enabled_slack(&home, original).await;
    fs::write(&path, patched.replace(" slack ", " /opt/slack ")).unwrap();

    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn reset_names_dbus_activation_left_off_after_exec_and_tag_drift() {
    let home = home(true, true);
    let (path, patched) = enabled_slack(&home, SLACK_DBUS).await;
    let drifted = SLACK_DBUS.replace("DBusActivatable=true", "DBusActivatable=false");
    fs::write(&path, &drifted).unwrap();

    let output = assert_reset_keeps(&home, &path).await;
    assert!(
        output.contains("gram's record shows it changed true to false"),
        "{output}"
    );

    // A repair must not take the drifted file for the original. It brings back what
    // gram wrote, so reset can restore the real original.
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), patched);
    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), SLACK_DBUS);
}

#[tokio::test]
async fn reset_leaves_everything_when_the_written_record_is_damaged() {
    for unreadable in [false, true] {
        let home = home(true, true);
        let (path, patched) = enabled_slack(&home, SLACK_DBUS).await;
        let record = path.with_file_name("slack.desktop.gram-written");
        assert_eq!(fs::read_to_string(&record).unwrap(), patched);
        if unreadable {
            fs::remove_file(&record).unwrap();
            fs::create_dir(&record).unwrap();
        } else {
            let damaged = patched.replace("DBusActivatable=false", "DBusActivatable=unknown");
            fs::write(&record, damaged).unwrap();
        }

        let output = assert_reset_keeps(&home, &path).await;
        assert_eq!(
            output.contains("cannot read its record"),
            unreadable,
            "{output}"
        );
        assert!(record.exists());
    }
}

#[tokio::test]
async fn reset_leaves_a_later_dbus_change_to_a_launcher_without_a_record() {
    let home = home(true, true);
    let path = home.write_user_app("slack.desktop", SLACK_DBUS);
    fs::write(path.with_file_name("slack.desktop.gram-backup"), SLACK_DBUS).unwrap();
    // Released versions left DBusActivatable alone, so this false is someone else's.
    let current = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack --force-renderer-accessibility %U\nDBusActivatable=false\n";
    fs::write(&path, current).unwrap();

    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn reset_leaves_an_ambiguous_override_with_an_extra_argument() {
    let home = home(true, true);
    home.write_system_app(
        "slack.desktop",
        "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack -- %U\n",
    );
    let current = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack --force-renderer-accessibility -- --force-renderer-accessibility %U\n";
    let path = home.write_user_app("slack.desktop", current);

    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn reset_restores_the_first_released_slack_override_exactly() {
    let home = home(true, true);
    let original =
        "[Desktop Entry]\nName=Slack\nType=Application\nExec=slack \"--title=a  b\" %U\n";
    let path = home.write_user_app("slack.desktop", original);
    fs::write(path.with_file_name("slack.desktop.gram-backup"), original).unwrap();
    // The first writer split at every space, also inside quotes.
    fs::write(
        &path,
        "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack \"--title=a b\" --force-renderer-accessibility %U\n",
    )
    .unwrap();

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), original);
}

#[tokio::test]
async fn reset_removes_a_released_override_that_was_backed_up_as_its_own_original() {
    let home = home(true, true);
    home.write_system_app("slack.desktop", SYSTEM_SLACK);
    let old = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 /usr/bin/slack --force-renderer-accessibility %U\n";
    let path = home.write_user_app("slack.desktop", old);
    let backup = path.with_file_name("slack.desktop.gram-backup");
    fs::write(&backup, old).unwrap();

    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert!(!path.exists());
    assert!(!backup.exists());
}

#[tokio::test]
async fn reset_leaves_a_launcher_whose_saved_original_is_missing() {
    let home = home(true, true);
    let (path, _) = enabled_slack(&home, SLACK_DBUS).await;
    fs::remove_file(path.with_file_name("slack.desktop.gram-backup")).unwrap();

    let output = assert_reset_keeps(&home, &path).await;
    assert!(
        output.contains("saved copy of the original is missing"),
        "{output}"
    );
}

#[tokio::test]
async fn reset_keeps_the_saved_files_of_a_deleted_override() {
    let home = home(true, true);
    let (path, _) = enabled_slack(&home, SLACK_DBUS).await;
    fs::remove_file(&path).unwrap();
    let before = launcher_files(&path);

    let output = reset_output(&home).await;
    assert_eq!(launcher_files(&path), before);
    assert!(output.contains("is gone"), "{output}");
}

#[tokio::test]
async fn a_symlink_swapped_in_after_setup_is_neither_followed_nor_written_through() {
    let home = home(true, true);
    let (path, patched) = enabled_slack(&home, SLACK_DBUS).await;
    // Another file with exactly the bytes gram wrote.
    let other = home._root.0.join("other.desktop");
    fs::write(&other, &patched).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();

    let output = assert_reset_keeps(&home, &path).await;
    assert!(output.contains("symlink"), "{output}");
    assert_eq!(fs::read_link(&path).unwrap(), other);
    assert_eq!(fs::read_to_string(&other).unwrap(), patched);

    // A repair of a link to a file that still has settings refuses.
    let partial = patched.replace(" --force-renderer-accessibility", "");
    fs::write(&other, &partial).unwrap();
    let before = launcher_files(&path);
    let error = home
        .setup
        .fix("accessibility", &mut Accept)
        .await
        .unwrap_err();
    assert!(error.contains("symlink"), "{error}");
    assert_eq!(launcher_files(&path), before);
    assert_eq!(fs::read_to_string(&other).unwrap(), partial);

    // A link to a clean file becomes the saved original, and reset puts the link back.
    fs::write(&other, SLACK_DBUS).unwrap();
    home.setup.fix("accessibility", &mut Accept).await.unwrap();
    assert!(!path.is_symlink());
    assert_eq!(fs::read_to_string(&other).unwrap(), SLACK_DBUS);
    home.setup
        .reset("accessibility", &mut Accept)
        .await
        .unwrap();
    assert_eq!(fs::read_link(&path).unwrap(), other);
    assert_eq!(fs::read_to_string(&other).unwrap(), SLACK_DBUS);
}

#[tokio::test]
async fn reset_never_deletes_a_launcher_whose_saved_symlink_or_kind_is_lost() {
    for lost in ["gram-backup", "gram-kind"] {
        let home = home(true, true);
        let target = home._root.0.join("mine.desktop");
        fs::write(&target, SLACK_DBUS).unwrap();
        let path = home.user_app_path("slack.desktop");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        home.setup.fix("accessibility", &mut Accept).await.unwrap();
        let kind = path.with_file_name("slack.desktop.gram-kind");
        assert_eq!(fs::read_to_string(kind).unwrap(), "symlink");
        fs::remove_file(path.with_file_name(format!("slack.desktop.{lost}"))).unwrap();

        assert_reset_keeps(&home, &path).await;
        assert!(path.is_file(), "{lost}");
        assert!(path.with_file_name("slack.desktop.gram-source").is_file());
    }
}

#[tokio::test]
async fn the_released_writers_are_matched_by_their_own_output_and_launchers() {
    // Already disabled variable and present flag: the writer added only its tag.
    let original = "[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=0 slack --force-renderer-accessibility %U\n";
    let written = format!("# gram\n{original}");
    // A launcher outside the released list gets no match for the same shape.
    for (file, restored) in [("slack.desktop", true), ("acme-electron.desktop", false)] {
        let home = home(true, true);
        let path = home.write_user_app(file, &written);
        fs::write(path.with_file_name(format!("{file}.gram-backup")), original).unwrap();
        if restored {
            home.setup
                .reset("accessibility", &mut Accept)
                .await
                .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
        } else {
            assert_reset_keeps(&home, &path).await;
        }
    }
    // Nor does a hidden launcher, which the second released writer never touched.
    let home = home(true, true);
    let hidden = SYSTEM_SLACK.replace("Name=Slack", "Name=Slack\nHidden=true");
    home.write_system_app("discord.desktop", &hidden);
    let current = format!("# gram\n{hidden}").replace(
        "Exec=/usr/bin/slack %U",
        "Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/slack --force-renderer-accessibility %U",
    );
    let path = home.write_user_app("discord.desktop", &current);
    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn repairing_a_changed_launcher_without_saved_files_creates_no_original() {
    let home = home(true, true);
    // An older override that was edited since, with the flag gone.
    let changed = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack --mine %U\n";
    let path = home.write_user_app("slack.desktop", changed);
    let offer = home
        .setup
        .desktop_offers()
        .into_iter()
        .find(|app| app.id == "slack.desktop")
        .unwrap();
    assert!(
        offer.changes[0].preview.contains("leaves its saved files"),
        "{offer:?}"
    );

    home.setup.enable_desktop(&offer).await.unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("--force-renderer-accessibility")
    );
    assert_eq!(launcher_files(&path)[1..], [None, None, None, None]);
    assert_reset_keeps(&home, &path).await;
}

#[tokio::test]
async fn a_plan_that_changes_while_it_is_shown_is_asked_again() {
    let home = home(true, true);
    let (path, patched) = enabled_slack(&home, SLACK_DBUS).await;
    // A clean update: the plan is to save it as the new original.
    let update = SLACK_DBUS.replace("Name=Slack", "Name=Slack 2");
    fs::write(&path, &update).unwrap();
    let saved = launcher_files(&path)[1..].to_vec();
    let drifted = patched.replace(" --force-renderer-accessibility", "");

    let asked = Mutex::new(Vec::new());
    let mut consent = |change: PlannedChange| {
        if change.path.as_deref() != Some(path.as_path()) {
            return true;
        }
        let mut asked = asked.lock().unwrap();
        asked.push(change.preview);
        if asked.len() == 1 {
            // The launcher changes while the first question is open.
            fs::write(&path, &drifted).unwrap();
            true
        } else {
            false
        }
    };
    home.setup.fix("accessibility", &mut consent).await.unwrap();

    let asked = asked.into_inner().unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].contains("replaces its saved copy"), "{asked:?}");
    assert!(asked[1].contains("leaves its saved files"), "{asked:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), drifted);
    assert_eq!(launcher_files(&path)[1..], saved);
}

#[tokio::test]
async fn the_notice_claims_a_dbus_change_only_from_grams_record() {
    let home = home(true, true);
    let path = home.write_user_app("slack.desktop", SLACK_DBUS);
    fs::write(path.with_file_name("slack.desktop.gram-backup"), SLACK_DBUS).unwrap();
    // No record, so nothing shows that gram wrote this false.
    let current = "# gram\n[Desktop Entry]\nName=Slack\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 slack --force-renderer-accessibility %U\nDBusActivatable=false\n";
    fs::write(&path, current).unwrap();

    let output = assert_reset_keeps(&home, &path).await;
    assert!(!output.contains("changed true to false"), "{output}");
    for expected in [
        "DBusActivatable",
        "compare before you edit",
        "slack.desktop.gram-backup",
    ] {
        assert!(output.contains(expected), "{expected}: {output}");
    }
}

#[tokio::test]
async fn reset_keeps_a_password_manager_override_without_a_gram_record() {
    let home = home(true, true);
    let original = "[Desktop Entry]\nName=1Password\nType=Application\nExec=1password %U\n";
    // The shape gram writes, but no released version wrote this app.
    let user = home.write_user_app(
        "1password.desktop",
        "# gram\n[Desktop Entry]\nName=1Password\nType=Application\nExec=env ACCESSIBILITY_ENABLED=1 1password --force-renderer-accessibility %U\n",
    );
    fs::write(
        user.with_file_name("1password.desktop.gram-backup"),
        original,
    )
    .unwrap();

    assert_reset_keeps(&home, &user).await;
}

#[tokio::test]
async fn system_install_satisfies_input_method_and_binds_keys_to_system_binary() {
    let mut home = home_with(HostOptions {
        omarchy: true,
        library: false,
        release_addon: true,
        release_after_reload: false,
    });
    let sys_root = home._root.0.join("usr");
    let sys_bin = sys_root.join("bin/gram");
    let sys_addon_so = sys_root.join("lib/fcitx5/libgramaddon.so");
    let sys_addon_conf = sys_root.join("share/fcitx5/addon/gram.conf");
    fs::create_dir_all(sys_bin.parent().unwrap()).unwrap();
    fs::create_dir_all(sys_addon_so.parent().unwrap()).unwrap();
    fs::create_dir_all(sys_addon_conf.parent().unwrap()).unwrap();
    fs::write(&sys_bin, b"bin").unwrap();
    fs::write(&sys_addon_so, b"addon").unwrap();
    fs::write(
        &sys_addon_conf,
        include_str!("../../../data/gram-addon.conf.in").replace("@LIBRARY@", "libgramaddon"),
    )
    .unwrap();

    home.setup = home.setup.with_system_install(SystemInstall {
        root: sys_root.join("lib/gram"),
        binary: sys_bin.clone(),
        addon_library: sys_addon_so.with_extension(""),
        addon_conf: sys_addon_conf,
    });
    assert_eq!(
        home.setup.install_path_display(),
        sys_root.join("lib/gram").display().to_string()
    );

    // Fix input-method: system gram.conf is already valid, so no user override is written.
    home.setup
        .fix("input-method", &mut Accept)
        .await
        .expect("input-method fix succeeds for system install");
    assert!(
        !home.data.join("fcitx5/addon/gram.conf").exists(),
        "system descriptor already satisfies fcitx5; Setup must not shadow it"
    );
    assert_eq!(
        home.setup.check("input-method").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );

    // Fix keys: Hyprland gram.lua binds shortcuts to the system binary, not missing versions/current.
    home.setup
        .fix("keys", &mut Accept)
        .await
        .expect("keys fix succeeds for system install");
    let lua = fs::read_to_string(home.config.join("hypr/gram.lua")).unwrap();
    assert!(
        lua.contains(&sys_bin.display().to_string()),
        "hypr/gram.lua must point at the system binary:\n{lua}"
    );
    assert!(
        !lua.contains("versions/current"),
        "hypr/gram.lua must not point at a missing per-user versions/current path:\n{lua}"
    );
    assert_eq!(
        home.setup.check("keys").await.unwrap(),
        SetupStatus::Ready { warning: None }
    );
}

#[tokio::test]
async fn reset_stops_daemon_on_system_install_without_user_unit() {
    let mut home = home_with(HostOptions {
        omarchy: true,
        library: false,
        release_addon: true,
        release_after_reload: false,
    });
    let sys_root = home._root.0.join("usr");
    home.setup = home.setup.with_system_install(SystemInstall {
        root: sys_root.join("lib/gram"),
        binary: sys_root.join("bin/gram"),
        addon_library: sys_root.join("lib/fcitx5/libgramaddon"),
        addon_conf: sys_root.join("share/fcitx5/addon/gram.conf"),
    });
    // System install has no user `~/.config/systemd/user/gram.service`, only the enabled wants link.
    let wants = home
        .config
        .join("systemd/user/graphical-session.target.wants/gram.service");
    fs::create_dir_all(wants.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("/usr/lib/systemd/user/gram.service", &wants).unwrap();

    home.setup
        .reset("input-method", &mut Accept)
        .await
        .expect("reset succeeds on system install");
    let log = events_after(&home);
    assert!(
        log.iter().any(|event| event == "stop-daemon"),
        "reset must stop gram.service on a system install: {log:?}"
    );
    assert!(!wants.exists(), "wants link should be removed");
}

fn events_after(home: &Home) -> Vec<String> {
    home.state.log.lock().unwrap().clone()
}

fn snapshot(root: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    walk(root, root, &mut found);
    found.sort();
    found
}

fn walk(root: &Path, directory: &Path, found: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&path).unwrap_or_default();
            found.push((relative, format!("link:{}", target.display())));
        } else if meta.is_dir() {
            found.push((relative, "dir".into()));
            walk(root, &path, found);
        } else {
            let bytes = fs::read(&path).unwrap_or_default();
            found.push((relative, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
}
