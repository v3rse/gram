//! Keeps the Setup page in step with `gram doctor`, and applies a fix only after the page
//! has shown the change and the user has allowed it.
//!
//! Checks run at startup, before Settings opens, and while it is visible.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::SyncSender,
    },
    time::Duration,
};

use futures::{
    StreamExt,
    channel::mpsc::{UnboundedReceiver, UnboundedSender},
};
use gram_core::{DesktopSetupApp, Hotkeys, SetupGuide, SetupMode, compose, run_setup};
use gram_linux::{
    Accept, ChangeKind, Consent, Decline, OmarchySetup, PlannedChange, SetupAdapter, SetupHost,
};
use gram_shell::{SettingsInfo, SetupAction, Shell, ShownChange};
use tokio::{sync::oneshot, task::JoinHandle};

use crate::keys;

type PromptReply = Option<(u64, SyncSender<bool>)>;
type ConsentSlot = Arc<Mutex<PromptReply>>;

/// Prompt numbers never repeat, so a click drawn for an earlier prompt cannot
/// approve the next one, including the first prompt of a later fix.
static NEXT_PROMPT: AtomicU64 = AtomicU64::new(1);

struct PageConsent {
    view: Arc<Mutex<SettingsInfo>>,
    slot: ConsentSlot,
}

impl Consent for PageConsent {
    fn approve(&mut self, change: PlannedChange) -> bool {
        let needs_yes = change.kind != ChangeKind::Own;
        let seq = NEXT_PROMPT.fetch_add(1, Ordering::Relaxed);
        let reply = needs_yes.then(|| {
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            *self.slot.lock().unwrap() = Some((seq, sender));
            receiver
        });
        {
            let mut info = self.view.lock().unwrap();
            info.setup_changes.push(ShownChange {
                path: change.path.as_ref().map(|path| path.display().to_string()),
                preview: change.preview,
                needs_yes,
                seq,
            });
            Shell::publish_settings(info.clone());
        }
        let Some(receiver) = reply else {
            return true;
        };
        let allowed = receiver
            .recv_timeout(Duration::from_secs(5 * 60))
            .unwrap_or(false);
        {
            let mut info = self.view.lock().unwrap();
            if let Some(last) = info.setup_changes.last_mut() {
                last.needs_yes = false;
            }
            Shell::publish_settings(info.clone());
        }
        *self.slot.lock().unwrap() = None;
        allowed
    }
}

struct Session<H: SetupHost> {
    engine: Arc<OmarchySetup<H>>,
    guide: SetupGuide,
    view: Arc<Mutex<SettingsInfo>>,
    slot: ConsentSlot,
    /// The Settings window is on screen. Polling stays off while it is closed.
    open: bool,
}

impl<H: SetupHost + 'static> Session<H> {
    async fn refresh(&mut self) {
        // One window-list read covers the Restarts step and the list under it.
        let _ = self.engine.load_restarts().await;
        let report = match run_setup(
            &SetupAdapter::sharing(Arc::clone(&self.engine), Decline),
            SetupMode::Check,
        )
        .await
        {
            Ok(report) => report,
            Err(_) => {
                self.engine.clear_listed_restarts();
                return;
            }
        };
        let restarts = self.engine.restart_list().await;
        self.engine.clear_listed_restarts();
        let setup = compose(&self.guide, &report, restarts);
        let engine = Arc::clone(&self.engine);
        let offers = tokio::task::spawn_blocking(move || engine.desktop_offers())
            .await
            .unwrap_or_default();
        let bound = self.engine.bound_keys().await;
        let mut info = self.view.lock().unwrap();
        if let Ok(bound) = bound {
            info.keys = bound
                .into_iter()
                .map(|key| keys::info(key.trigger, &key.configured, key.live))
                .collect();
        }
        info.setup = setup;
        info.desktop_setup = offers;
        info.setup_changes.clear();
        Shell::publish_settings(info.clone());
    }

    async fn advance(&mut self) {
        let count = self.view.lock().unwrap().setup.steps.len();
        let was_complete = self.guide.completed();
        self.guide.advance(count);
        if self.guide.completed()
            && !was_complete
            && let Some(path) = crate::setup::complete_marker()
        {
            let _ = crate::setup::mark_setup_complete(&path);
        }
        self.refresh().await;
    }

    /// Show the guided steps again from the first one. Finishing them changes nothing else.
    async fn run_again(&mut self) {
        self.guide = SetupGuide::new(false);
        self.refresh().await;
    }

    async fn back(&mut self) {
        self.guide.back();
        self.refresh().await;
    }

    /// Rebind the shortcuts the General page showed. The click is the consent for gram's
    /// own key file and the Hyprland reload; nothing of the user's is edited.
    fn start_apply(&self, shown: Hotkeys) -> JoinHandle<()> {
        let engine = Arc::clone(&self.engine);
        let view = Arc::clone(&self.view);
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let result = engine.apply_hotkeys(&shown, &mut Accept).await;
                let mut info = view.lock().unwrap();
                info.hotkeys_error = result.err();
                Shell::publish_settings(info.clone());
            })
        })
    }

    fn start_fix(&self, id: String) -> JoinHandle<()> {
        let engine = Arc::clone(&self.engine);
        let view = Arc::clone(&self.view);
        let slot = Arc::clone(&self.slot);
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            handle.block_on(async move {
                let _ = engine.fix(&id, &mut PageConsent { view, slot }).await;
            })
        })
    }
    fn start_desktop_fix(&self, offer: DesktopSetupApp) -> JoinHandle<()> {
        let engine = Arc::clone(&self.engine);
        let view = Arc::clone(&self.view);
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let result = runtime.block_on(engine.enable_desktop(&offer)).map(|()| {
                format!(
                    "Quit {} completely, then open it again from its launcher.",
                    offer.name
                )
            });
            view.lock().unwrap().desktop_setup_result = Some(result);
        })
    }
}

pub enum Request {
    Open(oneshot::Sender<()>),
    Action(SetupAction),
}

const OPEN_TIMEOUT: Duration = Duration::from_millis(500);

pub async fn prepare_open(actions: Option<&UnboundedSender<Request>>) {
    if let Some(actions) = actions {
        let (ready, result) = oneshot::channel();
        if actions.unbounded_send(Request::Open(ready)).is_ok() {
            let _ = tokio::time::timeout(OPEN_TIMEOUT, result).await;
        }
    }
}

pub async fn serve<H: SetupHost + 'static>(
    engine: Arc<OmarchySetup<H>>,
    mut actions: UnboundedReceiver<Request>,
    view: Arc<Mutex<SettingsInfo>>,
    slot: ConsentSlot,
) {
    let completed = crate::setup::complete_marker()
        .as_deref()
        .is_some_and(crate::setup::setup_is_complete);
    let mut session = Session {
        engine,
        guide: SetupGuide::new(completed),
        view,
        slot,
        open: false,
    };
    session.refresh().await;
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(2),
        Duration::from_secs(2),
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut fix: Option<JoinHandle<()>> = None;
    loop {
        tokio::select! {
            _ = tick.tick(), if session.open && fix.is_none() => session.refresh().await,
            _ = async { if let Some(task) = &mut fix { let _ = task.await; } }, if fix.is_some() => {
                fix = None;
                tick.reset();
                session.refresh().await;
            }
            request = actions.next() => {
                let Some(request) = request else { break };
                match request {
                    Request::Open(ready) => {
                        // Leave an active consent prompt up when Settings is reopened.
                        if fix.is_none() {
                            session.refresh().await;
                        }
                        let _ = ready.send(());
                    }
                    Request::Action(SetupAction::Visible(true)) => {
                        session.open = true;
                        tick.reset();
                    }
                    Request::Action(SetupAction::Visible(false)) => {
                        session.open = false;
                        session.view.lock().unwrap().desktop_setup_result = None;
                    }
                    Request::Action(SetupAction::Advance) if fix.is_none() => session.advance().await,
                    Request::Action(SetupAction::Back) if fix.is_none() => session.back().await,
                    Request::Action(SetupAction::RunAgain) if fix.is_none() => {
                        session.run_again().await
                    }
                    Request::Action(SetupAction::Fix(id)) if fix.is_none() => {
                        fix = Some(session.start_fix(id));
                    }
                    Request::Action(SetupAction::EnableTextAccess(offer)) if fix.is_none() => {
                        fix = Some(session.start_desktop_fix(offer));
                    }
                    Request::Action(SetupAction::ApplyHotkeys(shown)) if fix.is_none() => {
                        fix = Some(session.start_apply(shown));
                    }
                    Request::Action(_) => {}
                }
            }
        }
    }
}

/// Answer the prompt with this sequence. A click for a prompt that is no longer showing does nothing.
pub fn answer(slot: &Mutex<PromptReply>, seq: u64, allowed: bool) {
    let mut waiting = slot.lock().unwrap();
    let matches = waiting.as_ref().is_some_and(|(pending, _)| *pending == seq);
    if matches && let Some((_, sender)) = waiting.take() {
        let _ = sender.send(allowed);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use futures::channel::mpsc;
    use gram_core::AppRestart;
    use gram_linux::{LiveBind, OmarchySetup, SetupDirs, SetupHost};
    use gram_shell::{SettingsInfo, SetupAction};

    use super::*;

    struct QuietHost {
        calls: Arc<AtomicUsize>,
        delay: Duration,
    }

    impl SetupHost for QuietHost {
        async fn accessibility_enabled(&self) -> Result<bool, String> {
            Ok(false)
        }
        async fn enable_accessibility(&self) -> Result<(), String> {
            Ok(())
        }
        async fn addon_version(&self) -> Option<String> {
            None
        }
        async fn restart_input_method(&self) -> Result<(), String> {
            Ok(())
        }
        async fn reload_keys(&self) -> Result<(), String> {
            Ok(())
        }
        async fn daemon_reload(&self) -> Result<(), String> {
            Ok(())
        }
        async fn live_binds(&self) -> Result<Vec<LiveBind>, String> {
            Ok(Vec::new())
        }
        async fn apply_session_environment(&self) -> Result<(), String> {
            Ok(())
        }
        async fn clear_session_environment(&self) -> Result<(), String> {
            Ok(())
        }
        async fn stop_daemon(&self) -> Result<(), String> {
            Ok(())
        }
        async fn restart_apps(&self, _: Vec<String>) -> Result<Vec<AppRestart>, String> {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok(Vec::new())
        }
    }

    fn engine(calls: Arc<AtomicUsize>) -> Arc<OmarchySetup<QuietHost>> {
        engine_with_delay(calls, Duration::ZERO)
    }

    fn engine_with_delay(calls: Arc<AtomicUsize>, delay: Duration) -> Arc<OmarchySetup<QuietHost>> {
        let root = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let root = root.join(format!("gram-setup-ui-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        Arc::new(OmarchySetup::new(
            SetupDirs {
                home: root.join("home"),
                config: root.join("config"),
                data: root.join("data"),
                system_applications: root.join("applications"),
                omarchy: root.join("missing-omarchy"),
            },
            QuietHost { calls, delay },
        ))
    }

    #[test]
    fn a_consent_answer_for_another_prompt_is_ignored() {
        let view = Arc::new(Mutex::new(SettingsInfo::default()));
        let slot = Arc::new(Mutex::new(None));
        let view2 = Arc::clone(&view);
        let slot2 = Arc::clone(&slot);
        let worker = std::thread::spawn(move || {
            let mut consent = PageConsent {
                view: view2,
                slot: slot2,
            };
            consent.approve(PlannedChange {
                path: None,
                preview: "Apply the session environment.".into(),
                kind: ChangeKind::Session,
            })
        });
        let seq = loop {
            if let Some(prompt) = view.lock().unwrap().setup_changes.last() {
                assert!(prompt.needs_yes);
                break prompt.seq;
            }
            if worker.is_finished() {
                panic!("the prompt ended before a click");
            }
            std::thread::yield_now();
        };
        answer(&slot, seq.wrapping_add(1), true);
        assert!(!worker.is_finished(), "a later prompt must not be approved");
        answer(&slot, seq, false);
        assert!(!worker.join().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn setup_checks_run_at_start_and_only_while_settings_is_open() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (actions, inbox) = mpsc::unbounded();
        let view = Arc::new(Mutex::new(SettingsInfo::default()));
        let task = tokio::spawn(serve(
            engine(Arc::clone(&calls)),
            inbox,
            Arc::clone(&view),
            Arc::new(Mutex::new(None)),
        ));
        wait_until(|| calls.load(Ordering::Relaxed) >= 1).await;
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "a closed Settings window does not poll"
        );

        // The window must have the new status before it chooses its opening page.
        view.lock().unwrap().setup.attention = false;
        prepare_open(Some(&actions)).await;
        assert!(view.lock().unwrap().setup.attention);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        actions
            .unbounded_send(Request::Action(SetupAction::Visible(true)))
            .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Wait for the whole refresh. It lists apps first and publishes last, and a
        // refresh still running would leave the next tick pending behind it.
        view.lock().unwrap().setup.attention = false;
        tokio::time::advance(Duration::from_secs(2)).await;
        wait_until(|| view.lock().unwrap().setup.attention).await;
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        actions
            .unbounded_send(Request::Action(SetupAction::Visible(false)))
            .unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        drop(actions);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn prepare_open_falls_through_after_a_short_timeout_when_refresh_stalls() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (actions, inbox) = mpsc::unbounded();
        let view = Arc::new(Mutex::new(SettingsInfo::default()));
        let task = tokio::spawn(serve(
            engine_with_delay(Arc::clone(&calls), Duration::from_secs(10)),
            inbox,
            view,
            Arc::new(Mutex::new(None)),
        ));
        let start = tokio::time::Instant::now();
        prepare_open(Some(&actions)).await;
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "prepare_open waited {:?} instead of falling through",
            start.elapsed()
        );
        task.abort();
    }

    #[tokio::test]
    async fn enabling_text_access_changes_the_launcher_and_asks_for_a_restart() {
        let root = tempfile::tempdir().unwrap();
        let applications = root.path().join("applications");
        std::fs::create_dir_all(&applications).unwrap();
        std::fs::write(
            applications.join("signal.desktop"),
            "[Desktop Entry]\nName=Signal\nType=Application\nExec=signal-desktop -- %u\n",
        )
        .unwrap();
        let engine = Arc::new(OmarchySetup::new(
            SetupDirs {
                home: root.path().join("home"),
                config: root.path().join("config"),
                data: root.path().join("data"),
                system_applications: applications,
                omarchy: root.path().join("missing-omarchy"),
            },
            QuietHost {
                calls: Arc::new(AtomicUsize::new(0)),
                delay: Duration::ZERO,
            },
        ));
        let offer = engine.desktop_offers().remove(0);
        let (actions, inbox) = mpsc::unbounded();
        let view = Arc::new(Mutex::new(SettingsInfo::default()));
        let task = tokio::spawn(serve(
            engine,
            inbox,
            Arc::clone(&view),
            Arc::new(Mutex::new(None)),
        ));

        actions
            .unbounded_send(Request::Action(SetupAction::EnableTextAccess(offer)))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            // The result is shown first, then a refresh drops the offer.
            while {
                let info = view.lock().unwrap();
                info.desktop_setup_result.is_none() || !info.desktop_setup.is_empty()
            } {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            view.lock().unwrap().desktop_setup_result,
            Some(Ok(
                "Quit Signal completely, then open it again from its launcher.".into()
            ))
        );
        let launcher =
            std::fs::read_to_string(root.path().join("data/applications/signal.desktop")).unwrap();
        assert!(
            launcher.contains("--force-renderer-accessibility"),
            "{launcher}"
        );

        drop(actions);
        task.await.unwrap();
    }

    async fn wait_until(mut ready: impl FnMut() -> bool) {
        for _ in 0..5000 {
            if ready() {
                return;
            }
            tokio::task::yield_now().await;
            // Launchers are read on another thread. This leaves a paused clock alone.
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the setup check did not finish");
    }
}
