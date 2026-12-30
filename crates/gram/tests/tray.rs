//! The tray: what each state shows, and the StatusNotifierItem on a private D-Bus session.

use gram::host::{
    control::ControlHandler,
    tray::{MenuEntry, TrayAction, TrayIcon, TrayState, perform},
};
use gram_core::CorrectionEngine;
use gram_shell::{RewriteChoice, SettingsInfo};

fn working() -> TrayState {
    TrayState {
        sounds: true,
        ..TrayState::default()
    }
}

fn labels(state: &TrayState) -> Vec<String> {
    state
        .menu()
        .into_iter()
        .map(|entry| match entry {
            MenuEntry::Item { label, .. } => label,
            MenuEntry::Check { label, checked, .. } => {
                format!("[{}] {label}", if checked { "x" } else { " " })
            }
            MenuEntry::Separator => "-".into(),
        })
        .collect()
}

#[test]
fn the_icon_says_active_muted_or_needs_setup() {
    let muted = TrayState {
        sounds: false,
        ..working()
    };
    let broken = TrayState {
        needs_setup: true,
        ..muted.clone()
    };

    assert_eq!(working().icon(), TrayIcon::Active);
    assert_eq!(working().summary(), "gram is active");
    assert_eq!(muted.icon(), TrayIcon::Muted);
    assert_eq!(muted.summary(), "gram is active, sounds muted");
    assert_eq!(broken.icon(), TrayIcon::NeedsSetup, "setup outranks muted");
    assert_eq!(broken.summary(), "gram needs setup");
    assert_eq!(working().icon().name(), "gram.tray-symbolic");
    assert_eq!(muted.icon().name(), "gram.tray-muted-symbolic");
    assert_eq!(broken.icon().name(), "gram.tray-needs-setup-symbolic");
}

/// Qt panels such as Quickshell look the name up with `QIcon::fromTheme`. On a miss, Qt drops
/// the last `-` part and tries again. A running panel can miss icons installed after it
/// started, so no step of that chain may reach another icon. `gram-symbolic` reached `gram`,
/// the opaque app icon, and the bar masked it into a solid square (#100).
#[test]
fn no_tray_icon_name_falls_back_to_another_icon() {
    let icons = [TrayIcon::Active, TrayIcon::Muted, TrayIcon::NeedsSetup];
    let names: Vec<&str> = icons.iter().map(|icon| icon.name()).collect();
    for name in &names {
        assert!(
            name.ends_with("-symbolic"),
            "{name}: panels recolour only -symbolic names"
        );
        let mut fallback = *name;
        while let Some(cut) = fallback.rfind('-') {
            fallback = &fallback[..cut];
            assert_ne!(
                fallback,
                gram_shell::APP_ICON_NAME,
                "{name} falls back to the app icon"
            );
            assert!(
                !names.contains(&fallback),
                "{name} falls back to {fallback}"
            );
        }
    }
}

#[test]
fn the_menu_follows_the_settings() {
    assert_eq!(
        labels(&working()),
        [
            "Open Settings",
            "[ ] Quiet hints",
            "Mute sounds",
            "Send Feedback",
            "-",
            "Quit gram"
        ]
    );
    assert_eq!(
        labels(&TrayState {
            needs_setup: true,
            sounds: false,
            always_on: true,
            always_on_sends_to: None,
        }),
        [
            "Open Settings (setup needed)",
            "[x] Quiet hints",
            "Unmute sounds",
            "Send Feedback",
            "-",
            "Quit gram"
        ]
    );
}

#[test]
fn the_tray_shows_what_settings_shows() {
    let mut info = SettingsInfo::default();
    assert_eq!(TrayState::from(&info), working());

    info.setup.attention = true;
    info.config.sounds = false;
    info.config.always_on = true;
    assert_eq!(
        TrayState::from(&info),
        TrayState {
            needs_setup: true,
            sounds: false,
            always_on: true,
            always_on_sends_to: None,
        }
    );
}

/// Settings warns about this beside its switch. The tray must not be a way around the warning.
#[test]
fn always_on_names_the_service_that_would_get_the_text() {
    let mut info = SettingsInfo::default();
    info.rewrite.provider = RewriteChoice::Anthropic;
    assert!(labels(&TrayState::from(&info)).contains(&"[ ] Quiet hints".into()));

    info.config.correction_engine = CorrectionEngine::Provider;
    assert_eq!(
        labels(&TrayState::from(&info))
            .contains(&"[ ] Quiet hints (sends text to Anthropic)".into()),
        !cfg!(feature = "local-only")
    );

    info.rewrite.provider = RewriteChoice::Local;
    assert!(labels(&TrayState::from(&info)).contains(&"[ ] Quiet hints".into()));
}

/// Records each request. `saves` is whether config.toml can be changed.
#[derive(Clone)]
struct Daemon {
    calls: futures::channel::mpsc::UnboundedSender<&'static str>,
    saves: bool,
}

impl Daemon {
    fn new(
        saves: bool,
    ) -> (
        Self,
        futures::channel::mpsc::UnboundedReceiver<&'static str>,
    ) {
        let (calls, seen) = futures::channel::mpsc::unbounded();
        (Self { calls, saves }, seen)
    }

    fn call(&self, name: &'static str) {
        self.calls.unbounded_send(name).unwrap();
    }
}

impl ControlHandler for Daemon {
    async fn fix(&self) -> (bool, String) {
        unreachable!("the tray never touches a field")
    }
    async fn review(&self) -> bool {
        unreachable!("the tray never touches a field")
    }
    async fn rewrite(&self) -> bool {
        unreachable!("the tray never touches a field")
    }
    async fn open_settings(&self) -> bool {
        self.call("settings");
        true
    }
    async fn open_feedback(&self) -> bool {
        self.call("feedback");
        true
    }
    async fn mute(&self) -> (bool, String) {
        self.call("mute");
        (self.saves, String::new())
    }
    async fn toggle_always_on(&self) -> (bool, String) {
        self.call("always-on");
        (self.saves, String::new())
    }
    async fn quit(&self) -> bool {
        self.call("quit");
        true
    }
}

#[test]
fn each_action_asks_the_daemon_and_a_failed_save_opens_settings() {
    let run = |action, saves| {
        let (daemon, mut seen) = Daemon::new(saves);
        futures::executor::block_on(perform(action, &daemon));
        drop(daemon);
        futures::executor::block_on_stream(&mut seen).collect::<Vec<_>>()
    };

    assert_eq!(run(TrayAction::OpenSettings, true), ["settings"]);
    assert_eq!(run(TrayAction::SendFeedback, true), ["feedback"]);
    assert_eq!(run(TrayAction::Quit, true), ["quit"]);
    assert_eq!(run(TrayAction::ToggleSounds, true), ["mute"]);
    assert_eq!(run(TrayAction::ToggleAlwaysOn, true), ["always-on"]);
    assert_eq!(run(TrayAction::ToggleSounds, false), ["mute", "settings"]);
    assert_eq!(
        run(TrayAction::ToggleAlwaysOn, false),
        ["always-on", "settings"]
    );
}

#[cfg(target_os = "linux")]
mod sni {
    use std::{
        collections::HashMap,
        fs,
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        time::Duration,
    };

    use futures::{StreamExt, channel::mpsc};
    use gram::host::tray;
    use tokio::{sync::watch, time::timeout};
    use zbus::{
        Connection, Proxy,
        zvariant::{OwnedValue, Value},
    };

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    struct PrivateBus {
        daemon: Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let config = scratch.path().join("bus.conf");
            fs::write(
                &config,
                "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            )
            .unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Self {
                daemon,
                address: address.trim().to_owned(),
            }
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    /// The tray finds its bus in the environment, which a test cannot change safely. So each
    /// check runs in its own process, which knows only the bus at `address`.
    fn run_on(address: &str, check: &str) {
        let runtime = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([&format!("sni::{check}"), "--exact", "--ignored"])
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("GRAM_TRAY_TEST_BUS", address)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Whether `run_on` started this process. `cargo test -- --ignored` must not reach the
    /// desktop's own bus.
    fn isolated() -> bool {
        std::env::var_os("GRAM_TRAY_TEST_BUS").is_some()
    }

    #[test]
    fn a_panel_shows_the_item_and_its_menu_reaches_the_daemon() {
        run_on(&PrivateBus::start().address, "panel_child");
    }

    #[test]
    fn the_tray_waits_for_a_panel_and_returns_after_the_panel_restarts() {
        run_on(&PrivateBus::start().address, "late_panel_child");
    }

    #[test]
    fn a_panel_that_never_answers_does_not_hold_up_the_daemon() {
        run_on(&PrivateBus::start().address, "stuck_panel_child");
    }

    #[test]
    fn no_session_bus_is_an_error_and_not_a_panic() {
        run_on("unix:path=/nonexistent/gram-test-bus", "no_bus_child");
    }

    /// A stand-in for the panel's StatusNotifierWatcher.
    struct Watcher {
        items: mpsc::UnboundedSender<String>,
        answers: bool,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        async fn register_status_notifier_item(&self, service: &str) {
            self.items.unbounded_send(service.into()).unwrap();
            if !self.answers {
                std::future::pending::<()>().await;
            }
        }

        #[zbus(property)]
        fn is_status_notifier_host_registered(&self) -> bool {
            true
        }
    }

    async fn panel(answers: bool) -> (Connection, mpsc::UnboundedReceiver<String>) {
        let (items, registered) = mpsc::unbounded();
        let connection = zbus::connection::Builder::session()
            .unwrap()
            .serve_at("/StatusNotifierWatcher", Watcher { items, answers })
            .unwrap()
            .name("org.kde.StatusNotifierWatcher")
            .unwrap()
            .build()
            .await
            .unwrap();
        (connection, registered)
    }

    async fn next<T>(stream: &mut mpsc::UnboundedReceiver<T>) -> T {
        timeout(LIMIT, stream.next()).await.unwrap().unwrap()
    }

    type Rows = Vec<(i32, HashMap<String, OwnedValue>)>;

    /// What a panel does when the user picks `label` in the menu.
    async fn choose(menu: &Proxy<'_>, label: &str) {
        let rows: Rows = menu
            .call("GetGroupProperties", &(Vec::<i32>::new(), vec!["label"]))
            .await
            .unwrap();
        let (id, _) = rows
            .iter()
            .find(|(_, row)| {
                row.get("label")
                    .is_some_and(|value| <&str>::try_from(value).is_ok_and(|text| text == label))
            })
            .unwrap_or_else(|| panic!("no {label} in {rows:?}"));
        let _: () = menu
            .call("Event", &(*id, "clicked", Value::from(0), 0u32))
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "run by a_panel_shows_the_item_and_its_menu_reaches_the_daemon"]
    async fn panel_child() {
        if !isolated() {
            return;
        }
        let (bus, mut registered) = panel(true).await;
        let (state, states) = watch::channel(working());
        let (daemon, mut calls) = Daemon::new(true);
        tokio::spawn(tray::serve(states, daemon));
        let name = next(&mut registered).await;

        // ksni announces an icon with its own signal, which a property cache does not see.
        let item = zbus::proxy::Builder::<Proxy>::new(&bus)
            .destination(name.clone())
            .unwrap()
            .path("/StatusNotifierItem")
            .unwrap()
            .interface("org.kde.StatusNotifierItem")
            .unwrap()
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
            .unwrap();
        let read = async |property: &str| item.get_property::<String>(property).await.unwrap();
        assert_eq!(read("Id").await, "gram");
        assert_eq!(read("Status").await, "Active");
        assert_eq!(read("IconName").await, TrayIcon::Active.name());

        let menu = Proxy::new(&bus, name, "/MenuBar", "com.canonical.dbusmenu")
            .await
            .unwrap();
        choose(&menu, "Mute sounds").await;
        assert_eq!(next(&mut calls).await, "mute");
        choose(&menu, "Quiet hints").await;
        assert_eq!(next(&mut calls).await, "always-on");
        choose(&menu, "Open Settings").await;
        assert_eq!(next(&mut calls).await, "settings");
        choose(&menu, "Send Feedback").await;
        assert_eq!(next(&mut calls).await, "feedback");
        // A left click on the icon.
        let _: () = item.call("Activate", &(0, 0)).await.unwrap();
        assert_eq!(next(&mut calls).await, "settings");

        let mut icons = item.receive_signal("NewIcon").await.unwrap();
        state.send_modify(|state| state.sounds = false);
        timeout(LIMIT, icons.next()).await.unwrap().unwrap();
        assert_eq!(read("IconName").await, TrayIcon::Muted.name());

        state.send_modify(|state| state.needs_setup = true);
        timeout(LIMIT, icons.next()).await.unwrap().unwrap();
        assert_eq!(read("IconName").await, TrayIcon::NeedsSetup.name());
        assert_eq!(read("AttentionIconName").await, TrayIcon::NeedsSetup.name());
        assert_eq!(read("Status").await, "NeedsAttention");

        choose(&menu, "Unmute sounds").await;
        assert_eq!(next(&mut calls).await, "mute");
        choose(&menu, "Open Settings (setup needed)").await;
        assert_eq!(next(&mut calls).await, "settings");
        choose(&menu, "Quit gram").await;
        assert_eq!(next(&mut calls).await, "quit");
    }

    #[tokio::test]
    #[ignore = "run by the_tray_waits_for_a_panel_and_returns_after_the_panel_restarts"]
    async fn late_panel_child() {
        if !isolated() {
            return;
        }
        let (_state, states) = watch::channel(working());
        let (daemon, _calls) = Daemon::new(true);
        let tray = tokio::spawn(tray::serve(states, daemon));
        // The item is on the bus although nothing shows it yet.
        let watching = zbus::Connection::session().await.unwrap();
        let bus = zbus::fdo::DBusProxy::new(&watching).await.unwrap();
        timeout(LIMIT, async {
            while !bus
                .list_names()
                .await
                .unwrap()
                .iter()
                .any(|name| name.starts_with("org.kde.StatusNotifierItem-"))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // ksni asks for the watcher, then listens for one to appear.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!tray.is_finished(), "no panel is not an error");

        for _ in 0..2 {
            let (panel, mut registered) = panel(true).await;
            assert!(
                next(&mut registered)
                    .await
                    .starts_with("org.kde.StatusNotifierItem-")
            );
            panel.close().await.unwrap();
        }
        assert!(!tray.is_finished());
    }

    #[tokio::test]
    #[ignore = "run by a_panel_that_never_answers_does_not_hold_up_the_daemon"]
    async fn stuck_panel_child() {
        if !isolated() {
            return;
        }
        let (_bus, mut registered) = panel(false).await;
        let (state, states) = watch::channel(working());
        let (daemon, _calls) = Daemon::new(true);
        let tray = tokio::spawn(tray::serve(states, daemon));
        next(&mut registered).await;

        // Publishing Settings never waits for the panel.
        state.send_modify(|state| state.sounds = false);
        assert!(!tray.is_finished());
        tray.abort();
        assert!(timeout(LIMIT, tray).await.unwrap().is_err());
    }

    #[tokio::test]
    #[ignore = "run by no_session_bus_is_an_error_and_not_a_panic"]
    async fn no_bus_child() {
        if !isolated() {
            return;
        }
        let (_state, states) = watch::channel(working());
        let (daemon, _calls) = Daemon::new(true);
        let result = timeout(LIMIT, tray::serve(states, daemon)).await.unwrap();
        assert!(result.is_err());
    }
}
