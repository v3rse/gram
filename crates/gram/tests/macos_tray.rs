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
    use tokio::runtime::{Builder, Runtime};
    use tokio::sync::{mpsc, oneshot, watch};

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

        async fn open_feedback(&self) -> bool {
            self.record("feedback");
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
        println!("running 2 tests");
        let mtm = MainThreadMarker::new().expect("a harness = false test runs on the main thread");
        let _app = NSApplication::sharedApplication(mtm);
        let runtime = Runtime::new().expect("tokio runtime");

        states_menu_and_teardown(mtm, &runtime);
        println!("test macos_status_item_states_menu_and_teardown ... ok");
        late_startup_and_shutdown(mtm, &runtime);
        println!("test macos_status_item_late_startup_and_shutdown ... ok");
        println!("test result: ok. 2 passed; 0 failed; 0 ignored");
    }

    fn states_menu_and_teardown(mtm: MainThreadMarker, runtime: &Runtime) {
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
        let tray_task = runtime.spawn(tray::serve(state_rx, daemon, || {}));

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
        assert_eq!(active.menu_items.len(), 6);
        assert!(active.menu_items[4].is_separator);
        active.menu_items.remove(4);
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
                    title: "Send Feedback".into(),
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

        assert!(activate_menu_item(mtm, 3));
        assert_eq!(recv_call(&mut seen), "feedback");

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
        assert!(activate_menu_item(mtm, 5));
        assert_eq!(recv_call(&mut seen), "quit");

        drop(control_server);
        assert!(!socket_path.exists());

        drop(state_tx);
        runtime.block_on(tray_task).unwrap().unwrap();
        pump_until(|| inspect_active_item(mtm).is_none().then_some(()));
    }

    fn late_startup_and_shutdown(mtm: MainThreadMarker, runtime: &Runtime) {
        let (daemon, mut seen, _) = FakeDaemon::new();
        let (_state_tx, state_rx) = watch::channel(TrayState::default());

        // Do not turn the AppKit loop until the worker reaches the real startup timeout.
        // Tokio advances its paused clock when it has nothing else to run.
        let delayed_state = state_rx.clone();
        let delayed_daemon = daemon.clone();
        std::thread::spawn(move || {
            let clock = Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .unwrap();
            let error = clock
                .block_on(tray::serve(delayed_state, delayed_daemon, || {
                    panic!("timed-out tray reported startup");
                }))
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Timed out initializing macOS menu bar item"
            );
        })
        .join()
        .unwrap();
        assert_drained_and_removed(mtm, runtime);

        // Poll once to queue creation, then leave the reply unread. Shut down while the
        // native item exists but the worker still has not acquired its handle.
        let (queued, pending) = oneshot::channel();
        let pending_state = state_rx.clone();
        let pending_daemon = daemon.clone();
        let startup = runtime.spawn(async move {
            let tray = tray::serve(pending_state, pending_daemon, || {
                panic!("cancelled tray reported startup");
            });
            tokio::pin!(tray);
            std::future::poll_fn(|cx| {
                assert!(tray.as_mut().poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            queued.send(()).unwrap();
            std::future::pending::<()>().await;
            tray.await
        });
        runtime
            .block_on(async { tokio::time::timeout(TIMEOUT, pending).await })
            .unwrap()
            .unwrap();
        wait_snapshot(mtm, |snapshot| snapshot.visible);
        startup.abort();
        assert!(runtime.block_on(startup).unwrap_err().is_cancelled());
        assert_drained_and_removed(mtm, runtime);
        assert!(!activate_menu_item(mtm, 0));
        assert_eq!(seen.try_recv(), Err(mpsc::error::TryRecvError::Empty));

        // Starting fresh creates one item and one call for one action.
        let (ready, started) = oneshot::channel();
        let restart_daemon = daemon.clone();
        let restart = runtime.spawn(async move {
            tray::serve(state_rx, restart_daemon, || ready.send(()).unwrap())
                .await
                .unwrap();
        });
        wait_snapshot(mtm, |snapshot| snapshot.visible);
        runtime
            .block_on(async { tokio::time::timeout(TIMEOUT, started).await })
            .unwrap()
            .unwrap();
        assert!(activate_menu_item(mtm, 0));
        assert_eq!(recv_call(&mut seen), "settings");
        // The next action passes through the same queue, after any duplicate Settings call.
        assert!(activate_menu_item(mtm, 5));
        assert_eq!(recv_call(&mut seen), "quit");
        let stop = runtime.spawn(tray::stop(restart));
        pump_until(|| stop.is_finished().then_some(()));
        runtime.block_on(stop).unwrap();
        assert!(inspect_active_item(mtm).is_none());
        assert_eq!(seen.try_recv(), Err(mpsc::error::TryRecvError::Empty));
    }

    fn assert_drained_and_removed(mtm: MainThreadMarker, runtime: &Runtime) {
        let removals = runtime.spawn(gram_macos::status_item::wait_for_removals());
        pump_until(|| removals.is_finished().then_some(()));
        assert!(
            runtime.block_on(removals).unwrap(),
            "main queue did not drain"
        );
        assert!(inspect_active_item(mtm).is_none(), "late menu bar item");
    }
}
