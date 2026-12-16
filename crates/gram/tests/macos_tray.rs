//! Live macOS `NSStatusItem` check on the AppKit main thread.
//!
//! Runs with `harness = false` so `main` owns the process's main thread and turns `CFRunLoop`
//! while `gram::host::tray::serve` runs on Tokio, mirroring `gram daemon`.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::{Duration, Instant},
    };

    use gram::host::{
        control::{self, ControlHandler},
        tray::{
            self, MenuItemSnapshot, StatusItemSnapshot, TrayState, activate_menu_item,
            inspect_active_item,
        },
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use tokio::sync::{mpsc, watch};

    const TIMEOUT: Duration = Duration::from_secs(5);

    #[derive(Clone)]
    struct FakeDaemon {
        calls: mpsc::UnboundedSender<&'static str>,
        saves: Arc<AtomicBool>,
    }

    impl FakeDaemon {
        fn new() -> (Self, mpsc::UnboundedReceiver<&'static str>, Arc<AtomicBool>) {
            let (calls, seen) = mpsc::unbounded_channel();
            let saves = Arc::new(AtomicBool::new(true));
            (
                Self {
                    calls,
                    saves: Arc::clone(&saves),
                },
                seen,
                saves,
            )
        }

        fn record(&self, call: &'static str) {
            self.calls.send(call).unwrap();
        }
    }

    impl ControlHandler for FakeDaemon {
        async fn fix(&self) -> (bool, String) {
            unreachable!("the menu bar item never triggers fix")
        }

        async fn review(&self) -> bool {
            unreachable!("the menu bar item never triggers review")
        }

        async fn rewrite(&self) -> bool {
            unreachable!("the menu bar item never triggers rewrite")
        }

        async fn open_settings(&self) -> bool {
            self.record("settings");
            true
        }

        async fn mute(&self) -> (bool, String) {
            self.record("mute");
            (self.saves.load(Ordering::Relaxed), String::new())
        }

        async fn toggle_always_on(&self) -> (bool, String) {
            self.record("always-on");
            (self.saves.load(Ordering::Relaxed), String::new())
        }

        async fn quit(&self) -> bool {
            self.record("quit");
            true
        }
    }

    fn pump_until<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(value) = check() {
                return value;
            }
            // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, 0.02, true);
        }
        check().expect("timed out waiting on main run loop")
    }

    fn recv_call(seen: &mut mpsc::UnboundedReceiver<&'static str>) -> &'static str {
        pump_until(|| seen.try_recv().ok())
    }

    fn wait_snapshot(
        mtm: MainThreadMarker,
        mut predicate: impl FnMut(&StatusItemSnapshot) -> bool,
    ) -> StatusItemSnapshot {
        pump_until(|| inspect_active_item(mtm).filter(|snapshot| predicate(snapshot)))
    }

    pub fn run() {
        println!("running 1 test");
        let mtm = MainThreadMarker::new().expect("a harness = false test runs on the main thread");
        let _app = NSApplication::sharedApplication(mtm);

        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        let (daemon, mut seen, saves) = FakeDaemon::new();

        // Keep HOME short for the 104-byte Unix socket path limit on macOS.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        let socket_dir = home.path().join("run");
        let socket_path = socket_dir.join("control.sock");
        let control_server = {
            let _guard = runtime.enter();
            control::serve(&socket_dir, daemon.clone()).expect("bind control socket")
        };
        assert!(socket_path.exists());

        let initial = TrayState {
            needs_setup: false,
            sounds: true,
            always_on: false,
            always_on_sends_to: None,
        };
        let (state_tx, state_rx) = watch::channel(initial);
        let tray_task = runtime.spawn(tray::serve(state_rx, daemon.clone()));

        let mut active = wait_snapshot(mtm, |_| true);
        assert!(active.visible);
        assert_eq!(active.tooltip.as_deref(), Some("gram is active"));
        assert!(active.image_is_template);
        assert_eq!(active.image_size, (16.0, 16.0));
        active.image_reps.sort_by_key(|rep| rep.0);
        assert_eq!(
            active.image_reps,
            vec![(16, 16, 16.0, 16.0), (32, 32, 16.0, 16.0)]
        );
        assert_eq!(
            active.image_accessibility_description.as_deref(),
            Some("gram is active")
        );
        assert_eq!(active.menu_items.len(), 5);
        assert!(active.menu_items[3].is_separator);
        active.menu_items.remove(3);
        assert_eq!(
            active.menu_items,
            vec![
                MenuItemSnapshot {
                    title: "Open Settings".into(),
                    is_separator: false,
                    checked: false,
                    enabled: true,
                    has_target_and_action: true,
                },
                MenuItemSnapshot {
                    title: "Quiet hints".into(),
                    is_separator: false,
                    checked: false,
                    enabled: true,
                    has_target_and_action: true,
                },
                MenuItemSnapshot {
                    title: "Mute sounds".into(),
                    is_separator: false,
                    checked: false,
                    enabled: true,
                    has_target_and_action: true,
                },
                MenuItemSnapshot {
                    title: "Quit gram".into(),
                    is_separator: false,
                    checked: false,
                    enabled: true,
                    has_target_and_action: true,
                },
            ]
        );

        assert!(activate_menu_item(mtm, 0));
        assert_eq!(recv_call(&mut seen), "settings");
        assert!(activate_menu_item(mtm, 1));
        assert_eq!(recv_call(&mut seen), "always-on");
        assert!(activate_menu_item(mtm, 2));
        assert_eq!(recv_call(&mut seen), "mute");

        // Muted state updates image, tooltip, and mute label.
        state_tx.send_modify(|state| state.sounds = false);
        let muted = wait_snapshot(mtm, |snapshot| {
            snapshot.tooltip.as_deref() == Some("gram is active, sounds muted")
        });
        assert!(muted.image_is_template);
        assert_eq!(
            muted.image_accessibility_description.as_deref(),
            Some("gram is active, sounds muted")
        );
        assert_eq!(muted.menu_items[2].title, "Unmute sounds");

        // Needs-setup + Always-on checked + remote provider warning.
        state_tx.send_modify(|state| {
            state.needs_setup = true;
            state.always_on = true;
            state.always_on_sends_to = Some("Anthropic");
        });
        let setup = wait_snapshot(mtm, |snapshot| {
            snapshot.tooltip.as_deref() == Some("gram needs setup")
        });
        assert!(setup.image_is_template);
        assert_eq!(
            setup.image_accessibility_description.as_deref(),
            Some("gram needs setup")
        );
        assert_eq!(setup.menu_items[0].title, "Open Settings (setup needed)");
        assert_eq!(
            setup.menu_items[1].title,
            "Quiet hints (sends text to Anthropic)"
        );
        assert!(setup.menu_items[1].checked);
        assert_eq!(setup.menu_items[2].title, "Unmute sounds");

        // Failed config save falls back to opening Settings, matching Linux.
        saves.store(false, Ordering::Relaxed);
        assert!(activate_menu_item(mtm, 1));
        assert_eq!(recv_call(&mut seen), "always-on");
        assert_eq!(recv_call(&mut seen), "settings");
        assert!(activate_menu_item(mtm, 2));
        assert_eq!(recv_call(&mut seen), "mute");
        assert_eq!(recv_call(&mut seen), "settings");

        // Quit dispatches cleanly and teardown removes both the status item and control socket.
        assert!(activate_menu_item(mtm, 4));
        assert_eq!(recv_call(&mut seen), "quit");

        drop(control_server);
        assert!(!socket_path.exists());

        drop(state_tx);
        runtime.block_on(tray_task).unwrap().unwrap();
        pump_until(|| inspect_active_item(mtm).is_none().then_some(()));

        let (_state_tx, state_rx) = watch::channel(TrayState {
            sounds: true,
            ..TrayState::default()
        });
        let tray_task = runtime.spawn(tray::serve(state_rx, daemon));
        wait_snapshot(mtm, |snapshot| snapshot.visible);
        tray_task.abort();
        assert!(runtime.block_on(tray_task).unwrap_err().is_cancelled());
        pump_until(|| inspect_active_item(mtm).is_none().then_some(()));

        println!("test macos_status_item_states_menu_and_teardown ... ok");
        println!("test result: ok. 1 passed; 0 failed; 0 ignored");
    }
}
