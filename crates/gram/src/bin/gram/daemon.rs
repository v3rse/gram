//! The daemon: it connects the core, the shell and the host, and serves control requests.
//! Nothing here is specific to one desktop; that is behind [`gram::host`].

use std::{
    env,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use futures::{StreamExt, channel::mpsc, future, stream};
use gram::{
    SystemClock, apps,
    config::{self, ConfigWatcher, SharedConfig, Update, WatchUpdate},
    daemon_log::DaemonLog,
    first_run,
    host::{
        Platform,
        control::ControlHandler,
        desktop::Desktop,
        paths,
        sounds::output as sound_output,
        tray::{self, TrayState},
    },
    keys,
    provider::{
        ConfiguredRewriter,
        local::{DownloadSnapshot, LocalProvider},
    },
    rewrite_page, sounds,
};
use gram_core::{
    Clock, Command, Core, Dictionary, Hotkeys, Notice, PlatformAdapter, SurfaceState, Trigger,
    TriggerRoute, UpdateReport,
    logline::{DiagnosticLog, EventCode, Field, Kind, Level, Outcome, Step},
};
use gram_shell::{KeyInfo, PracticeFixAnswer, SettingsInfo, SettingsSave};
use tokio::sync::{oneshot, watch};

#[cfg(debug_assertions)]
use crate::debug_corrector;
use crate::tone_memory;

#[cfg(test)]
#[path = "../../../../gram-spelling/tests/support/corpus_score.rs"]
mod corpus_score;
#[cfg(test)]
mod correction_benchmark;
#[cfg(test)]
#[path = "../../../../gram-spelling/tests/support/correction_score.rs"]
mod correction_score;
mod correctors;
mod sentence_cache;

use correctors::RoutedCorrector;

type FixReply = oneshot::Sender<(bool, String)>;

/// The core decides whether the next trigger replaces or joins the active Fix.
#[derive(Default)]
struct FixReplies {
    incoming: Option<FixReply>,
    comparing: Option<FixReply>,
    waiting: Vec<FixReply>,
}

impl FixReplies {
    fn route(&mut self, route: TriggerRoute<'_>) {
        if matches!(route, TriggerRoute::ComparingFix) {
            self.comparing = self.incoming.take();
            return;
        }
        if matches!(route, TriggerRoute::CancelFix) {
            if let Some(reply) = self.comparing.take() {
                let _ = reply.send((false, "Fix cancelled".into()));
            }
            return;
        }
        if matches!(route, TriggerRoute::New) {
            for reply in self.waiting.drain(..) {
                let _ = reply.send((false, "Fix cancelled".into()));
            }
        }
        self.waiting
            .extend(self.comparing.take().or_else(|| self.incoming.take()));
        if let TriggerRoute::RepeatFix(state) = route {
            self.answer(state);
        }
    }

    fn answer(&mut self, state: &SurfaceState) {
        if !self.waiting.is_empty()
            && let Some(outcome) = fix_outcome(state)
        {
            for reply in self.waiting.drain(..) {
                let _ = reply.send(outcome.clone());
            }
        }
    }
}

/// Offers the configured Fix shortcut to the open Settings window. Blocks briefly while
/// the window answers. [`PracticeFixAnswer::Drop`] does not run the desktop Fix.
type PracticeOffer = Arc<dyn Fn() -> PracticeFixAnswer + Send + Sync>;

enum Request {
    Fix(FixReply),
    Review,
    Rewrite,
    Shortcut(Trigger),
}

enum SettingsRequest {
    Open,
    Setup,
    Feedback,
}

#[derive(Clone)]
struct Gram {
    requests: mpsc::UnboundedSender<Request>,
    settings: mpsc::UnboundedSender<SettingsRequest>,
    quit: mpsc::UnboundedSender<()>,
    config_path: Option<PathBuf>,
    practice: Option<PracticeOffer>,
}

impl ControlHandler for Gram {
    async fn fix(&self) -> (bool, String) {
        // A focused local practice field answers with its result without a desktop read.
        if let Some(offer) = self.practice.clone() {
            match tokio::task::spawn_blocking(move || offer()).await {
                Ok(PracticeFixAnswer::Taken(ok, label)) => return (ok, label),
                Ok(PracticeFixAnswer::Drop) | Err(_) => return (false, "Fix cancelled".into()),
                Ok(PracticeFixAnswer::Forward) => {}
            }
        }
        let (reply, result) = oneshot::channel();
        if self.requests.unbounded_send(Request::Fix(reply)).is_err() {
            return (false, "Fix failed".into());
        }
        result
            .await
            .unwrap_or_else(|_| (false, "Fix failed".into()))
    }

    /// Open Review. It answers once the trigger is queued: Review runs until the user
    /// finishes it, so the command has no result to wait for.
    async fn review(&self) -> bool {
        self.requests.unbounded_send(Request::Review).is_ok()
    }

    async fn rewrite(&self) -> bool {
        self.requests.unbounded_send(Request::Rewrite).is_ok()
    }

    async fn open_settings(&self) -> bool {
        self.settings.unbounded_send(SettingsRequest::Open).is_ok()
    }

    async fn open_feedback(&self) -> bool {
        self.settings
            .unbounded_send(SettingsRequest::Feedback)
            .is_ok()
    }

    async fn open_setup(&self) -> bool {
        self.settings.unbounded_send(SettingsRequest::Setup).is_ok()
    }

    async fn doctor(&self) -> (bool, String) {
        gram::host::desktop::doctor_for_daemon().await
    }

    /// Flip sounds, as `gram mute` asks. The flip is one locked read and write of config.toml,
    /// the same lock Settings saves take, so no change is lost. The watcher then applies it.
    async fn mute(&self) -> (bool, String) {
        self.toggle(config::toggle_sounds, mute_message).await
    }

    /// Flip Always-on the same way, as the switch in Settings does.
    async fn toggle_always_on(&self) -> (bool, String) {
        self.toggle(config::toggle_always_on, |on| {
            if on { "Always-on on" } else { "Always-on off" }
        })
        .await
    }

    async fn quit(&self) -> bool {
        self.quit.unbounded_send(()).is_ok()
    }
}

impl Gram {
    async fn toggle(
        &self,
        flip: fn(&Path) -> Result<bool, config::ConfigError>,
        message: fn(bool) -> &'static str,
    ) -> (bool, String) {
        let Some(path) = self.config_path.clone() else {
            return (false, "Cannot find config.toml".into());
        };
        match tokio::task::spawn_blocking(move || flip(&path)).await {
            Ok(Ok(on)) => (true, message(on).into()),
            Ok(Err(error)) => (false, error.to_string()),
            Err(_) => (false, "Cannot change config.toml".into()),
        }
    }
}

pub fn mute_message(sounds_on: bool) -> &'static str {
    if sounds_on {
        "Sounds on"
    } else {
        "Sounds muted"
    }
}

fn fix_outcome(state: &SurfaceState) -> Option<(bool, String)> {
    Some(match state {
        SurfaceState::Busy { .. } | SurfaceState::Spelling { .. } => return None,
        // Applied after a Review also says how many were skipped.
        SurfaceState::Applied { .. } | SurfaceState::Peek { .. } => {
            (true, state.label()?.into_owned())
        }
        // Where gram cannot catch keys, `gram trigger fix` accepts a Review step.
        SurfaceState::Review { .. } => (true, state.label()?.into_owned()),
        SurfaceState::Notice {
            notice: Notice::NothingToFix | Notice::PartialCheck,
            ..
        } => (true, state.label()?.into_owned()),
        SurfaceState::Idle => (false, "Cannot access this field".into()),
        state => (
            false,
            state.label().unwrap_or("Fix failed".into()).into_owned(),
        ),
    })
}

/// A bundle launch can start the daemon or reach one that is already running.
fn open_settings_window(shell: &gram_shell::Shell, setup: bool) {
    if setup && first_run::start_intro() {
        shell.open_first_run();
        first_run::clear();
    } else {
        shell.open_settings(setup);
    }
}

async fn serve(
    shell: &gram_shell::Shell,
    log: &DiagnosticLog,
    open_setup: bool,
) -> Result<(), &'static str> {
    let desktop = Desktop::connect().await?;
    // The core owns one handle; the Privacy page's window picker uses the other.
    let platform = desktop.platform();
    // The key rows need the configured shortcuts before the watcher starts.
    let policy = platform.hotkey_policy();
    let configured = config::default_path()
        .and_then(|path| config::load(&path).ok())
        .unwrap_or_default();
    let view = Arc::new(Mutex::new(SettingsInfo {
        keys: key_rows(&desktop, &policy.resolve(&configured.hotkeys)).await,
        hotkey_policy: Some(policy),
        ..SettingsInfo::default()
    }));
    gram::feedback::register(shell, view.clone());
    let (tray_state, tray_states) = watch::channel(TrayState::default());
    shell.on_publish(Arc::new(move |info| {
        let next = TrayState::from(info);
        tray_state.send_if_modified(|shown| {
            let changed = *shown != next;
            *shown = next;
            changed
        });
    }));
    let dictionary = Dictionary::default();
    let practice_dictionary = dictionary.clone();
    let practice_runtime = tokio::runtime::Handle::current();
    shell.on_practice(Arc::new(move |text| {
        tokio::task::block_in_place(|| {
            practice_runtime.block_on(gram::spelling::fix_practice_text(
                &practice_dictionary,
                &SystemClock,
                text,
            ))
        })
    }));
    let spelling_dictionary = dictionary.clone();
    let spelling_runtime = tokio::runtime::Handle::current();
    shell.on_practice_spelling(Arc::new(move |text| {
        tokio::task::block_in_place(|| {
            spelling_runtime.block_on(gram::spelling::spell_practice_text(
                &spelling_dictionary,
                &SystemClock,
                text,
            ))
        })
    }));
    let setup_page = desktop.setup_page(shell, Arc::clone(&view));
    let local = LocalProvider::<SystemClock>::default_data_dir()
        .map(|data| LocalProvider::installed_under(data, paths::runtime_home(), SystemClock));
    let cache = rewrite_page::KeyCache::default();
    let shared_config = SharedConfig::default();
    let rewriter =
        ConfiguredRewriter::from_snapshot(shared_config.clone(), local).with_log(log.clone());
    #[cfg(not(feature = "local-only"))]
    let rewriter =
        rewriter.with_key_lookup(cache.lookup(Arc::clone(&platform), |name| env::var(name).ok()));
    let routed_corrector =
        RoutedCorrector::new(dictionary.clone(), shared_config.clone(), rewriter.clone());
    #[cfg(debug_assertions)]
    let corrector = debug_corrector::DebugCorrector::new(routed_corrector);
    #[cfg(not(debug_assertions))]
    let corrector = routed_corrector;
    let hint_dictionary = dictionary.clone();
    let hint_worker = Arc::new(tokio::sync::Semaphore::new(1));
    let endpoint = env::var("GRAM_TELEMETRY_ENDPOINT").ok();
    let telemetry = gram::telemetry::Telemetry::new(endpoint.as_deref());
    let recorder = telemetry.recorder();
    let mut core = Core::new(platform.clone(), corrector, SystemClock)
        .with_telemetry(recorder.clone())
        .with_spelling_corrector(gram::spelling::practice_corrector(&dictionary))
        .with_local_spelling(move |text| {
            let dictionary = hint_dictionary.clone();
            let worker = hint_worker.clone();
            Box::pin(async move {
                // Cancelling a hint doesn't stop synchronous Harper work. Skip a
                // busy worker so old snapshots can't queue up behind it.
                let Ok(permit) = worker.try_acquire_owned() else {
                    return Vec::new();
                };
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    tokio::runtime::Handle::current()
                        .block_on(gram::spelling::spell_practice_text(
                            &dictionary,
                            &SystemClock,
                            &text,
                        ))
                        .unwrap_or_default()
                })
                .await
                .unwrap_or_default()
            })
        })
        .with_rewriter(rewriter.clone())
        .with_log(log.clone());
    if gram::updates::self_update_allowed(env::current_exe().ok().as_deref())
        && let Some(key) = gram::updates::public_key()
        && let Some(data_dir) = gram::updates::data_home()
    {
        let url = env::var("GRAM_RELEASES_URL")
            .unwrap_or_else(|_| gram::updates::GITHUB_LATEST.to_owned());
        let incoming = data_dir.join("gram/incoming");
        if let Some(feed) = gram::updates::ReleaseClient::open(url, incoming) {
            let last_check = data_dir.join("gram/last-check");
            let restored =
                gram::updates::restored_check(&last_check, SystemTime::now(), SystemClock.now());
            core = core
                .with_updates(
                    env!("CARGO_PKG_VERSION"),
                    gram::updates::CURRENT_TARGET,
                    key,
                    feed,
                )
                .restore_update_check(restored);
            let record = last_check.clone();
            core.on_update_checked(move || {
                let _ = gram::updates::record_check(&record, SystemTime::now());
            });
            let view = view.clone();
            core.on_update(move |report| {
                let snapshot = {
                    let mut info = view.lock().unwrap();
                    info.available_update = match report {
                        UpdateReport::Available {
                            version,
                            sha256_hex,
                        } => Some(gram_shell::AvailableUpdate {
                            version,
                            sha256_hex,
                        }),
                        UpdateReport::Rejected | UpdateReport::None => None,
                    };
                    info.clone()
                };
                gram_shell::publish_settings(snapshot);
            });
        }
    }
    if let Some(path) = tone_memory::path() {
        let log = log.clone();
        core = core.with_tone_preference(tone_memory::load(&path), move |tone| {
            if tone_memory::save(&path, tone).is_err() {
                log.record(
                    Level::Warn,
                    EventCode::Error,
                    &[
                        Field::step(Step::ToneMemory),
                        Field::result(Outcome::Failed),
                    ],
                );
            }
        });
    }
    // The player runs on its own thread; the sink only queues, so sounds never delay a surface.
    let (sound_sink, silencer) = sounds::player(sound_output(log.clone()));
    core.set_sound_sink(sound_sink);
    // Muting drops the sounds still waiting, so none starts after the mute took effect.
    core.set_sound_silencer(move || silencer.silence());
    let (install_send, install_recv) = mpsc::unbounded();
    let (initial_config, config_changes) = config_updates(
        shell,
        view.clone(),
        dictionary,
        platform.clone(),
        rewriter.clone(),
        shared_config.clone(),
        cache,
        install_send,
        telemetry,
    );
    refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
    // Publish live local model download progress to Settings, log lifecycle events once for
    // both Settings-initiated and Rewrite-initiated downloads, and warm up once complete.
    let download_task = rewriter.subscribe_local_download().map(|mut download_rx| {
        let view = view.clone();
        let rewriter = rewriter.clone();
        let log = log.clone();
        tokio::spawn(async move {
            let mut last_percent: Option<u64> = None;
            use gram_core::telemetry::{Flow, Outcome as Status};
            let mut download = None;
            while download_rx.changed().await.is_ok() {
                let snapshot = *download_rx.borrow_and_update();
                if let DownloadSnapshot::Running(progress) = snapshot {
                    if download.is_none() {
                        download = Some(recorder.start(Flow::ModelDownload));
                        log.record(
                            Level::Info,
                            EventCode::Download,
                            &[Field::result(Outcome::Started)],
                        );
                    }
                    let percent = progress.done * 100 / progress.total.max(1);
                    if last_percent == Some(percent) && progress.done > 0 {
                        continue;
                    }
                    last_percent = Some(percent);
                } else {
                    last_percent = None;
                    if let Some(attempt) = download.take() {
                        match snapshot {
                            DownloadSnapshot::Done => attempt.finish(Status::Ok),
                            DownloadSnapshot::Failed(error) => {
                                attempt.failure(gram_core::SurfaceError::Download(error));
                                attempt.finish(if error == gram_core::DownloadError::Cancelled {
                                    Status::Cancelled
                                } else {
                                    Status::Error
                                });
                            }
                            _ => attempt.finish(Status::Cancelled),
                        }
                    }
                }
                {
                    let mut info = view.lock().unwrap();
                    rewrite_page::update_download(&mut info.rewrite, &rewriter);
                    gram_shell::publish_settings(info.clone());
                }
                match snapshot {
                    DownloadSnapshot::Done => {
                        log.record(
                            Level::Info,
                            EventCode::Download,
                            &[Field::result(Outcome::Ok)],
                        );
                        rewriter.warm_up_after_download().await;
                    }
                    DownloadSnapshot::Failed(error) => {
                        log.record(
                            Level::Error,
                            EventCode::Download,
                            &[
                                Field::kind(Kind::Download(error)),
                                Field::result(Outcome::Failed),
                            ],
                        );
                    }
                    _ => {}
                }
            }
        })
    });
    let (send, requests) = mpsc::unbounded();
    let (settings, settings_requests) = mpsc::unbounded();
    let (list_apps, list_apps_requests) = mpsc::unbounded();
    shell.on_list_open_apps(Arc::new(move || {
        let _ = list_apps.unbounded_send(());
    }));
    let (quit, quit_requests) = mpsc::unbounded();
    // Offer Fix to Settings first so its practice fields can use offline spelling.
    let practice_fixer = shell.practice_fixer();
    let practice: PracticeOffer = Arc::new(move || match practice_fixer.fix() {
        Some(request) => request.answered(),
        None => PracticeFixAnswer::Forward,
    });
    let service = Gram {
        requests: send,
        settings,
        quit: quit.clone(),
        config_path: config::default_path(),
        practice: Some(practice),
    };
    desktop.serve_control(service.clone()).await?;
    let shutdown_task = tokio::spawn(async move {
        gram::host::desktop::wait_for_shutdown().await;
        let _ = quit.unbounded_send(());
    });
    // After the initial snapshot, warm the installed model in the background if Labs enables it.
    tokio::spawn({
        let rewriter = rewriter.clone();
        async move { rewriter.warm_up().await }
    });
    let shortcuts = service.requests.clone();
    // The platform's own shortcut registration (macOS) fires here, on the app's key
    // thread: offer the Settings window the press without waiting on this thread, and
    // queue the desktop Fix only when the window forwards it. A stale press is dropped.
    let shortcut_fixer = shell.practice_fixer();
    let mut key_changes = gram::host::shortcuts::bind(&platform, shell, move |trigger| {
        if trigger == Trigger::Fix
            && let Some(request) = shortcut_fixer.fix()
        {
            let shortcuts = shortcuts.clone();
            std::thread::spawn(move || {
                if request.answered() == PracticeFixAnswer::Forward {
                    let _ = shortcuts.unbounded_send(Request::Shortcut(Trigger::Fix));
                }
            });
            return;
        }
        let _ = shortcuts.unbounded_send(Request::Shortcut(trigger));
    });
    if key_changes.next().await.is_some() {
        let keys = key_rows(&desktop, &policy.resolve(&configured.hotkeys)).await;
        view.lock().unwrap().keys = keys;
    }
    let key_updates = key_changes.filter_map(|()| async {
        let bound = config::bound_hotkeys(&shared_config.get().core);
        let keys = key_rows(&desktop, &bound).await;
        let mut info = view.lock().unwrap();
        info.keys = keys;
        shell.set_settings_info(info.clone());
        None::<Command>
    });
    // In its own task: a desktop with no tray, or a stuck one, must not hold up the daemon.
    let tray_task = tokio::spawn(tray::serve_logged(tray_states, service, log.clone()));
    log.record(
        Level::Info,
        EventCode::Setup,
        &[Field::step(Step::Startup), Field::result(Outcome::Ok)],
    );
    if open_setup || first_run::pending() {
        setup_page.prepare_open().await;
        open_settings_window(shell, true);
    }
    // Keep the command loop alive after replying so the apply flash and undo
    // window can expire on the core's clock.
    let pending = Mutex::new(FixReplies::default());
    // The keys are read again each time, so binds added since the last visit show up.
    let settings_requests = settings_requests.filter_map(|request| {
        let view = view.clone();
        let desktop = &desktop;
        let platform = &platform;
        let rewriter = &rewriter;
        let shared_config = &shared_config;
        let setup_page = &setup_page;
        async move {
            let bound = config::bound_hotkeys(&shared_config.get().core);
            let keys = key_rows(desktop, &bound).await;
            {
                let mut view = view.lock().unwrap();
                view.keys = keys;
            }
            refresh_rewrite(&view, platform, rewriter, shared_config).await;
            setup_page.prepare_open().await;
            match request {
                SettingsRequest::Open => open_settings_window(shell, false),
                SettingsRequest::Setup => open_settings_window(shell, true),
                SettingsRequest::Feedback => shell.open_feedback(),
            }
            desktop.focus_own_window().await;
            None::<Command>
        }
    });
    // The window list is read only when the user asks to pick an app.
    let list_apps_requests = list_apps_requests.filter_map(|()| {
        let view = view.clone();
        let platform = &platform;
        async move {
            {
                let mut info = view.lock().unwrap();
                info.open_apps = None;
                shell.set_settings_info(info.clone());
            }
            let apps = apps::list_open_apps(platform).await;
            let mut info = view.lock().unwrap();
            info.open_apps = Some(apps);
            shell.set_settings_info(info.clone());
            None::<Command>
        }
    });
    let (ui_tx, ui_commands) = mpsc::unbounded();
    // The shell reports each Review card and Rewrite page once it is on screen. Their keys
    // are caught only after that.
    let drawn_tx = ui_tx.clone();
    shell.on_drawn(move |frame| {
        let _ = drawn_tx.unbounded_send(Command::SurfaceDrawn(frame));
    });
    let change_tx = ui_tx.clone();
    shell.on_change_row(move |frame, row| {
        let _ = change_tx.unbounded_send(Command::ChangeRow { frame, row });
    });
    let review_tx = ui_tx.clone();
    shell.on_review_action(move |frame, action| {
        let _ = review_tx.unbounded_send(Command::ReviewAction { frame, action });
    });
    shell.on_rewrite_action(move |frame, action| {
        let _ = ui_tx.unbounded_send(Command::RewriteAction { frame, action });
    });
    let installs = install_recv.map(|update| Command::InstallUpdate {
        version: update.version,
        sha256_hex: update.sha256_hex,
    });
    let other_commands = stream::select(
        stream::select(
            stream::select(settings_requests, list_apps_requests),
            stream::select(config_changes, installs),
        ),
        stream::select(ui_commands, key_updates),
    );
    let addon_notice = desktop.addon_outdated().await;
    let commands = until_quit(
        daemon_commands(
            initial_config,
            requests,
            other_commands,
            &pending,
            addon_notice,
        ),
        quit_requests,
    );
    // The private desktop fixtures use stderr to assert what the shell drew.
    let trace = env::var_os("GRAM_TRACE_SURFACES").is_some();
    let present = |state: SurfaceState| {
        if trace {
            let label = match &state {
                SurfaceState::Rewrite {
                    streaming: true,
                    card,
                    ..
                } if card.text.is_empty() => "Rewrite waiting".into(),
                SurfaceState::Rewrite {
                    streaming: true, ..
                } => "Rewrite streaming".into(),
                SurfaceState::Rewrite {
                    streaming: false, ..
                } => "Rewrite ready".into(),
                SurfaceState::Busy { .. } => "busy".into(),
                state => state.label().unwrap_or("idle".into()),
            };
            eprintln!("surface: {label}");
        }
        shell.present(&state);
        pending.lock().unwrap().answer(&state);
    };
    core.run_with_routes(
        commands,
        |route| pending.lock().unwrap().route(route),
        present,
    )
    .await;
    shutdown_task.abort();
    tray::stop(tray_task).await;
    if let Some(task) = download_task {
        task.abort();
    }
    rewriter.stop_local();
    Ok(())
}

/// Quit ends the command loop, so the daemon exits with success and systemd leaves it stopped
/// until the next login. Losing every sender is not a Quit.
fn until_quit(
    commands: impl stream::Stream<Item = Command>,
    mut quit: mpsc::UnboundedReceiver<()>,
) -> impl stream::Stream<Item = Command> {
    commands.take_until(async move {
        if quit.next().await.is_none() {
            std::future::pending::<()>().await;
        }
    })
}

fn daemon_commands(
    initial_config: Option<Command>,
    requests: mpsc::UnboundedReceiver<Request>,
    other: impl stream::Stream<Item = Command>,
    pending: &Mutex<FixReplies>,
    addon_notice: bool,
) -> impl stream::Stream<Item = Command> {
    let triggers = requests.map(move |request| {
        // A write in progress replies before the core polls for the next request.
        let (trigger, reply) = match request {
            Request::Fix(reply) => (Trigger::Fix, Some(reply)),
            Request::Review => (Trigger::Review, None),
            Request::Rewrite => (Trigger::Rewrite, None),
            Request::Shortcut(trigger) => (trigger, None),
        };
        pending.lock().unwrap().incoming = reply;
        Command::Trigger(trigger)
    });
    // A request can already be waiting when the daemon claims its bus name.
    // The add-on notice follows the first config, so a mismatch is not hidden by startup.
    stream::iter(initial_config)
        .chain(stream::iter(
            addon_notice.then_some(Command::ShowUpdateNotice),
        ))
        .chain(stream::select(triggers, other))
}

/// Applies `config.toml` at start and after every edit. A file that is not valid leaves the
/// last good settings in force and tells the Settings window why.
#[allow(clippy::too_many_arguments)]
fn config_updates(
    shell: &gram_shell::Shell,
    view: Arc<Mutex<SettingsInfo>>,
    dictionary: Dictionary,
    platform: Arc<Platform>,
    rewriter: ConfiguredRewriter,
    shared_config: SharedConfig,
    cache: rewrite_page::KeyCache,
    install: mpsc::UnboundedSender<gram_shell::AvailableUpdate>,
    telemetry: gram::telemetry::Telemetry,
) -> (Option<Command>, impl stream::Stream<Item = Command> + Send) {
    let path = config::default_path();
    let (saved, settings_saves) = mpsc::unbounded();
    if let Some(path) = path.clone() {
        // The Settings window calls this from the UI thread, which is a runtime worker,
        // so the keyring call waits with block_in_place.
        let handle = tokio::runtime::Handle::current();
        let platform = platform.clone();
        let rewriter = rewriter.clone();
        let shared_config = shared_config.clone();
        let cache = cache.clone();
        let view = view.clone();
        shell.on_settings_change(Arc::new(move |change| {
            if change == gram_shell::SettingsChange::OpenConfigFolder {
                return gram::host::desktop::open_config_folder(&path)
                    .map(|()| SettingsSave::Applied);
            }
            if let gram_shell::SettingsChange::InstallUpdate(update) = change {
                return if install.unbounded_send(update).is_ok() {
                    Ok(SettingsSave::Applied)
                } else {
                    Err("gram cannot install an update right now.".into())
                };
            }
            let platform = platform.clone();
            let rewriter = rewriter.clone();
            let shared_config = shared_config.clone();
            let cache = cache.clone();
            let view = view.clone();
            let path = path.clone();
            let saved = saved.clone();
            let writes_config = change.writes_config();
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    let result =
                        rewrite_page::apply(change, &path, platform.clone(), &rewriter, &cache)
                            .await;
                    if writes_config {
                        result?;
                        let _ = saved.unbounded_send(());
                        return Ok(SettingsSave::AwaitingReload);
                    }
                    refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
                    result.map(|()| SettingsSave::Applied)
                })
            })
        }));
    }
    {
        let mut view = view.lock().unwrap();
        view.config_path = path
            .as_ref()
            .map_or_else(|| "unavailable".into(), |path| path.display().to_string());
        shell.set_settings_info(view.clone());
    }
    let policy = platform.hotkey_policy();
    let file_wakes = stream::iter(path.as_deref().map(config::file_events)).flatten();
    let mut watcher = path.map(|path| ConfigWatcher::new(path).with_hotkey_policy(policy));
    let apply = {
        let view = view.clone();
        let shared_config = shared_config.clone();
        move |watcher: &mut ConfigWatcher| {
            let result = publish_config_update(watcher, &view, &shared_config, &dictionary);
            if result.0 {
                let valid = view.lock().unwrap().config_error.is_none();
                telemetry.configure(valid.then(|| watcher.current()), &view);
            }
            result
        }
    };
    let initial = watcher.as_mut().and_then(|watcher| apply(watcher).1);
    // Both sources queue wakes, without carrying copies of the saved settings. The core
    // polls this stream, so one task reads the file and applies each validated snapshot.
    let changes = stream::select(file_wakes, settings_saves).filter_map(move |()| {
        let command = watcher.as_mut().and_then(|watcher| {
            let was_enabled = watcher.current().core.warm_up_on_startup;
            let (updated, command) = apply(watcher);
            if updated {
                let warm = !was_enabled && watcher.current().core.warm_up_on_startup;
                // A slow key or model lookup must not delay the core config command.
                let view = view.clone();
                let platform = platform.clone();
                let rewriter = rewriter.clone();
                let shared_config = shared_config.clone();
                tokio::spawn(async move {
                    refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
                    if warm {
                        rewriter.warm_up().await;
                    }
                });
            }
            command
        });
        future::ready(command)
    });
    (initial, changes)
}

/// Fill the Models page for the config in force. The key variables come from the environment.
async fn refresh_rewrite(
    view: &Mutex<SettingsInfo>,
    platform: &Arc<Platform>,
    rewriter: &ConfiguredRewriter,
    shared_config: &SharedConfig,
) {
    rewrite_page::refresh(view, platform, rewriter, shared_config, |name| {
        env::var(name).is_ok_and(|value| !value.trim().is_empty())
    })
    .await;
}

/// Initialize the shared spelling rules and word frequencies off the command loop.
/// Only the built-in sample goes through the checker, never a desktop field.
fn prepare_instant_fix() {
    static PREPARE: std::sync::Once = std::sync::Once::new();
    PREPARE.call_once(|| {
        tokio::task::spawn_blocking(|| {
            let _ = tokio::runtime::Handle::current().block_on(gram::spelling::fix_practice_text(
                &Dictionary::default(),
                &SystemClock,
                gram_core::PRACTICE_TEXT,
            ));
        });
    });
}

fn publish_config_update(
    watcher: &mut ConfigWatcher,
    view: &Mutex<SettingsInfo>,
    shared_config: &SharedConfig,
    dictionary: &Dictionary,
) -> (bool, Option<Command>) {
    let Some(update) = watcher.poll_snapshot() else {
        return (false, None);
    };

    let mut view = view.lock().unwrap();
    if !matches!(&update, WatchUpdate::Update(Update::Invalid(_))) {
        view.blocklist_defaults_added = watcher.current().blocklist_defaults_added;
    }
    let command = match update {
        WatchUpdate::Update(Update::Changed(config)) => {
            let config = *config;
            if config.instant_spelling_only_fix {
                prepare_instant_fix();
            }
            view.config_error = None;
            if view.config.hotkeys != config.hotkeys {
                view.hotkeys_error = None;
            }
            view.config = config.clone();
            dictionary.replace(config.dictionary.iter().cloned());
            rewrite_page::put_in_force(&mut view, shared_config, watcher.current().clone());
            Some(Command::ConfigChanged(config))
        }
        WatchUpdate::Update(Update::Invalid(error)) => {
            view.config_error = Some(error.to_string());
            None
        }
        WatchUpdate::Update(Update::Restored) => {
            view.config_error = None;
            rewrite_page::put_in_force(&mut view, shared_config, watcher.current().clone());
            None
        }
        WatchUpdate::SnapshotOnly => {
            rewrite_page::put_in_force(&mut view, shared_config, watcher.current().clone());
            None
        }
    };
    gram_shell::publish_settings(view.clone());
    (true, command)
}

/// Each gram key as the desktop reports it.
async fn key_rows(desktop: &Desktop, hotkeys: &Hotkeys) -> Vec<KeyInfo> {
    let live = desktop.key_labels().await;
    Trigger::ALL
        .into_iter()
        .enumerate()
        .map(|(index, trigger)| {
            let live = live
                .as_ref()
                .map(|labels| labels[index].clone())
                .map_err(|error| *error);
            keys::info(trigger, hotkeys.get(trigger), live)
        })
        .collect()
}

/// `gram daemon`: runs the shell and serves requests until Quit.
pub async fn run(open_setup: bool) -> Result<(), String> {
    let log = DaemonLog::from_env();
    let (finished, mut result) = oneshot::channel();
    let task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let task_slot = Arc::clone(&task);
    let shutdown_log = log.clone();
    gram_shell::run(move |shell| {
        let handle = tokio::spawn(async move {
            let result = serve(&shell, &log, open_setup).await;
            if result.is_err() {
                log.record(
                    Level::Error,
                    EventCode::Error,
                    &[Field::step(Step::Startup), Field::result(Outcome::Failed)],
                );
            }
            let _ = finished.send(result);
            shell.quit();
        });
        *task_slot.lock().unwrap() = Some(handle);
    });
    let handle = task.lock().unwrap().take();
    if let Some(handle) = handle {
        handle.abort();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), handle).await;
    }
    collect_daemon_result(&mut result, &shutdown_log)
}

fn collect_daemon_result(
    result: &mut oneshot::Receiver<Result<(), &'static str>>,
    log: &DiagnosticLog,
) -> Result<(), String> {
    match result.try_recv() {
        Ok(outcome) => outcome.map_err(String::from),
        Err(_) => {
            log.record(
                Level::Error,
                EventCode::Error,
                &[Field::step(Step::Startup), Field::result(Outcome::Failed)],
            );
            Err("Desktop shell exited unexpectedly".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use futures::FutureExt;
    use gram_core::{
        RewriteStream, Rewriter, Tone,
        platform::{FieldGeometry, ScreenRect},
        testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
    };

    use super::*;

    #[test]
    fn config_save_order_keeps_a_newer_file_in_force() {
        check_config_save_order(true);
    }

    #[test]
    fn config_save_order_applies_an_uncontended_save() {
        check_config_save_order(false);
    }

    #[test]
    fn config_publication_clears_the_upgrade_note_without_changing_the_effective_blocklist() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        fs::write(&path, "blocklist = [\"Org.Example.Vault\"]\n").unwrap();
        let mut watcher = ConfigWatcher::new(path.clone());
        let view = Mutex::new(SettingsInfo::default());
        let shared = SharedConfig::default();
        let dictionary = Dictionary::default();
        let mut poll = || publish_config_update(&mut watcher, &view, &shared, &dictionary);

        assert!(matches!(poll(), (true, Some(Command::ConfigChanged(_)))));
        let before = view.lock().unwrap().clone();
        assert!(before.blocklist_defaults_added);
        assert!(before.config.blocks("com.apple.Passwords"));

        let mut saved: Vec<_> = before.config.blocklist.iter().collect();
        saved.sort();
        fs::write(
            &path,
            format!(
                "blocklist = {saved:?}\nblocklist_defaults = {:?}\n",
                gram_core::DEFAULT_BLOCKLIST
            ),
        )
        .unwrap();
        assert!(matches!(poll(), (true, None)));
        let after = view.lock().unwrap();
        assert_eq!(after.config, before.config);
        assert!(!after.blocklist_defaults_added);
        assert!(!shared.get().blocklist_defaults_added);
    }

    fn check_config_save_order(concurrent_edit: bool) {
        use gram_shell::{RewriteChoice, SettingsChange};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut watcher = ConfigWatcher::new(path.clone());
        let view = Mutex::new(SettingsInfo::default());
        let shared = SharedConfig::default();
        let dictionary = Dictionary::default();
        let mut poll = || publish_config_update(&mut watcher, &view, &shared, &dictionary);
        assert!(matches!(poll(), (true, Some(Command::ConfigChanged(_)))));

        config::save(
            &path,
            if cfg!(feature = "local-only") {
                SettingsChange::IdleMinutes(2)
            } else {
                SettingsChange::RewriteProvider(RewriteChoice::OpenAi)
            },
        )
        .unwrap();
        if concurrent_edit {
            fs::write(
                &path,
                "blocklist = [\"private-chat\"]\ndictionary = [\"PrivateWord\"]\n[rewrite]\nprovider = \"local\"\n",
            )
            .unwrap();
        }
        // In the race, the file event wins over the Settings save wake. In the clean
        // case, the save wake alone applies the edit before the file event arrives.
        let (updated, command) = poll();
        assert!(updated);
        assert!(matches!(poll(), (false, None)));

        let expected = config::load_snapshot(&path).unwrap();
        assert_eq!(shared.get(), expected);
        let info = view.lock().unwrap();
        assert_eq!(info.config, expected.core);
        assert_eq!(info.rewrite.provider, expected.rewrite.provider);
        if concurrent_edit {
            assert!(matches!(command, Some(Command::ConfigChanged(core)) if core == expected.core));
            assert!(dictionary.snapshot().contains("privateword"));
        } else {
            assert!(
                command.is_none(),
                "a provider-only edit needs no core command"
            );
        }
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn config_publication_keeps_last_good_settings_and_applies_a_repaired_provider() {
        use gram_shell::RewriteChoice;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let mut watcher = ConfigWatcher::new(path.clone());
        let view = Mutex::new(SettingsInfo::default());
        let shared = SharedConfig::default();
        let dictionary = Dictionary::default();
        let mut poll = || publish_config_update(&mut watcher, &view, &shared, &dictionary);

        fs::write(&path, "blocklist = [\"private-chat\"]\n").unwrap();
        assert!(matches!(poll(), (true, Some(Command::ConfigChanged(_)))));
        let last_good = shared.get();

        fs::write(&path, "blocklist = []\n[rewrite]\nprovider = 'unknown'\n").unwrap();
        assert!(matches!(poll(), (true, None)));
        assert!(view.lock().unwrap().config_error.is_some());
        assert_eq!(shared.get(), last_good);

        fs::write(
            &path,
            "blocklist = [\"private-chat\"]\n[rewrite]\nprovider = 'openai'\n",
        )
        .unwrap();
        assert!(matches!(poll(), (true, None)));
        let info = view.lock().unwrap();
        assert!(info.config_error.is_none());
        assert_eq!(info.config, last_good.core);
        assert_eq!(info.rewrite.provider, RewriteChoice::OpenAi);
        assert_eq!(shared.get().rewrite.provider, RewriteChoice::OpenAi);
    }

    fn editor_field(text: &str) -> FakeField {
        let area = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 900.0,
            height: 600.0,
        };
        let bounds = ScreenRect {
            x: 150.0,
            y: 140.0,
            width: 480.0,
            height: 24.0,
        };
        let mut field = FakeField::new(text);
        field.geometry = Some(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: area,
            work_area: area,
        });
        field
    }

    #[tokio::test]
    async fn a_rewrite_queued_at_startup_cannot_read_or_send_text_from_a_blocked_app() {
        let config_dir = tempfile::tempdir().unwrap();
        let path = config_dir.path().join("config.toml");
        fs::write(&path, "blocklist = [\"private-chat\"]\n").unwrap();
        let (_, initial_config) = publish_config_update(
            &mut ConfigWatcher::new(path),
            &Mutex::new(SettingsInfo::default()),
            &SharedConfig::default(),
            &Dictionary::default(),
        );
        assert!(initial_config.is_some(), "expected a startup Blocklist");

        let mut field = editor_field("A private draft");
        field.app.id = "private-chat".into();
        let adapter = FakePlatformAdapter::new(field);
        let provider_calls = Arc::new(AtomicUsize::new(0));
        struct CountingRewriter(Arc<AtomicUsize>);
        impl Rewriter for CountingRewriter {
            fn rewrite(&self, _: String, _: Tone) -> RewriteStream<'_> {
                self.0.fetch_add(1, Ordering::Relaxed);
                stream::pending().boxed()
            }
        }
        let mut core = Core::new(
            adapter.clone(),
            FakeCorrector::new([]),
            FakeClock::default(),
        )
        .with_rewriter(CountingRewriter(provider_calls.clone()));
        let (send, requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: None,
        };
        assert!(service.rewrite().await);

        let pending = Mutex::new(FixReplies::default());
        let commands =
            daemon_commands(initial_config, requests, stream::pending(), &pending, false);
        let mut surfaces = Vec::new();
        assert!(
            core.run(commands, |state| surfaces.push(state))
                .now_or_never()
                .is_none()
        );

        assert_eq!(adapter.read_count(), 0);
        assert_eq!(provider_calls.load(Ordering::Relaxed), 0);
        assert!(matches!(
            surfaces.as_slice(),
            [SurfaceState::Notice {
                notice: Notice::OffIn(_),
                ..
            }]
        ));
    }

    #[tokio::test]
    async fn a_delayed_repeat_gets_the_clean_reply_even_after_the_notice_closes() {
        use std::time::Duration;

        for delay_focus in [true, false] {
            let adapter = FakePlatformAdapter::new(editor_field("Birds sing."));
            let clock = FakeClock::default();
            let delay = Duration::from_secs(1);
            let corrector = FakeCorrector::in_parts(clock.clone(), [(delay, Ok(vec![]))]);
            let mut core = Core::new(adapter.clone(), corrector.clone(), clock.clone());
            let (send, requests) = mpsc::unbounded();
            let pending = Mutex::new(FixReplies::default());
            let commands = daemon_commands(None, requests, stream::pending(), &pending, false);
            let mut run = pin!(core.run_with_routes(
                commands,
                |route| pending.lock().unwrap().route(route),
                |state| pending.lock().unwrap().answer(&state),
            ));
            let mut settle = || assert!(run.as_mut().now_or_never().is_none());
            let fix = || {
                let (reply, result) = oneshot::channel();
                send.unbounded_send(Request::Fix(reply)).unwrap();
                result
            };
            let clean = Some(Ok((true, "Nothing to fix".into())));
            let first = fix();
            settle();
            let resume = if delay_focus {
                adapter.pause_next_focus_reply()
            } else {
                adapter.pause_next_read()
            };
            let mut repeat = fix();
            settle();
            clock.advance(delay);
            settle();
            assert_eq!(first.now_or_never(), clean);
            assert!((&mut repeat).now_or_never().is_none());
            clock.advance(Duration::from_secs(6));
            settle();
            resume.send(()).unwrap();
            settle();
            assert_eq!(repeat.now_or_never(), clean);
            assert_eq!(corrector.requests().len(), 1);

            // A press after completion starts its own check, even on the same text.
            let later = fix();
            settle();
            assert_eq!(corrector.requests().len(), 2);
            clock.advance(delay);
            settle();
            assert_eq!(later.now_or_never(), clean);
        }
    }

    #[tokio::test]
    async fn repeated_fix_commands_and_shortcuts_share_one_result_and_undo() {
        use gram_core::{CaughtKey, Correction};
        use std::time::Duration;

        let adapter = FakePlatformAdapter::new(editor_field("teh fox"));
        let clock = FakeClock::default();
        let delay = Duration::from_secs(1);
        let corrector = FakeCorrector::in_parts(
            clock.clone(),
            [(delay, Ok(vec![Correction::new(0..3, "the")]))],
        );
        let mut core = Core::new(adapter.clone(), corrector.clone(), clock.clone());
        let (send, requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: None,
        };
        let pending = Mutex::new(FixReplies::default());
        let commands = daemon_commands(None, requests, stream::pending(), &pending, false);
        let mut run = pin!(core.run_with_routes(
            commands,
            |route| pending.lock().unwrap().route(route),
            |state| pending.lock().unwrap().answer(&state),
        ));
        let mut settle = || assert!(run.as_mut().now_or_never().is_none());
        let start_fix = || {
            let mut reply = Box::pin(service.fix());
            assert!(reply.as_mut().now_or_never().is_none());
            reply
        };
        let mut first = start_fix();
        settle();
        service
            .requests
            .unbounded_send(Request::Shortcut(Trigger::Fix))
            .unwrap();
        let second = start_fix();
        settle();
        assert!(first.as_mut().now_or_never().is_none());
        clock.advance(delay);
        settle();
        let fixed = Some((true, "1 fixed".into()));
        assert_eq!(first.now_or_never(), fixed);
        assert_eq!(second.now_or_never(), fixed);

        let again = start_fix();
        settle();
        assert_eq!(again.now_or_never(), fixed);
        assert_eq!(corrector.requests().len(), 1);
        assert!(adapter.press_key(CaughtKey::Undo));
        settle();
        assert_eq!(adapter.field_text().as_deref(), Some("teh fox"));
        assert_eq!(adapter.replace_count(), 2);

        // A new input cancels only the callers waiting on the old text.
        let old = start_fix();
        settle();
        adapter.set_field_text("teh owl");
        let new = start_fix();
        settle();
        assert_eq!(old.now_or_never(), Some((false, "Fix cancelled".into())));
        clock.advance(delay);
        settle();
        assert_eq!(new.now_or_never(), fixed);
        assert_eq!(adapter.field_text().as_deref(), Some("the owl"));

        // A failed CLI comparison leaves the shortcut's guarded Undo intact.
        service
            .requests
            .unbounded_send(Request::Shortcut(Trigger::Fix))
            .unwrap();
        settle();
        let reply = adapter.pause_next_read();
        let failed = start_fix();
        settle();
        adapter.set_field_read_error(Some(gram_core::platform::PlatformError::Unavailable));
        reply.send(()).unwrap();
        settle();
        assert_eq!(failed.now_or_never(), Some((false, "Fix cancelled".into())));
        adapter.set_field_read_error(None);
        assert!(adapter.press_key(CaughtKey::Undo));
        settle();
        assert_eq!(adapter.field_text().as_deref(), Some("teh owl"));

        // A paused comparison belongs to its own caller. A newer Fix in a
        // different field can finish without waiting for that stale reply.
        let original = start_fix();
        settle();
        let paused = adapter.pause_next_read();
        let comparing = start_fix();
        settle();
        adapter.set_focused_field(Some(editor_field("teh cat")));
        let fresh = start_fix();
        settle();
        let cancelled = Some((false, "Fix cancelled".into()));
        assert_eq!(comparing.now_or_never(), cancelled);
        assert_eq!(original.now_or_never(), cancelled);
        clock.advance(delay);
        settle();
        assert_eq!(fresh.now_or_never(), fixed);
        let _ = paused.send(());
        settle();
        assert_eq!(adapter.field_text().as_deref(), Some("the cat"));
        assert!(adapter.press_key(CaughtKey::Undo));
        settle();
        assert_eq!(adapter.field_text().as_deref(), Some("teh cat"));

        // The old field's Idle must not answer the caller whose lookup is
        // still in flight. A later press can supersede just that caller.
        for supersede in [false, true] {
            let first = start_fix();
            settle();
            clock.advance(delay);
            settle();
            assert_eq!(first.now_or_never(), fixed);
            adapter.set_focused_field(Some(editor_field("teh jay")));
            let focus = adapter.pause_next_focus_reply();
            let mut next = start_fix();
            settle();
            assert!(next.as_mut().now_or_never().is_none());
            let (last, expected) = if supersede {
                adapter.set_focused_field(Some(editor_field("teh bee")));
                let last = start_fix();
                settle();
                assert_eq!(next.now_or_never(), cancelled);
                assert!(focus.send(()).is_err());
                (last, "teh bee")
            } else {
                focus.send(()).unwrap();
                (next, "teh jay")
            };
            settle();
            assert_eq!(corrector.requests().last().unwrap().text, expected);
            clock.advance(delay);
            settle();
            assert_eq!(last.now_or_never(), fixed);
            assert!(adapter.press_key(CaughtKey::Undo));
            settle();
            assert_eq!(adapter.field_text().as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn a_fix_the_practice_field_takes_never_reaches_the_desktop() {
        let (send, mut requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let answered: PracticeOffer = Arc::new(|| PracticeFixAnswer::Taken(true, "2 fixed".into()));
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: Some(answered),
        };
        assert_eq!(service.fix().await, (true, "2 fixed".into()));
        assert!(requests.try_recv().is_err(), "no desktop Fix was queued");
    }

    #[tokio::test]
    async fn a_refused_practice_fix_falls_through_to_the_desktop_fix() {
        let (send, mut requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let refused: PracticeOffer = Arc::new(|| PracticeFixAnswer::Forward);
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: Some(refused),
        };
        // Drive the fix while the test listens: the refused probe queues the desktop
        // request, and answering it completes the fix.
        let fix = tokio::spawn(async move { service.fix().await });
        let Some(Request::Fix(reply)) = requests.next().await else {
            panic!("expected the desktop Fix request");
        };
        reply.send((false, "No text field here".into())).unwrap();
        assert_eq!(
            fix.await.unwrap_or_else(|_| panic!("the fix finished")),
            (false, "No text field here".into())
        );
    }

    #[tokio::test]
    async fn a_dropped_practice_fix_does_not_reach_the_desktop() {
        let (send, mut requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let dropped: PracticeOffer = Arc::new(|| PracticeFixAnswer::Drop);
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: Some(dropped),
        };
        assert_eq!(service.fix().await, (false, "Fix cancelled".into()));
        assert!(
            requests.try_recv().is_err(),
            "a stale press must not reach a newly focused field"
        );
    }

    #[test]
    fn review_steps_and_the_final_card_reply_to_a_waiting_fix_command() {
        use gram_core::{
            ReviewCard, ReviewContext, ReviewKeys, SurfacePlacement, platform::ScreenRect,
        };
        let rect = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let placement = SurfacePlacement {
            work_area: rect,
            inline_applied: false,
            orb: None,
            capsule: rect,
            card_slot: gram_core::CardSlot {
                right: 100.0,
                left: 0.0,
                above: false,
                from_y: 0.0,
                limit_y: 100.0,
            },
        };
        let review = SurfaceState::Review {
            placement,
            card: ReviewCard {
                frame: gram_core::SurfaceFrame::new(),
                rect,
                index: 1,
                total: 3,
                from: String::new(),
                to: String::new(),
                context: ReviewContext {
                    before: String::new(),
                    after: String::new(),
                },
                marks: Vec::new(),
                keys: ReviewKeys {
                    captured: false,
                    accept: "Super+.".into(),
                    skip: "Super+Shift+.".into(),
                    stop: None,
                },
            },
        };
        assert_eq!(fix_outcome(&review), Some((true, "Review 2/3".into())));
        let applied = SurfaceState::Applied {
            changes: Vec::new(),
            skipped: 2,
            partial: false,
            interrupted: false,
            shown_at: std::time::Instant::now(),
            placement: None,
            card: None,
            undo_key: Some("Ctrl+Z".into()),
        };
        assert_eq!(
            fix_outcome(&applied),
            Some((true, "0 fixed · 2 skipped".into()))
        );
    }

    #[tokio::test]
    async fn review_queues_a_trigger_and_answers_at_once() {
        let (requests, mut inbox) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
            practice: None,
        };
        assert!(service.review().await);
        assert!(matches!(inbox.next().await, Some(Request::Review)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_mute_requests_at_once_each_flip_once() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("gram/config.toml");
        let (requests, _inbox) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests,
            settings,
            quit: mpsc::unbounded().0,
            config_path: Some(path.clone()),
            practice: None,
        };

        let (first, second) = tokio::join!(service.mute(), service.mute());

        let mut said = [first.1, second.1];
        said.sort();
        assert_eq!(said, ["Sounds muted", "Sounds on"]);
        assert!(config::load(&path).unwrap().sounds);
    }

    #[tokio::test]
    async fn quit_ends_the_command_loop_and_a_lost_sender_does_not() {
        let gram = |quit| Gram {
            requests: mpsc::unbounded().0,
            settings: mpsc::unbounded().0,
            quit,
            config_path: None,
            practice: None,
        };
        let run = async |quit| {
            let mut core = Core::new(
                FakePlatformAdapter::new(FakeField::new("")),
                FakeCorrector::new([]),
                FakeClock::default(),
            );
            core.run(until_quit(stream::pending(), quit), |_| {})
                .now_or_never()
                .is_some()
        };

        let (quit, requests) = mpsc::unbounded();
        assert!(gram(quit).quit().await);
        assert!(run(requests).await, "Quit ends the loop");

        let (quit, requests) = mpsc::unbounded();
        drop(gram(quit));
        assert!(!run(requests).await, "the loop goes on without a Quit");
    }

    #[tokio::test]
    async fn the_tray_flips_always_on_in_config_toml_and_keeps_a_broken_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("gram/config.toml");
        let (requests, _inbox) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests,
            settings,
            quit: mpsc::unbounded().0,
            config_path: Some(path.clone()),
            practice: None,
        };

        assert_eq!(
            service.toggle_always_on().await,
            (true, "Always-on on".into())
        );
        assert!(config::load(&path).unwrap().always_on);
        assert_eq!(
            service.toggle_always_on().await,
            (true, "Always-on off".into())
        );
        assert!(!config::load(&path).unwrap().always_on);

        fs::write(&path, "dictionary = 3").unwrap();
        assert!(!service.toggle_always_on().await.0);
        assert_eq!(fs::read_to_string(&path).unwrap(), "dictionary = 3");
    }

    #[test]
    fn shell_exit_without_serve_result_counts_as_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("gram.log");
        let log = DaemonLog::new(log_path.clone()).sink();

        let (tx, mut rx) = oneshot::channel();
        drop(tx);
        let err = collect_daemon_result(&mut rx, &log).unwrap_err();
        assert!(err.contains("exited unexpectedly"), "{err}");
        let lines = std::fs::read_to_string(&log_path).unwrap();
        assert!(
            lines.ends_with("ERROR error step=startup result=failed\n"),
            "{lines}"
        );

        let (_tx_open, mut rx_open) = oneshot::channel();
        assert!(collect_daemon_result(&mut rx_open, &log).is_err());

        let (tx_ok, mut rx_ok) = oneshot::channel();
        tx_ok.send(Ok(())).unwrap();
        assert!(collect_daemon_result(&mut rx_ok, &log).is_ok());

        let (tx_err, mut rx_err) = oneshot::channel();
        tx_err.send(Err("boom")).unwrap();
        assert_eq!(collect_daemon_result(&mut rx_err, &log), Err("boom".into()));
    }
}
