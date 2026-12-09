use std::{
    env,
    ffi::OsString,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::SystemTime,
};

use futures::{StreamExt, channel::mpsc, stream};
use gram::{
    SystemClock, apps,
    config::{self, ConfigWatcher, SharedConfig, Update, WatchUpdate},
    correction_assets::CorrectionAssets,
    daemon_log::DaemonLog,
    first_run,
    host::{
        Platform,
        control::{self, ControlError, ControlHandler},
        paths,
        tray::{self, TrayState},
    },
    keys,
    provider::{
        ConfiguredRewriter,
        local::{DownloadSnapshot, LocalProvider},
    },
    rewrite_page, setup, setup_ui,
    sounds::{self, PipeWire},
};
use gram_core::{
    CORRECTION_INSTRUCTIONS, Clock, Command, Core, CorrectionEngine, CorrectionError,
    CorrectionPipeline, CorrectionRequest, CorrectionStream, Corrector, Dictionary, Hotkeys,
    Notice, PlatformAdapter, RewriteError, SetupMode, SurfaceState, Trigger, UpdateReport,
    diff_llm_corrections,
    logline::{DiagnosticLog, EventCode, Field, Flow, Kind, Level, Outcome, ProviderId, Step},
};
use gram_linux::{KeyReader, OmarchySetup};
use gram_shell::{KeyInfo, SettingsInfo, SetupAction};
use tokio::sync::{oneshot, watch};

#[cfg(debug_assertions)]
#[path = "debug_corrector.rs"]
mod debug_corrector;
#[cfg(all(test, feature = "hex-spike"))]
#[path = "daemon/hex_benchmark.rs"]
mod hex_benchmark;
#[path = "tone_memory.rs"]
mod tone_memory;

type FixReply = oneshot::Sender<(bool, String)>;

enum Request {
    Fix(FixReply),
    Review,
    Rewrite,
}

#[derive(Clone)]
struct Gram {
    requests: mpsc::UnboundedSender<Request>,
    settings: mpsc::UnboundedSender<()>,
    quit: mpsc::UnboundedSender<()>,
    config_path: Option<PathBuf>,
}

impl ControlHandler for Gram {
    async fn fix(&self) -> (bool, String) {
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
        self.settings.unbounded_send(()).is_ok()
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

fn mute_message(sounds_on: bool) -> &'static str {
    if sounds_on {
        "Sounds on"
    } else {
        "Sounds muted"
    }
}

fn fix_outcome(state: &SurfaceState) -> Option<(bool, String)> {
    Some(match state {
        SurfaceState::Busy { .. } => return None,
        // Applied after a Review also says how many were skipped.
        SurfaceState::Applied { .. } => (true, state.label()?.into_owned()),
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

/// Hot-swappable handle to the Correction pipeline so Setup can repair and reload
/// Correction assets after starting in degraded mode.
#[derive(Clone)]
struct SharedCorrector {
    pipeline: Arc<RwLock<Arc<CorrectionPipeline>>>,
    dictionary: Dictionary,
}

impl SharedCorrector {
    fn new(pipeline: CorrectionPipeline) -> Self {
        let dictionary = pipeline.dictionary();
        Self {
            pipeline: Arc::new(RwLock::new(Arc::new(pipeline))),
            dictionary,
        }
    }

    fn unavailable() -> Self {
        Self::new(CorrectionPipeline::unavailable())
    }

    fn current(&self) -> Arc<CorrectionPipeline> {
        self.pipeline
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn replace(&self, pipeline: CorrectionPipeline) {
        let next = Arc::new(pipeline.share_dictionary(self.dictionary.clone()));
        *self
            .pipeline
            .write()
            .unwrap_or_else(|error| error.into_inner()) = next;
    }

    fn dictionary(&self) -> Dictionary {
        self.dictionary.clone()
    }
}

impl Corrector for SharedCorrector {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        let pipeline = self.current();
        // Keep inference inside the returned stream so canceling a check releases
        // the engine future and its session lock.
        let corrections = async_stream::stream! {
            let mut stream = pipeline.correct(text);
            while let Some(item) = stream.next().await {
                yield item;
            }
        };
        Box::pin(
            AssertUnwindSafe(corrections)
                .catch_unwind()
                .map(|result| result.unwrap_or(Err(CorrectionError::Unavailable))),
        )
    }
}

/// Routes Corrections to either the fast offline tagger+spelling pipeline or a diff-guarded
/// LLM tier (local `llama-server` or the configured Rewrite provider) based on live config.
#[derive(Clone)]
struct RoutedCorrector {
    fast: SharedCorrector,
    config: SharedConfig,
    rewriter: ConfiguredRewriter,
    log: DiagnosticLog,
    #[cfg(feature = "hex-spike")]
    hex: Arc<tokio::sync::OnceCell<gram_core::engines::hex_typing::TypingLm>>,
}

impl RoutedCorrector {
    fn new(fast: SharedCorrector, config: SharedConfig, rewriter: ConfiguredRewriter) -> Self {
        Self {
            fast,
            config,
            rewriter,
            log: DiagnosticLog::default(),
            #[cfg(feature = "hex-spike")]
            hex: Arc::default(),
        }
    }

    fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }
}

fn map_rewrite_error(error: RewriteError) -> CorrectionError {
    match error {
        RewriteError::Timeout => CorrectionError::Timeout,
        RewriteError::BadOutput => CorrectionError::InvalidOutput,
        RewriteError::RateLimited => CorrectionError::RateLimited,
        RewriteError::Unavailable | RewriteError::Auth | RewriteError::KeyStore(_) => {
            CorrectionError::Unavailable
        }
    }
}

/// Matches Rewrite's 4,000-byte input ceiling so an LLM Correction tier never sends an
/// unbounded passage to a local or remote provider.
const LLM_CORRECTION_INPUT_LIMIT: usize = 4_000;

/// The engine, and for the Rewrite provider tier the Provider, model and endpoint.
fn correction_source(config: &config::ValidatedConfig) -> String {
    let engine = config.core.correction_engine;
    if engine != CorrectionEngine::Provider {
        return format!("{engine:?}");
    }
    let rewrite = &config.rewrite;
    format!(
        "{engine:?} {:?} {:?} {:?}",
        rewrite.provider, rewrite.model, rewrite.endpoint
    )
}

impl Corrector for RoutedCorrector {
    fn source(&self) -> String {
        correction_source(&self.config.get())
    }

    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.correct_for(text, Flow::Fix)
    }

    fn correct_for<'a>(&'a self, text: &'a str, flow: Flow) -> CorrectionStream<'a> {
        self.prepare(text, flow).corrections
    }

    fn prepare<'a>(&'a self, text: &'a str, flow: Flow) -> CorrectionRequest<'a> {
        let config = self.config.get();
        CorrectionRequest {
            source: correction_source(&config),
            corrections: self.answer(config, text, flow),
        }
    }
}

impl RoutedCorrector {
    #[cfg(feature = "hex-spike")]
    async fn hex(&self) -> Result<&gram_core::engines::hex_typing::TypingLm, CorrectionError> {
        self.hex
            .get_or_try_init(|| async {
                tokio::task::spawn_blocking(|| {
                    use gram_core::engines::hex_typing::TypingLm;
                    let folder =
                        env::var_os("GRAM_HEX_SPIKE_DIR").ok_or(CorrectionError::Unavailable)?;
                    let runtime =
                        env::var_os("GRAM_ONNX_RUNTIME").ok_or(CorrectionError::Unavailable)?;
                    let threads =
                        std::thread::available_parallelism().map_or(2, |count| count.get().min(6));
                    TypingLm::load(Path::new(&folder), Path::new(&runtime), threads)
                })
                .await
                .map_err(|_| CorrectionError::Unavailable)?
            })
            .await
    }

    /// Corrections from the engine and Rewrite settings in this one reading of the config.
    fn answer<'a>(
        &'a self,
        config: config::ValidatedConfig,
        text: &'a str,
        flow: Flow,
    ) -> CorrectionStream<'a> {
        let engine = config.core.correction_engine;
        match engine {
            #[cfg(feature = "hex-spike")]
            CorrectionEngine::Hex => Box::pin(async_stream::try_stream! {
                let hex = self.hex().await?;
                let mut corrections = self.fast.correct(text);
                while let Some(edit) = corrections.next().await {
                    let edit = edit?;
                    if hex.keeps(text, &edit).await? {
                        yield edit;
                    }
                }
            }),
            CorrectionEngine::Fast => {
                let level = if flow == Flow::AlwaysOn {
                    Level::Debug
                } else {
                    Level::Info
                };
                self.log.record(
                    level,
                    EventCode::Provider,
                    &[
                        Field::flow(flow),
                        Field::engine(CorrectionEngine::Fast),
                        Field::provider(ProviderId::Fast),
                        Field::result(Outcome::Started),
                    ],
                );
                self.fast.correct(text)
            }
            CorrectionEngine::LocalLlm | CorrectionEngine::Provider => {
                if text.len() > LLM_CORRECTION_INPUT_LIMIT {
                    return Box::pin(stream::iter([Err(CorrectionError::InvalidOutput)]));
                }
                let rewriter = self.rewriter.clone();
                let dictionary = self.fast.dictionary();
                let input = text.to_owned();
                let corrections = async_stream::stream! {
                    let mut chunks = rewriter.correction(
                        engine,
                        config.rewrite,
                        flow,
                        input.clone(),
                        CORRECTION_INSTRUCTIONS.into(),
                    );
                    let mut output = String::new();
                    while let Some(chunk) = chunks.next().await {
                        match chunk {
                            Ok(part) => {
                                if output.len() + part.len() > 16_000 {
                                    yield Err(CorrectionError::InvalidOutput);
                                    return;
                                }
                                output.push_str(&part);
                            }
                            Err(error) => {
                                yield Err(map_rewrite_error(error));
                                return;
                            }
                        }
                    }
                    let words = dictionary.snapshot();
                    match diff_llm_corrections(&input, &output, &words) {
                        Ok(edits) => {
                            for edit in edits {
                                yield Ok(edit);
                            }
                        }
                        Err(error) => yield Err(error),
                    }
                };
                Box::pin(
                    AssertUnwindSafe(corrections)
                        .catch_unwind()
                        .map(|result| result.unwrap_or(Err(CorrectionError::Unavailable))),
                )
            }
        }
    }
}

async fn serve(
    shell: &gram_shell::Shell,
    corrector: SharedCorrector,
    log: &DiagnosticLog,
) -> Result<(), &'static str> {
    let session = control::open_session().await?;
    let platform = Platform::connect(&session)
        .await
        .map_err(|_| "Cannot connect to Hyprland and the accessibility bus")?;
    let key_reader = platform.key_reader();
    // The core owns one handle; the Privacy page's window picker uses the other.
    let platform = Arc::new(platform);
    // The key rows need the configured shortcuts before the watcher starts.
    let policy = platform.hotkey_policy();
    let configured = config::default_path()
        .and_then(|path| config::load(&path).ok())
        .unwrap_or_default();
    let view = Arc::new(Mutex::new(SettingsInfo {
        keys: key_rows(&key_reader, &policy.resolve(&configured.hotkeys)).await,
        hotkey_policy: Some(policy),
        ..SettingsInfo::default()
    }));
    let (tray_state, tray_states) = watch::channel(TrayState::default());
    shell.on_publish(Arc::new(move |info| {
        let next = TrayState::from(info);
        tray_state.send_if_modified(|shown| {
            let changed = *shown != next;
            *shown = next;
            changed
        });
    }));
    let shared_corrector = corrector.clone();
    let dictionary = corrector.dictionary();
    let setup_actions = if let Ok(engine) = OmarchySetup::from_env() {
        let status_corrector = shared_corrector.clone();
        let reload_corrector = shared_corrector.clone();
        let reload_log = log.clone();
        // Read from the file, not the last good config: with a broken file at startup
        // that would be the defaults, and Fix would replace the user's shortcuts.
        let engine = engine.with_hotkeys(config::hotkey_source(config::default_path()));
        let engine = engine.with_assets(setup::AssetsStep::with_reload(
            move || status_corrector.current().is_available(),
            move || {
                let result = CorrectionAssets::for_installation()
                    .and_then(|assets| assets.load())
                    .map(|loaded| reload_corrector.replace(loaded));
                let (level, code, outcome) = if result.is_ok() {
                    (Level::Info, EventCode::Setup, Outcome::Ok)
                } else {
                    (Level::Error, EventCode::Error, Outcome::Failed)
                };
                reload_log.record(
                    level,
                    code,
                    &[Field::step(Step::CorrectionAssets), Field::result(outcome)],
                );
                result
            },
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
        let setup_view = Arc::clone(&view);
        tokio::spawn(setup_ui::serve(
            Arc::new(engine),
            setup_inbox,
            setup_view,
            slot,
        ));
        Some(setup_actions)
    } else {
        None
    };
    let local = LocalProvider::<SystemClock>::default_data_dir()
        .map(|data| LocalProvider::installed_under(data, paths::runtime_home(), SystemClock));
    let cache = rewrite_page::KeyCache::default();
    let shared_config = SharedConfig::default();
    // Keys are read when a Rewrite needs one, not at login. A locked keyring is
    // tried again on the next Rewrite, and the local provider never touches it.
    let rewriter = ConfiguredRewriter::from_snapshot(shared_config.clone(), local)
        .with_log(log.clone())
        .with_key_lookup(cache.lookup(Arc::clone(&platform), |name| env::var(name).ok()));
    let routed_corrector =
        RoutedCorrector::new(shared_corrector, shared_config.clone(), rewriter.clone())
            .with_log(log.clone());
    #[cfg(debug_assertions)]
    let corrector = debug_corrector::DebugCorrector::new(routed_corrector);
    #[cfg(not(debug_assertions))]
    let corrector = routed_corrector;
    let mut core = Core::new(platform.clone(), corrector, SystemClock)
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
    let (sound_sink, silencer) = sounds::player(PipeWire::default().with_log(log.clone()));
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
    );
    let _ = refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
    // Publish live local model download progress to Settings, log lifecycle events once for
    // both Settings-initiated and Rewrite-initiated downloads, and warm up once complete.
    if let Some(mut download_rx) = rewriter.subscribe_local_download() {
        let view = view.clone();
        let rewriter = rewriter.clone();
        let log = log.clone();
        tokio::spawn(async move {
            let mut last_percent: Option<u64> = None;
            let mut started_logged = false;
            while download_rx.changed().await.is_ok() {
                let snapshot = *download_rx.borrow_and_update();
                if let DownloadSnapshot::Running(progress) = snapshot {
                    if !started_logged {
                        started_logged = true;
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
                    started_logged = false;
                }
                {
                    let (installed, bytes) = rewriter.local_status();
                    let mut info = view.lock().unwrap();
                    info.rewrite.model_installed = installed;
                    info.rewrite.model_bytes = bytes;
                    info.rewrite.download = rewrite_page::download_state(snapshot);
                    gram_shell::publish_settings(info.clone());
                }
                match snapshot {
                    DownloadSnapshot::Done => {
                        log.record(
                            Level::Info,
                            EventCode::Download,
                            &[Field::result(Outcome::Ok)],
                        );
                        rewriter.warm_up().await;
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
        });
    }
    // As gram starts at login, load the local model, if it is downloaded and chosen, so the
    // first Rewrite does not wait for it. (After the initial config snapshot is loaded.)
    tokio::spawn({
        let rewriter = rewriter.clone();
        async move { rewriter.warm_up().await }
    });
    let (send, requests) = mpsc::unbounded();
    let (settings, settings_requests) = mpsc::unbounded();
    let (list_apps, list_apps_requests) = mpsc::unbounded();
    shell.on_list_open_apps(Arc::new(move || {
        let _ = list_apps.unbounded_send(());
    }));
    let (quit, quit_requests) = mpsc::unbounded();
    let service = Gram {
        requests: send,
        settings,
        quit,
        config_path: config::default_path(),
    };
    control::register(&session, service.clone()).await?;
    // In its own task: a desktop with no tray, or a stuck one, must not hold up the daemon.
    tokio::spawn({
        let log = log.clone();
        async move {
            if tray::serve(tray_states, service).await.is_err() {
                log.record(
                    Level::Warn,
                    EventCode::Error,
                    &[Field::step(Step::Tray), Field::result(Outcome::Failed)],
                );
            }
        }
    });
    log.record(
        Level::Info,
        EventCode::Setup,
        &[Field::step(Step::Startup), Field::result(Outcome::Ok)],
    );
    if first_run::pending() {
        setup_ui::prepare_open(setup_actions.as_ref()).await;
        shell.open_settings(true);
        first_run::clear();
    }
    // Keep the command loop alive after replying so the apply flash and undo
    // window can expire on the core's clock.
    let pending = Mutex::new(None::<FixReply>);
    // The keys are read again each time, so binds added since the last visit show up.
    let settings_requests = settings_requests.filter_map(|()| {
        let view = view.clone();
        let key_reader = &key_reader;
        let platform = &platform;
        let rewriter = &rewriter;
        let shared_config = &shared_config;
        let setup_actions = setup_actions.as_ref();
        async move {
            let bound = config::bound_hotkeys(&shared_config.get().core);
            let keys = key_rows(key_reader, &bound).await;
            {
                let mut view = view.lock().unwrap();
                view.keys = keys;
            }
            let _ = refresh_rewrite(&view, platform, rewriter, shared_config).await;
            setup_ui::prepare_open(setup_actions).await;
            shell.open_settings(false);
            platform.focus_own_window().await;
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
    let (drawn, frames) = mpsc::unbounded();
    // The shell reports each Review card and Rewrite page once it is on screen. Their keys
    // are caught only after that.
    shell.on_drawn(move |frame| {
        let _ = drawn.unbounded_send(Command::SurfaceDrawn(frame));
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
        frames,
    );
    let addon_notice = gram::updates::addon_mismatch(
        platform.addon_version().await.as_deref(),
        gram_linux::expected_addon_version(),
    );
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
    core.run(commands, |state| {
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
        if let Some(outcome) = fix_outcome(&state)
            && let Some(reply) = pending.lock().unwrap().take()
        {
            let _ = reply.send(outcome);
        }
    })
    .await;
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
    pending: &Mutex<Option<FixReply>>,
    addon_notice: bool,
) -> impl stream::Stream<Item = Command> {
    let triggers = requests.map(move |request| {
        // A write in progress replies before the core polls for the next request.
        let (trigger, reply) = match request {
            Request::Fix(reply) => (Trigger::Fix, Some(reply)),
            Request::Review => (Trigger::Review, None),
            Request::Rewrite => (Trigger::Rewrite, None),
        };
        if let Some(previous) = std::mem::replace(&mut *pending.lock().unwrap(), reply) {
            let _ = previous.send((false, "Fix cancelled".into()));
        }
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
) -> (Option<Command>, impl stream::Stream<Item = Command> + Send) {
    let path = config::default_path();
    if let Some(path) = path.clone() {
        // A key is stored outside the file. Every other control writes one key in it.
        // The Settings window calls this from the UI thread, which is a runtime worker,
        // so the keyring call waits with block_in_place.
        let handle = tokio::runtime::Handle::current();
        let platform = platform.clone();
        let rewriter = rewriter.clone();
        let shared_config = shared_config.clone();
        let cache = cache.clone();
        let view = view.clone();
        shell.on_settings_change(Arc::new(move |change| {
            if let gram_shell::SettingsChange::InstallUpdate(update) = change {
                return if install.unbounded_send(update).is_ok() {
                    Ok(())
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
            tokio::task::block_in_place(|| {
                handle.block_on(async move {
                    let result =
                        rewrite_page::apply(change, &path, platform.clone(), &rewriter, &cache)
                            .await;
                    if result.is_ok()
                        && let Ok(snapshot) = config::load_snapshot(&path)
                    {
                        shared_config.set(snapshot);
                    }
                    let _ = refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
                    result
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
    let mut watcher = path.map(|path| {
        let wakes = config::file_events(&path);
        (ConfigWatcher::new(path).with_hotkey_policy(policy), wakes)
    });
    let initial = watcher
        .as_mut()
        .and_then(|(watcher, _)| apply_watch_update(watcher, &shared_config))
        .and_then(|update| publish_config_update(shell, &view, &dictionary, update));
    let changes = stream::unfold(watcher, |watcher| async move {
        let (mut watcher, mut wakes) = watcher?;
        loop {
            // Each wake means the file may have changed; the watcher compares content.
            wakes.next().await?;
            if let Some(event) = watcher.poll_snapshot() {
                return Some(((event, watcher.current().clone()), Some((watcher, wakes))));
            }
        }
    })
    .filter_map(move |(event, current)| {
        let view = view.clone();
        let platform = platform.clone();
        let rewriter = rewriter.clone();
        let shared_config = shared_config.clone();
        let command = match event {
            WatchUpdate::Update(update) => {
                if matches!(update, Update::Changed(_) | Update::Restored) {
                    shared_config.set(current);
                }
                publish_config_update(shell, &view, &dictionary, update)
            }
            WatchUpdate::RewriteOnly => {
                shared_config.set(current);
                None
            }
        };
        async move {
            // The toggle reaches the core before the Rewrite page is refreshed.
            // A slow key or model lookup must not keep yesterday's check running.
            let view = view.clone();
            let platform = platform.clone();
            let rewriter = rewriter.clone();
            let shared_config = shared_config.clone();
            tokio::spawn(async move {
                let _ = refresh_rewrite(&view, &platform, &rewriter, &shared_config).await;
                rewriter.warm_up().await;
            });
            command
        }
    });
    (initial, changes)
}

fn apply_watch_update(watcher: &mut ConfigWatcher, shared: &SharedConfig) -> Option<Update> {
    match watcher.poll_snapshot()? {
        WatchUpdate::Update(update) => {
            if matches!(update, Update::Changed(_) | Update::Restored) {
                shared.set(watcher.current().clone());
            }
            Some(update)
        }
        WatchUpdate::RewriteOnly => {
            shared.set(watcher.current().clone());
            None
        }
    }
}

/// Fill the Rewrite page from the validated config snapshot and the key store.
/// The page never receives a key.
async fn refresh_rewrite(
    view: &Mutex<SettingsInfo>,
    platform: &Arc<Platform>,
    rewriter: &ConfiguredRewriter,
    shared_config: &SharedConfig,
) -> Result<(), String> {
    let fields = shared_config.get().rewrite;
    let mut rewrite = rewrite_page::view(platform, &fields, false, 0, |name| {
        env::var(name).is_ok_and(|value| !value.trim().is_empty())
    })
    .await
    .map_err(|error| error.to_string())?;
    let mut info = view.lock().unwrap();
    let (installed, bytes) = rewriter.local_status();
    rewrite.model_installed = installed;
    rewrite.model_bytes = bytes;
    rewrite.download = rewrite_page::download_state(rewriter.local_download_snapshot());
    info.rewrite = rewrite;
    gram_shell::publish_settings(info.clone());
    Ok(())
}

fn publish_config_update(
    shell: &gram_shell::Shell,
    view: &Mutex<SettingsInfo>,
    dictionary: &Dictionary,
    update: Update,
) -> Option<Command> {
    let mut view = view.lock().unwrap();
    let command = match update {
        Update::Changed(config) => {
            view.config_error = None;
            if view.config.hotkeys != config.hotkeys {
                view.hotkeys_error = None;
            }
            view.config = config.clone();
            dictionary.replace(config.dictionary.iter().cloned());
            Some(Command::ConfigChanged(config))
        }
        Update::Invalid(error) => {
            view.config_error = Some(error.to_string());
            None
        }
        Update::Restored => {
            view.config_error = None;
            None
        }
    };
    shell.set_settings_info(view.clone());
    command
}

/// Each gram key as the platform reports it.
async fn key_rows(reader: &KeyReader, hotkeys: &Hotkeys) -> Vec<KeyInfo> {
    let live = reader.labels().await;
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

async fn daemon() -> Result<(), String> {
    // Load Correction assets when present; if they are missing or corrupt, start
    // in degraded mode so Rewrites, Settings, and Setup repair stay available.
    let log = DaemonLog::from_env();
    let corrector = match CorrectionAssets::for_installation().and_then(|assets| assets.load()) {
        Ok(corrector) => {
            log.record(
                Level::Info,
                EventCode::Setup,
                &[
                    Field::step(Step::CorrectionAssets),
                    Field::result(Outcome::Ok),
                ],
            );
            SharedCorrector::new(corrector)
        }
        Err(_) => {
            log.record(
                Level::Error,
                EventCode::Error,
                &[
                    Field::step(Step::CorrectionAssets),
                    Field::result(Outcome::Failed),
                ],
            );
            SharedCorrector::unavailable()
        }
    };
    let (finished, mut result) = oneshot::channel();
    let task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
    let task_slot = Arc::clone(&task);
    let shutdown_log = log.clone();
    gram_shell::run(move |shell| {
        let handle = tokio::spawn(async move {
            let result = serve(&shell, corrector, &log).await;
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
    if let Some(handle) = task.lock().unwrap().take() {
        handle.abort();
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

const DAEMON_START_WAIT: std::time::Duration = std::time::Duration::from_secs(45);
const DAEMON_UNREACHABLE: &str =
    "Cannot contact the gram daemon. Start it with systemctl --user start gram.";
const SETTINGS_START_FAILED: &str =
    "Could not start the gram daemon. Run systemctl --user start gram and gram doctor.";

async fn open_settings() -> Result<(), String> {
    match control::open_settings().await {
        Ok(true) => return Ok(()),
        Ok(false) | Err(ControlError::NoReply) => return Err(SETTINGS_START_FAILED.into()),
        Err(ControlError::NoDaemon) => {}
    }
    start_daemon_for_settings().await?;
    match control::open_settings().await {
        Ok(true) => Ok(()),
        _ => Err(SETTINGS_START_FAILED.into()),
    }
}

async fn start_daemon_for_settings() -> Result<(), String> {
    let program = gram_linux::systemctl_program();
    let started = tokio::task::spawn_blocking(move || gram_linux::start_user_unit(&program))
        .await
        .ok()
        .and_then(Result::ok)
        .is_some();
    if !started {
        return Err(SETTINGS_START_FAILED.into());
    }
    control::wait_for_daemon(DAEMON_START_WAIT)
        .await
        .map_err(|_| SETTINGS_START_FAILED.into())
}

/// Flips sounds. The running daemon does it, under the lock Settings saves take. With no daemon
/// running, `gram mute` does the same locked edit of config.toml itself.
async fn mute() -> Result<(), String> {
    match control::mute().await {
        Ok((true, message)) => {
            println!("{message}");
            Ok(())
        }
        Ok((false, reason)) => Err(reason),
        Err(ControlError::NoDaemon) => {
            let path = config::default_path().ok_or("Cannot find config.toml")?;
            let on = config::toggle_sounds(&path).map_err(|error| error.to_string())?;
            println!("{}", mute_message(on));
            Ok(())
        }
        // The daemon may have flipped it; flipping again here could undo that.
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_fix() -> Result<(), String> {
    match control::fix().await {
        Ok((true, summary)) => {
            println!("{summary}");
            Ok(())
        }
        Ok((false, reason)) => Err(reason),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_review() -> Result<(), String> {
    match control::review().await {
        Ok(true) => Ok(()),
        Ok(false) => Err("Review failed".into()),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_rewrite() -> Result<(), String> {
    match control::rewrite().await {
        Ok(true) => Ok(()),
        Ok(false) => Err("Rewrite failed".into()),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

pub(super) async fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [command] if command == "daemon" => daemon().await,
        [command, kind] if command == "trigger" && kind == keys::FIX_COMMAND => trigger_fix().await,
        [command, kind] if command == "trigger" && kind == keys::REVIEW_COMMAND => {
            trigger_review().await
        }
        [command, kind] if command == "trigger" && kind == keys::REWRITE_COMMAND => {
            trigger_rewrite().await
        }
        [command] if command == "settings" => open_settings().await,
        [command] if command == "setup" => gram::setup::run(SetupMode::Fix, false).await,
        [command, flag] if command == "setup" && flag == "--yes" => {
            gram::setup::run(SetupMode::Fix, true).await
        }
        [command] if command == "doctor" => gram::setup::run(SetupMode::Check, false).await,
        [command] if command == "report" => gram::report::run().await,
        [command, rest @ ..] if command == "reset" => match gram::reset::flags(rest) {
            Ok((yes, purge)) => gram::reset::run(yes, purge).await,
            Err(message) => Err(message),
        },
        [command] if command == "mute" => mute().await,
        [command, weights] if command == "install-correction-assets" => {
            CorrectionAssets::for_installation()
                .and_then(|assets| assets.install(Path::new(weights)))
        }
        _ => Err(
            "Usage: gram daemon | gram trigger fix | gram trigger review | gram trigger rewrite | gram settings | gram mute | gram setup [--yes] | gram doctor | gram report | gram version | gram target | gram verify-signature <message> <signature> | gram reset [--purge] [--yes] | gram licenses | gram install-correction-assets <int8-model>"
                .into(),
        ),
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

    #[tokio::test]
    async fn a_rewrite_queued_at_startup_cannot_read_or_send_text_from_a_blocked_app() {
        let config_dir = tempfile::tempdir().unwrap();
        let path = config_dir.path().join("config.toml");
        fs::write(&path, "blocklist = [\"private-chat\"]\n").unwrap();
        let Some(Update::Changed(config)) = ConfigWatcher::new(path).poll() else {
            panic!("expected a startup Blocklist");
        };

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
        let mut field = FakeField::new("A private draft");
        field.app.id = "private-chat".into();
        field.geometry = Some(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: area,
            work_area: area,
        });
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
        };
        assert!(service.rewrite().await);

        let pending = Mutex::new(None);
        let commands = daemon_commands(
            Some(Command::ConfigChanged(config)),
            requests,
            stream::pending(),
            &pending,
            false,
        );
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
    async fn a_second_fix_reaches_the_core_while_the_first_waits_for_a_reply() {
        let (send, mut requests) = mpsc::unbounded();
        let (settings, _settings_requests) = mpsc::unbounded();
        let service = Gram {
            requests: send,
            settings,
            quit: mpsc::unbounded().0,
            config_path: None,
        };
        let mut first = pin!(service.fix());
        assert!(first.as_mut().now_or_never().is_none());
        let Some(Request::Fix(first_reply)) = requests.next().await else {
            panic!("expected the first Fix request");
        };

        let mut second = pin!(service.fix());
        assert!(second.as_mut().now_or_never().is_none());
        let Some(Request::Fix(second_reply)) = requests.next().await else {
            panic!("expected the second Fix request");
        };

        first_reply.send((false, "Fix cancelled".into())).unwrap();
        second_reply.send((true, "1 fixed".into())).unwrap();
        assert_eq!(first.await, (false, "Fix cancelled".into()));
        assert_eq!(second.await, (true, "1 fixed".into()));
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

    #[tokio::test]
    async fn shared_corrector_recovers_on_reload_and_keeps_dictionary() {
        use futures::TryStreamExt;
        use gram_core::{Correction, CorrectionError};

        struct Stub(bool);
        impl Corrector for Stub {
            fn correct<'a>(&'a self, _text: &'a str) -> CorrectionStream<'a> {
                if self.0 {
                    Box::pin(stream::iter([Ok(Correction::new(0..3, "the"))]))
                } else {
                    Box::pin(stream::empty())
                }
            }
        }

        let shared = SharedCorrector::unavailable();
        shared.dictionary().replace(["teh".to_owned()]);
        let err = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(err, CorrectionError::Unavailable);

        shared.replace(CorrectionPipeline::proofbird_only(Stub(true)));
        let skipped = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert!(skipped.is_empty());

        shared.dictionary().replace(std::iter::empty());
        let fixed = shared
            .correct("teh cat")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(fixed, vec![Correction::new(0..3, "the")]);
    }

    #[tokio::test]
    async fn dropping_shared_correction_cancels_the_engine_future() {
        use std::{
            future,
            task::{Context, Poll, Waker},
        };

        struct PendingEngine(Arc<()>);
        impl Corrector for PendingEngine {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                let in_flight = Arc::clone(&self.0);
                Box::pin(stream::once(async move {
                    future::pending::<()>().await;
                    drop(in_flight);
                    Err(gram_core::CorrectionError::Unavailable)
                }))
            }
        }

        let in_flight = Arc::new(());
        let shared = SharedCorrector::new(CorrectionPipeline::proofbird_only(PendingEngine(
            Arc::clone(&in_flight),
        )));
        let mut corrections = shared.correct("text");
        assert_eq!(
            corrections
                .as_mut()
                .poll_next(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        );
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&in_flight), 3);
        drop(corrections);
        assert_eq!(Arc::strong_count(&in_flight), 2);
    }

    #[tokio::test]
    async fn shared_correction_reports_engine_panics_as_errors() {
        struct PanickingEngine;
        impl Corrector for PanickingEngine {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                panic!("engine failed");
            }
        }

        let shared = SharedCorrector::new(CorrectionPipeline::proofbird_only(PanickingEngine));
        let mut corrections = shared.correct("text");
        assert_eq!(
            corrections.next().await,
            Some(Err(gram_core::CorrectionError::Unavailable))
        );
        assert_eq!(corrections.next().await, None);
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

    #[test]
    fn provider_rate_limit_remains_distinct_for_corrections() {
        assert_eq!(
            map_rewrite_error(RewriteError::RateLimited),
            CorrectionError::RateLimited
        );
    }

    #[tokio::test]
    async fn a_prepared_correction_is_answered_by_the_settings_its_source_names() {
        use futures::TryStreamExt;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        struct Unused;
        impl Corrector for Unused {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                panic!("the fast engine is not chosen");
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 8192];
            let _ = socket.read(&mut request).await.unwrap();
            socket
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });

        let mut snap = config::ValidatedConfig::default();
        snap.core.correction_engine = CorrectionEngine::Provider;
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "first-model".into();
        let shared = SharedConfig::new(snap);
        let rewriter = ConfiguredRewriter::from_snapshot(shared.clone(), None);
        let fast = SharedCorrector::new(CorrectionPipeline::proofbird_only(Unused));
        let routed = RoutedCorrector::new(fast, shared.clone(), rewriter);

        let request = routed.prepare("teh dog", Flow::AlwaysOn);
        assert_eq!(request.source, routed.source());

        // The user picks another Provider before the request leaves.
        let mut next = shared.get();
        next.rewrite.provider = gram_shell::RewriteChoice::Local;
        shared.set(next);
        assert_ne!(request.source, routed.source());

        let error = request.corrections.try_collect::<Vec<_>>().await;
        assert_eq!(error, Err(CorrectionError::RateLimited));
    }

    #[tokio::test]
    async fn routed_corrector_switches_between_fast_local_llm_and_provider() {
        use futures::TryStreamExt;
        use gram_core::Correction;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };

        struct FastStub;
        impl Corrector for FastStub {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                Box::pin(stream::iter([Ok(Correction::new(0..3, "The"))]))
            }
        }

        // Mock OpenAI-compatible SSE server returning a copy-edited passage.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_body = Arc::new(Mutex::new(String::new()));
        let seen_body_server = Arc::clone(&seen_body);
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if let Some(split) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..split]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if request.len() >= split + 4 + content_len {
                        break;
                    }
                }
            }
            *seen_body_server.lock().unwrap() = String::from_utf8_lossy(&request).into_owned();
            let sse = concat!(
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"The people jump every time they're working with GrammarWord.\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let fast = SharedCorrector::new(CorrectionPipeline::proofbird_only(FastStub));
        fast.dictionary().replace(["gramword".to_owned()]);
        let mut snap = config::ValidatedConfig::default();
        snap.rewrite.provider = gram_shell::RewriteChoice::LlamaCpp;
        snap.rewrite.endpoint = format!("http://{addr}/v1");
        snap.rewrite.model = "test-model".into();
        let shared_config = SharedConfig::new(snap);
        let rewriter = ConfiguredRewriter::from_snapshot(shared_config.clone(), None);
        let routed = RoutedCorrector::new(fast, shared_config.clone(), rewriter);

        // 1. Default `Fast` uses the fast pipeline.
        let fast_edits = routed
            .correct("teh dog")
            .try_collect::<Vec<_>>()
            .await
            .unwrap();
        assert_eq!(fast_edits, vec![Correction::new(0..3, "The")]);

        // 2. `LocalLlm` without a local model returns Unavailable cleanly.
        let mut next = shared_config.get();
        next.core.correction_engine = CorrectionEngine::LocalLlm;
        shared_config.set(next);
        let local_err = routed
            .correct("teh dog")
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(local_err, CorrectionError::Unavailable);

        // 3. `Provider` streams from the configured Rewrite provider and applies diff + Dictionary.
        let mut next = shared_config.get();
        next.core.correction_engine = CorrectionEngine::Provider;
        shared_config.set(next);
        let input = "Teh people jumps eveytime their working with GramWord.";
        let provider_edits = routed.correct(input).try_collect::<Vec<_>>().await.unwrap();
        let mut out = input.to_owned();
        for edit in provider_edits.into_iter().rev() {
            out.replace_range(edit.range, &edit.replacement);
        }
        assert_eq!(
            out,
            "The people jump every time they're working with GramWord."
        );
        let body = seen_body.lock().unwrap().clone();
        // The benchmarked plain prompt (docs/correction-benchmark.md), not a reworded one.
        assert!(
            body.contains(
                "Correct spelling, grammar, and punctuation in the user's text. Make only necessary changes. Keep names, numbers, links, code and Markdown unchanged. Output only the full corrected text, with no introduction or explanation."
            ),
            "{body}"
        );
        assert!(body.contains("\"temperature\":0.0"), "{body}");
        let (_, json) = body.split_once("\r\n\r\n").unwrap();
        let payload: serde_json::Value = serde_json::from_str(json).unwrap();
        // A remote server also gets room for the model to think.
        assert_eq!(payload["max_tokens"], 64 + input.len().div_ceil(2) + 8_192);

        // 4. Oversized input (> 4,000 bytes) is rejected before contacting the provider.
        let oversized = "a".repeat(LLM_CORRECTION_INPUT_LIMIT + 1);
        let oversize_err = routed
            .correct(&oversized)
            .try_collect::<Vec<_>>()
            .await
            .unwrap_err();
        assert_eq!(oversize_err, CorrectionError::InvalidOutput);
    }
}
