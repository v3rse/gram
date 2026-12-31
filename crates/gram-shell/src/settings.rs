//! The Settings window: a sidebar of sections beside a content panel.
//!
//! The window is created when the user opens Settings and destroyed when they close it
//! (ADR 0001). It edits `config.toml`: a change is handed to the daemon, which writes the file;
//! the daemon's file watcher then applies it like any hand edit. [`sections`] says which entry
//! each sidebar section holds.

mod feedback;
pub use feedback::{Feedback, OnFeedback};
mod hotkeys;
mod labs;
mod onboarding;
mod pages;
mod rewrite;
#[cfg(test)]
mod screenshots;
mod search;
mod sections;
mod setup;
mod theme;
mod writing;

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use gram_core::{
    Chord, Config, CorrectionEngine, HotkeyOverrides, HotkeyPolicy, Hotkeys, LocalModelTier,
    OnboardingFlow, OnboardingStep, Pause, PracticePhase, SetupView, SurfaceError, SurfaceTheme,
    TextFix, Trigger,
};
pub(crate) use sections::Page;

use rune::{
    AppSpec, Color, Cx, El, ScrollSpec, TextEdit, TextStyle, Tx, col, color::srgb_decode, el, row,
    spacer, text,
};

/// One gram key as read back from the system, for the General page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    pub trigger: Trigger,
    /// The key as the system reports it, or `None` when it is not set up.
    pub label: Option<String>,
    /// The system could not be asked, so `label` says nothing.
    pub unreadable: bool,
    /// A line the user can paste into their Hyprland config to bind the configured shortcut.
    pub bind_line: Option<String>,
}

/// An app with an open window, for the Blocklist picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenApp {
    /// The platform's app ID, as the Blocklist matches it.
    pub id: String,
    pub name: String,
}

/// The licences of every package gram is built from, generated at build time from the
/// dependency list, project notices and Rune's MIT notice.
pub const THIRD_PARTY_LICENSES: &str =
    include_str!(concat!(env!("OUT_DIR"), "/THIRD_PARTY_LICENSES.txt"));

/// Where Rewrites run. Stored in config.toml as `provider`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RewriteChoice {
    #[default]
    Local,
    OpenAi,
    Google,
    OpenRouter,
    Ollama,
    LlamaCpp,
    Anthropic,
    OpenCode,
}

#[cfg(not(feature = "local-only"))]
impl RewriteChoice {
    pub const ALL: [Self; 8] = [
        Self::Local,
        Self::OpenAi,
        Self::Google,
        Self::OpenRouter,
        Self::Ollama,
        Self::LlamaCpp,
        Self::Anthropic,
        Self::OpenCode,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::OpenAi => "openai",
            Self::Google => "google",
            Self::OpenRouter => "openrouter",
            Self::Ollama => "ollama",
            Self::LlamaCpp => "llama_cpp",
            Self::Anthropic => "anthropic",
            Self::OpenCode => "opencode",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::OpenAi => "OpenAI",
            Self::Google => "Google",
            Self::OpenRouter => "OpenRouter",
            Self::Ollama => "Ollama",
            Self::LlamaCpp => "llama.cpp",
            Self::Anthropic => "Anthropic",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.id() == text)
    }

    /// A key the user types. OpenCode finds its own sign-in. Local needs none.
    pub fn uses_key(self) -> bool {
        !matches!(self, Self::Local | Self::OpenCode)
    }

    pub fn uses_endpoint(self) -> bool {
        self.uses_key()
    }

    /// The environment variable that overrides a stored key, when this provider has one.
    pub fn env_var(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("GRAM_OPENAI_API_KEY"),
            Self::Google => Some("GRAM_GOOGLE_API_KEY"),
            Self::OpenRouter => Some("GRAM_OPENROUTER_API_KEY"),
            Self::Ollama => Some("GRAM_OLLAMA_API_KEY"),
            Self::LlamaCpp => Some("GRAM_LLAMA_CPP_API_KEY"),
            Self::Anthropic => Some("GRAM_ANTHROPIC_API_KEY"),
            Self::Local | Self::OpenCode => None,
        }
    }
}

/// Progress state of the daemon-owned local model download (GRAM-67).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LocalDownloadState {
    #[default]
    Idle,
    Downloading {
        done: u64,
        total: u64,
    },
    Failed(String),
}

/// What the Models page shows. The key itself is never here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewriteView {
    pub provider: RewriteChoice,
    pub endpoint: String,
    pub model: String,
    pub local_model: LocalModelTier,
    pub idle_minutes: u64,
    pub key_read_only: bool,
    pub key_present: bool,
    pub keyring_available: bool,
    /// "stored in your system keyring", the file warning, or the environment-variable line.
    pub key_line: String,
    /// Set when the keyring has no password.
    pub key_note: String,
    pub model_installed: bool,
    /// All downloaded tiers and the shared runtime, counted once.
    pub model_bytes: u64,
    pub ready_models: Vec<LocalModelTier>,
    /// Missing files for the selected local Rewrite provider, from the installer.
    pub offer: Option<gram_core::DownloadOffer>,
    pub download: LocalDownloadState,
}

impl Default for RewriteView {
    fn default() -> Self {
        Self {
            provider: RewriteChoice::Local,
            endpoint: String::new(),
            model: String::new(),
            local_model: LocalModelTier::default(),
            idle_minutes: 15,
            key_read_only: false,
            key_present: false,
            keyring_available: true,
            key_line: String::new(),
            key_note: String::new(),
            model_installed: false,
            model_bytes: 0,
            ready_models: Vec::new(),
            offer: None,
            download: LocalDownloadState::Idle,
        }
    }
}

/// What the daemon tells the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsInfo {
    pub config_path: String,
    /// Why the file could not be read or written, if it could not. The last good config stays
    /// in force.
    pub config_error: Option<String>,
    pub config: Config,
    pub last_telemetry_event: Option<String>,
    /// The saved list gained a built-in privacy protection since the last Blocklist edit.
    pub blocklist_defaults_added: bool,
    pub keys: Vec<KeyInfo>,
    /// The platform's shortcut rules. Without them the page offers no shortcuts to change.
    pub hotkey_policy: Option<HotkeyPolicy>,
    /// Why the last "Apply to Hyprland" did not take.
    pub hotkeys_error: Option<String>,
    /// The open windows the user asked to see: `None` until they ask, then the list or why it
    /// could not be read.
    pub open_apps: Option<Result<Vec<OpenApp>, String>>,
    /// The Setup page. Empty until the daemon has checked.
    pub setup: SetupView,
    /// File and session changes the Setup page is showing. The last one with `needs_yes`
    /// waits for Allow or Not now.
    pub setup_changes: Vec<ShownChange>,
    /// App launcher changes the user can approve independently of the full setup.
    pub desktop_setup: Vec<gram_core::DesktopSetupApp>,
    pub desktop_setup_result: Option<Result<String, String>>,
    pub rewrite: RewriteView,
    /// A newer build passed the signature check. Nothing is installed until the user clicks.
    pub available_update: Option<AvailableUpdate>,
}

impl SettingsInfo {
    /// The shortcuts in force: the platform's defaults with the user's choices over them.
    pub(crate) fn hotkeys(&self) -> Option<Hotkeys> {
        self.hotkey_policy
            .map(|policy| policy.resolve(&self.config.hotkeys))
    }

    /// The service Always-on sends text to after each pause, or `None` when checks stay on
    /// this machine. Anything that offers Always-on must name it.
    pub fn always_on_sends_to(&self) -> Option<&'static str> {
        #[cfg(feature = "local-only")]
        {
            None
        }
        #[cfg(not(feature = "local-only"))]
        {
            (self.config.correction_engine == CorrectionEngine::Provider
                && self.rewrite.provider != RewriteChoice::Local)
                .then(|| self.rewrite.provider.label())
        }
    }

    /// Models and Writing show the Corrections and Rewrite notices together.
    /// General shows this notice next to the Correction engine choice.
    pub(crate) fn corrections_notice(&self) -> Option<String> {
        #[cfg(feature = "local-only")]
        {
            None
        }
        #[cfg(not(feature = "local-only"))]
        {
            self.always_on_sends_to().map(|service| {
                let action = if self.config.instant_spelling_only_fix {
                    "Review sends"
                } else {
                    "Corrections send"
                };
                format!("{action} text to {service}. With Quiet hints, gram also sends it each time you pause.")
            })
        }
    }

    /// The notice for a Rewrite Provider that is not on this machine.
    #[cfg(not(feature = "local-only"))]
    pub(crate) fn rewrite_notice(&self) -> Option<String> {
        let provider = self.rewrite.provider;
        (provider != RewriteChoice::Local).then(|| {
            format!(
                "Rewrite sends the text you rewrite to {}.",
                provider.label()
            )
        })
    }
}

/// The offer Settings shows. The Install click carries both fields, so a click
/// on an offer that has since been replaced installs nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    pub sha256_hex: String,
}

/// One change the Setup page shows before gram writes it or restarts something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownChange {
    pub path: Option<String>,
    pub preview: String,
    pub needs_yes: bool,
    /// Which prompt this change belongs to. Allow and Decline carry the same number.
    pub seq: u64,
}

/// What the Setup page asks the daemon to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupAction {
    Fix(String),
    EnableTextAccess(gram_core::DesktopSetupApp),
    Advance,
    Back,
    /// Start the guided steps again.
    RunAgain,
    /// `seq` is the prompt that was on screen when the button was drawn.
    Allow(u64),
    Decline(u64),
    /// The Settings window opened (`true`) or closed (`false`).
    Visible(bool),
    /// Bind the changed shortcuts. Carries the set the page showed.
    ApplyHotkeys(Hotkeys),
}

/// Hands a Setup action to the daemon. Consent answers go here too.
pub type OnSetup = Arc<dyn Fn(SetupAction) + Send + Sync>;
/// Fixes the practice sentence inside gram's own window using the real Correction pipeline.
pub type OnPractice = Arc<dyn Fn(&str) -> Result<Option<TextFix>, SurfaceError> + Send + Sync>;
/// Checks the practice text with the local spelling engine alone, for live spelling in
/// Writing → Try it here. Returns corrections in UTF-8 bytes of the text.
pub type OnPracticeSpelling =
    Arc<dyn Fn(&str) -> Result<Vec<gram_core::Correction>, SurfaceError> + Send + Sync>;
/// Called with the info each time it changes, while it is locked. It must not block or publish.
pub type OnPublish = Arc<dyn Fn(&SettingsInfo) + Send + Sync>;

/// The value selected in one Settings control.
#[derive(Clone, PartialEq, Eq)]
pub enum SettingsChange {
    OpenConfigFolder,
    LaunchAtLogin(bool),
    Sounds(bool),
    Telemetry(bool),
    ResetTelemetryId,
    Theme(SurfaceTheme),
    UpdateCheck(bool),
    AlwaysOn(bool),
    /// Live spelling in Writing → Try it here only.
    LiveSpellingPractice(bool),
    LiveSpellingOtherApps(bool),
    ClickToRevert(bool),
    PreCheckedChecklist(bool),
    PeekBeforeFix(bool),
    InstantSpellingOnlyFix(bool),
    WarmUpOnStartup(bool),
    SpeculativeDecoding(bool),
    Pause(Pause),
    CorrectionEngine(CorrectionEngine),
    /// A new shortcut for one action.
    Hotkey(Trigger, Chord),
    /// Back to the platform's default shortcuts.
    ResetHotkeys,
    /// Words are one word each; the daemon stores them in lowercase.
    AddDictionaryWord(String),
    RemoveDictionaryWord(String),
    AddBlockedApp(String),
    /// Every ID of one app, removed together.
    RemoveBlockedApps(Vec<String>),
    RewriteProvider(RewriteChoice),
    /// Empty means "use the provider's default endpoint".
    RewriteEndpoint(String),
    /// Empty means the provider's own default model, where it has one.
    RewriteModel(String),
    LocalModel(LocalModelTier),
    /// Minutes before the local model unloads. Zero keeps it loaded.
    IdleMinutes(u64),
    /// A key the user typed for `provider`. The daemon stores it outside config.toml.
    /// Debug prints `<redacted>` in place of the key.
    StoreApiKey(RewriteChoice, String),
    /// Store an API key in the `0600` file fallback after the user explicitly confirmed
    /// saving without a system keyring. Debug prints `<redacted>` in place of the key.
    StoreApiKeyInFile(RewriteChoice, String),
    DownloadLocalModel(LocalModelTier),
    CancelLocalModelDownload,
    DeleteLocalModel,
    /// Install the verified update Settings showed. This is not written to config.toml.
    InstallUpdate(AvailableUpdate),
}

impl SettingsChange {
    pub fn writes_config(&self) -> bool {
        !matches!(
            self,
            Self::StoreApiKey(_, _)
                | Self::StoreApiKeyInFile(_, _)
                | Self::DownloadLocalModel(_)
                | Self::CancelLocalModelDownload
                | Self::DeleteLocalModel
                | Self::InstallUpdate(_)
                | Self::OpenConfigFolder
        )
    }
}

impl fmt::Debug for SettingsChange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenConfigFolder => formatter.write_str("OpenConfigFolder"),
            Self::LaunchAtLogin(on) => formatter.debug_tuple("LaunchAtLogin").field(on).finish(),
            Self::Theme(theme) => formatter.debug_tuple("Theme").field(theme).finish(),
            Self::Telemetry(on) => formatter.debug_tuple("Telemetry").field(on).finish(),
            Self::ResetTelemetryId => formatter.write_str("ResetTelemetryId"),
            Self::Sounds(on) => formatter.debug_tuple("Sounds").field(on).finish(),
            Self::UpdateCheck(on) => formatter.debug_tuple("UpdateCheck").field(on).finish(),
            Self::AlwaysOn(on) => formatter.debug_tuple("AlwaysOn").field(on).finish(),
            Self::LiveSpellingPractice(on) => formatter
                .debug_tuple("LiveSpellingPractice")
                .field(on)
                .finish(),
            Self::LiveSpellingOtherApps(on) => formatter
                .debug_tuple("LiveSpellingOtherApps")
                .field(on)
                .finish(),
            Self::ClickToRevert(on) => formatter.debug_tuple("ClickToRevert").field(on).finish(),
            Self::PreCheckedChecklist(on) => formatter
                .debug_tuple("PreCheckedChecklist")
                .field(on)
                .finish(),
            Self::PeekBeforeFix(on) => formatter.debug_tuple("PeekBeforeFix").field(on).finish(),
            Self::InstantSpellingOnlyFix(on) => formatter
                .debug_tuple("InstantSpellingOnlyFix")
                .field(on)
                .finish(),
            Self::WarmUpOnStartup(on) => {
                formatter.debug_tuple("WarmUpOnStartup").field(on).finish()
            }
            Self::SpeculativeDecoding(on) => formatter
                .debug_tuple("SpeculativeDecoding")
                .field(on)
                .finish(),
            Self::Pause(pause) => formatter.debug_tuple("Pause").field(pause).finish(),
            Self::CorrectionEngine(engine) => formatter
                .debug_tuple("CorrectionEngine")
                .field(engine)
                .finish(),
            Self::Hotkey(trigger, chord) => write!(formatter, "Hotkey({trigger:?}, {chord})"),
            Self::ResetHotkeys => formatter.write_str("ResetHotkeys"),
            Self::AddDictionaryWord(word) => formatter
                .debug_tuple("AddDictionaryWord")
                .field(word)
                .finish(),
            Self::RemoveDictionaryWord(word) => formatter
                .debug_tuple("RemoveDictionaryWord")
                .field(word)
                .finish(),
            Self::AddBlockedApp(app) => formatter.debug_tuple("AddBlockedApp").field(app).finish(),
            Self::RemoveBlockedApps(apps) => formatter
                .debug_tuple("RemoveBlockedApps")
                .field(apps)
                .finish(),
            Self::RewriteProvider(provider) => formatter
                .debug_tuple("RewriteProvider")
                .field(provider)
                .finish(),
            Self::RewriteEndpoint(endpoint) => formatter
                .debug_tuple("RewriteEndpoint")
                .field(endpoint)
                .finish(),
            Self::RewriteModel(model) => {
                formatter.debug_tuple("RewriteModel").field(model).finish()
            }
            Self::LocalModel(tier) => formatter.debug_tuple("LocalModel").field(tier).finish(),
            Self::IdleMinutes(minutes) => {
                formatter.debug_tuple("IdleMinutes").field(minutes).finish()
            }
            Self::StoreApiKey(provider, _key) => {
                write!(formatter, "StoreApiKey({provider:?}, <redacted>)")
            }
            Self::StoreApiKeyInFile(provider, _key) => {
                write!(formatter, "StoreApiKeyInFile({provider:?}, <redacted>)")
            }
            Self::DownloadLocalModel(tier) => formatter
                .debug_tuple("DownloadLocalModel")
                .field(tier)
                .finish(),
            Self::CancelLocalModelDownload => formatter.write_str("CancelLocalModelDownload"),
            Self::DeleteLocalModel => formatter.write_str("DeleteLocalModel"),
            Self::InstallUpdate(update) => write!(formatter, "InstallUpdate({update:?})"),
        }
    }
}

/// The result of saving a Settings change. The daemon publishes file settings when it reloads.
pub enum SettingsSave {
    Applied,
    AwaitingReload,
}

/// Saves a Settings change. The error is shown in the window.
pub type OnChange = Arc<dyn Fn(SettingsChange) -> Result<SettingsSave, String> + Send + Sync>;

/// Asks the daemon for the apps with an open window. It answers through [`SettingsInfo`].
pub type OnListApps = Arc<dyn Fn() + Send + Sync>;

pub(crate) const SIZE: (f32, f32) = (980.0, 760.0);
pub(crate) const MIN_SIZE: (f32, f32) = (860.0, 560.0);
const SIDEBAR_WIDTH: f32 = 220.0;
const SIDEBAR_PADDING: f32 = 12.0;
const CONTENT_PADDING: f32 = 32.0;
// Rune draws under AppKit's transparent titlebar. Its titlebar_inset() is a width,
// so reserve the top 36 points separately for the buttons and their drag area.
const MACOS_TITLEBAR_HEIGHT: f32 = 36.0;
/// Room inside the scroll view so it does not clip a control's focus ring.
const RING_ROOM: f32 = 4.0;
const REFRESH: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Shared {
    release_errors: Vec<(Trigger, String)>,
    info: SettingsInfo,
    on_change: Option<OnChange>,
    on_list_apps: Option<OnListApps>,
    on_setup: Option<OnSetup>,
    on_practice: Option<OnPractice>,
    on_practice_spelling: Option<OnPracticeSpelling>,
    on_publish: Option<OnPublish>,
    on_theme: Option<Box<dyn Fn(SurfaceTheme) + Send>>,
    /// None while closed. Keep focus and the pending press under the same lock.
    fix_target: Option<FixTarget>,
    #[cfg(any(target_os = "macos", test))]
    on_fix_target_change: Option<Box<dyn Fn() + Send>>,
    /// One offered Fix shortcut, waiting for the Settings window's poll.
    practice_fix: Option<PracticeFixRequest>,
    version: u64,
    show_setup: bool,
    show_feedback: bool,
    on_feedback: Option<OnFeedback>,
    pending_first_run: bool,
}

/// How long an offered Fix shortcut stays answerable. The window drops anything older,
/// so a press whose reply window has passed never applies late and is not forwarded.
const PRACTICE_FIX_STALE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum FixTarget {
    Desktop,
    Settings,
    Practice,
    Writing,
}

/// A Fix shortcut the daemon offered to the Settings window.
struct PracticeFixRequest {
    target: FixTarget,
    queued_at: Instant,
    reply: std::sync::mpsc::Sender<super::PracticeFixAnswer>,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Mutex::default);

/// A layout change can change the displayed keys even when all bindings survive.
#[cfg(target_os = "macos")]
pub(crate) fn refresh_key_labels(errors: &[(Trigger, String)]) {
    let mut shared = SHARED.lock().unwrap();
    shared.release_errors = errors.to_vec();
    shared.version += 1;
}

/// Publish new info for an open or future Settings window.
pub(crate) fn publish(info: SettingsInfo) {
    let mut shared = SHARED.lock().unwrap();
    if shared.info != info {
        if shared.info.config.theme != info.config.theme
            && let Some(redraw) = &shared.on_theme
        {
            redraw(info.config.theme);
        }
        shared.info = info;
        shared.version += 1;
        if let Some(observe) = &shared.on_publish {
            observe(&shared.info);
        }
    }
}

pub(super) fn set_on_theme(redraw: impl Fn(SurfaceTheme) + Send + 'static) {
    let mut shared = SHARED.lock().unwrap();
    redraw(shared.info.config.theme);
    shared.on_theme = Some(Box::new(redraw));
}

pub(crate) fn set_on_publish(on_publish: OnPublish) {
    let mut shared = SHARED.lock().unwrap();
    on_publish(&shared.info);
    shared.on_publish = Some(on_publish);
}

pub(crate) fn set_on_change(on_change: OnChange) {
    SHARED.lock().unwrap().on_change = Some(on_change);
}

pub(crate) fn set_on_list_apps(on_list_apps: OnListApps) {
    SHARED.lock().unwrap().on_list_apps = Some(on_list_apps);
}

pub(crate) fn set_on_setup(on_setup: OnSetup) {
    SHARED.lock().unwrap().on_setup = Some(on_setup);
}

pub(crate) fn set_on_practice(on_practice: OnPractice) {
    SHARED.lock().unwrap().on_practice = Some(on_practice);
}

pub(crate) fn set_on_practice_spelling(on_practice_spelling: OnPracticeSpelling) {
    SHARED.lock().unwrap().on_practice_spelling = Some(on_practice_spelling);
}

impl Shared {
    fn drop_practice_fix(&mut self) {
        if let Some(stale) = self.practice_fix.take() {
            let _ = stale.reply.send(super::PracticeFixAnswer::Drop);
        }
    }

    fn set_fix_target(&mut self, target: FixTarget) {
        if self.fix_target.is_some_and(|old| old != target) {
            self.change_fix_target(Some(target));
        }
    }

    fn change_fix_target(&mut self, target: Option<FixTarget>) {
        // Even a switch away and back before the next poll cancels the press.
        self.drop_practice_fix();
        self.fix_target = target;
        #[cfg(any(target_os = "macos", test))]
        if let Some(changed) = &self.on_fix_target_change {
            changed();
        }
    }
}

/// Rune queues Carbon activations and AppHandle updates on the same host FIFO.
/// Mark a target change immediately, then clear its mark in that FIFO. An earlier
/// activation sees a pending change even if focus has already switched back.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn guard_native_fix(
    fire: impl Fn(Trigger),
    enqueue: impl Fn(Box<dyn FnOnce() + Send>) + Send + 'static,
) -> impl Fn(Trigger) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pending = Arc::new(AtomicUsize::new(0));
    let changes = pending.clone();
    SHARED.lock().unwrap().on_fix_target_change = Some(Box::new(move || {
        changes.fetch_add(1, Ordering::Relaxed);
        let changes = changes.clone();
        enqueue(Box::new(move || {
            changes.fetch_sub(1, Ordering::Relaxed);
        }));
    }));
    move |trigger| {
        if trigger != Trigger::Fix || pending.load(Ordering::Relaxed) == 0 {
            fire(trigger);
        }
    }
}

/// Bind the press to the focused target now, before the next Settings poll.
pub(crate) fn queue_practice_fix() -> Option<super::PracticeFix> {
    let mut shared = SHARED.lock().unwrap();
    let target = shared.fix_target?;
    shared.drop_practice_fix();
    let (send, reply) = std::sync::mpsc::channel();
    shared.practice_fix = Some(PracticeFixRequest {
        target,
        queued_at: Instant::now(),
        reply: send,
    });
    Some(super::PracticeFix { reply })
}

pub(crate) fn request_feedback() {
    SHARED.lock().unwrap().show_feedback = true;
}

pub(crate) fn set_on_feedback(prepare: OnFeedback) {
    SHARED.lock().unwrap().on_feedback = Some(prepare);
}

pub(crate) fn request_first_run() {
    SHARED.lock().unwrap().pending_first_run = true;
}

/// Applies the offline spelling rules used by Practice without needing a running daemon.
fn offline_practice_edits(passage: &str) -> Result<Option<gram_core::TextFix>, SurfaceError> {
    let mut edits = Vec::new();
    for (bad, good) in [("teh", "the"), ("runing", "running")] {
        let mut search_from = 0;
        while let Some(offset) = passage[search_from..].find(bad) {
            let start = search_from + offset;
            let end = start + bad.len();
            let before_ok = start == 0
                || !passage[..start]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            let after_ok = end == passage.len()
                || !passage[end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric);
            if before_ok && after_ok {
                edits.push(gram_core::Correction::new(start..end, good));
            }
            search_from = end;
        }
    }
    gram_core::apply_corrections_to_text(passage, edits)
}

/// The offline rules above as plain corrections, for live spelling in the preview.
fn offline_practice_spelling(passage: &str) -> Result<Vec<gram_core::Correction>, SurfaceError> {
    Ok(offline_practice_edits(passage)?
        .map(|fix| fix.undo.original_corrections())
        .unwrap_or_default())
}

/// Configures the standalone Settings preview to open at Welcome when
/// `GRAM_SETTINGS_PREVIEW_ONBOARDING` is set.
pub(crate) fn prepare_onboarding_preview() -> bool {
    set_on_practice(Arc::new(offline_practice_edits));
    set_on_practice_spelling(Arc::new(offline_practice_spelling));
    if std::env::var_os("GRAM_SETTINGS_PREVIEW_ONBOARDING").is_none() {
        return false;
    }
    request_first_run();
    true
}

/// Tell the daemon the Settings window opened or closed, so it checks only while the window is up.
pub(crate) fn settings_visibility(open: bool) {
    let mut shared = SHARED.lock().unwrap();
    if shared.fix_target.is_some() == open {
        return;
    }
    shared.change_fix_target(open.then_some(FixTarget::Settings));
    if let Some(send) = &shared.on_setup {
        send(SetupAction::Visible(open));
    }
}

/// A request for a window that is already open. A first run, or a check that is failing ("setup
/// needed" in the tray), moves it to Help & Troubleshooting; otherwise it stays where it is.
pub(crate) fn show_setup(first_run: bool) {
    let mut shared = SHARED.lock().unwrap();
    shared.show_setup |= first_run || shared.info.setup.attention;
}

/// Settings opens on Help & Troubleshooting when a check is failing, and on General otherwise.
pub(crate) fn opening_page(attention: bool) -> Page {
    if attention { Page::Help } else { Page::General }
}

pub(crate) struct Model {
    pub(crate) window_generation: u64,
    feedback: Box<feedback::Dialog>,
    release_errors: Vec<(Trigger, String)>,
    pub(crate) page: Page,
    pub(crate) info: SettingsInfo,
    pub(crate) onboarding: OnboardingFlow,
    on_change: Option<OnChange>,
    on_list_apps: Option<OnListApps>,
    on_setup: Option<OnSetup>,
    on_practice: Option<OnPractice>,
    on_practice_spelling: Option<OnPracticeSpelling>,
    seen: u64,
    pub(crate) dictionary_input: TextEdit,
    pub(crate) app_input: TextEdit,
    pub(crate) practice: TextEdit,
    #[cfg(not(feature = "local-only"))]
    pub(crate) key_input: TextEdit,
    #[cfg(not(feature = "local-only"))]
    pub(crate) endpoint_input: TextEdit,
    #[cfg(not(feature = "local-only"))]
    pub(crate) model_input: TextEdit,
    pub(crate) idle_input: TextEdit,
    window_focused: bool,
    writing_practice: writing::Practice,
    theme_preview: Option<Instant>,
    /// The view also knows Rune's system preference. Share it with the preview timer.
    preview_reduced: std::cell::Cell<bool>,
    search_input: TextEdit,
    search_destination: Option<&'static str>,
    /// Why the last Dictionary, Blocklist or Rewrite entry was not accepted.
    pub(crate) list_error: Option<String>,
    /// The open-window list is showing in Privacy & Apps.
    pub(crate) picking: bool,
    /// Waiting for explicit user confirmation to save an API key in the plaintext file fallback.
    #[cfg(not(feature = "local-only"))]
    pub(crate) confirm_file_key: bool,
    /// Setup step IDs whose "Technical details" block is currently expanded.
    pub(crate) expanded_details: HashSet<String>,
    /// Setup step IDs where the user clicked Fix, so a failed or declined fix shows why.
    pub(crate) attempted_fix: HashSet<String>,
    /// The shortcut the General page is waiting for the user to press.
    pub(crate) recording: Option<Trigger>,
    /// Override or cached reduced-motion preference.
    pub(crate) reduced_motion: bool,
    /// macOS shows its Accessibility check in the onboarding sheet.
    guided_accessibility_setup: bool,
    /// Explicit choice for this run of onboarding, pending Continue.
    assistance_draft: Option<bool>,
    /// Pending initial focus on Welcome's Continue button when the window mounts or reopens.
    focus_welcome_continue: bool,
}

impl Model {
    pub(crate) fn new(first_run: bool) -> Self {
        let mut shared = SHARED.lock().unwrap();
        let practice_text = shared.info.setup.practice.clone();
        let start_intro = std::mem::take(&mut shared.pending_first_run);
        // The default snapshot has no steps while the setup checks are still running.
        let setup_completed = !shared.info.setup.steps.is_empty() && !shared.info.setup.guided;
        Self {
            window_generation: 0,
            feedback: Box::default(),
            release_errors: shared.release_errors.clone(),
            page: opening_page(first_run || start_intro || shared.info.setup.attention),
            info: shared.info.clone(),
            onboarding: OnboardingFlow::new(start_intro, setup_completed),
            on_change: shared.on_change.clone(),
            on_list_apps: shared.on_list_apps.clone(),
            on_setup: shared.on_setup.clone(),
            on_practice: shared.on_practice.clone(),
            on_practice_spelling: shared.on_practice_spelling.clone(),
            seen: shared.version,
            dictionary_input: TextEdit::new(""),
            app_input: TextEdit::new(""),
            practice: TextEdit::new(&practice_text),
            #[cfg(not(feature = "local-only"))]
            key_input: TextEdit::new(""),
            #[cfg(not(feature = "local-only"))]
            endpoint_input: TextEdit::new(""),
            #[cfg(not(feature = "local-only"))]
            model_input: TextEdit::new(""),
            idle_input: TextEdit::new(""),
            window_focused: true,
            writing_practice: writing::Practice::default(),
            theme_preview: None,
            preview_reduced: Default::default(),
            search_input: TextEdit::new(""),
            search_destination: None,
            list_error: None,
            picking: false,
            #[cfg(not(feature = "local-only"))]
            confirm_file_key: false,
            expanded_details: HashSet::new(),
            attempted_fix: HashSet::new(),
            recording: None,
            reduced_motion: crate::platform::prefers_reduced_motion(),
            guided_accessibility_setup: cfg!(target_os = "macos"),
            assistance_draft: None,
            focus_welcome_continue: start_intro,
        }
    }

    /// Show a section, and drop what was half done on the one left behind.
    pub(crate) fn go_to(&mut self, page: Page, tx: &mut Tx) {
        // Replace the panel and selection together, without Rune's default crossfade.
        tx.instant();
        self.page = page;
        self.theme_preview = None;
        if page == Page::Theme {
            theme::start_preview(self, tx);
        }
        self.search_input = TextEdit::new("");
        self.search_destination = None;
        self.list_error = None;
        self.picking = false;
        #[cfg(not(feature = "local-only"))]
        {
            self.confirm_file_key = false;
        }
        self.recording = None;
    }

    fn setup_action(&self, action: SetupAction) {
        if let Some(send) = &self.on_setup {
            send(action);
        }
    }

    /// Hand an edited config or side-effecting action to the daemon. File edits show the
    /// snapshot the daemon publishes after reloading. Returns whether the handler accepted it.
    fn change(&mut self, change: SettingsChange) -> bool {
        let is_config_write = change.writes_config();
        if let Some(write) = &self.on_change {
            match write(change.clone()) {
                Ok(SettingsSave::AwaitingReload) => {
                    self.info.config_error = None;
                    return true;
                }
                Ok(SettingsSave::Applied) => {}
                Err(error) => {
                    if is_config_write {
                        self.info.config_error = Some(error);
                    } else {
                        self.list_error = Some(error);
                    }
                    return false;
                }
            }
        }
        let config = &mut self.info.config;
        match change {
            SettingsChange::LaunchAtLogin(on) => config.launch_at_login = on,
            SettingsChange::Theme(theme) => config.theme = theme,
            SettingsChange::Telemetry(on) => {
                config.telemetry.enabled = on;
                self.info.last_telemetry_event = None;
            }
            SettingsChange::ResetTelemetryId => self.info.last_telemetry_event = None,
            SettingsChange::Sounds(on) => config.sounds = on,
            SettingsChange::UpdateCheck(on) => config.update_check = on,
            SettingsChange::AlwaysOn(on) => config.always_on = on,
            SettingsChange::LiveSpellingPractice(on) => config.live_spelling_practice = on,
            SettingsChange::LiveSpellingOtherApps(on) => config.live_spelling_other_apps = on,
            SettingsChange::ClickToRevert(on) => config.click_to_revert = on,
            SettingsChange::PreCheckedChecklist(on) => config.pre_checked_checklist = on,
            SettingsChange::PeekBeforeFix(on) => config.peek_before_fix = on,
            SettingsChange::InstantSpellingOnlyFix(on) => config.instant_spelling_only_fix = on,
            SettingsChange::WarmUpOnStartup(on) => config.warm_up_on_startup = on,
            SettingsChange::SpeculativeDecoding(on) => config.speculative_decoding = on,
            SettingsChange::Pause(pause) => config.pause = pause,
            SettingsChange::CorrectionEngine(engine) => config.correction_engine = engine,
            SettingsChange::Hotkey(trigger, chord) => {
                config.hotkeys.set(trigger, chord);
                self.info.hotkeys_error = None;
            }
            SettingsChange::ResetHotkeys => {
                config.hotkeys = HotkeyOverrides::default();
                self.info.hotkeys_error = None;
            }
            SettingsChange::AddDictionaryWord(word) => {
                config.dictionary.insert(word.trim().to_lowercase());
            }
            SettingsChange::RemoveDictionaryWord(word) => {
                config.dictionary.remove(&word.trim().to_lowercase());
            }
            SettingsChange::AddBlockedApp(app) => {
                config.blocklist.insert(app.trim().to_lowercase());
            }
            SettingsChange::RemoveBlockedApps(apps) => config.blocklist.retain(|id| {
                !apps
                    .iter()
                    .any(|app| gram_core::app_ids_match(app.trim(), id))
            }),
            SettingsChange::RewriteProvider(provider) => self.info.rewrite.provider = provider,
            SettingsChange::RewriteEndpoint(endpoint) => {
                self.info.rewrite.endpoint = endpoint.trim().to_owned();
            }
            SettingsChange::RewriteModel(model) => {
                self.info.rewrite.model = model.trim().to_owned();
            }
            SettingsChange::LocalModel(tier) => {
                let view = &mut self.info.rewrite;
                if view.local_model != tier {
                    view.local_model = tier;
                    view.model_installed = view.ready_models.contains(&tier);
                    view.download = LocalDownloadState::Idle;
                    view.offer = None;
                }
            }
            SettingsChange::IdleMinutes(minutes) => self.info.rewrite.idle_minutes = minutes,
            SettingsChange::StoreApiKey(_, _) | SettingsChange::StoreApiKeyInFile(_, _) => {
                self.info.rewrite.key_present = true;
            }
            SettingsChange::DownloadLocalModel(_) => {
                if !matches!(
                    self.info.rewrite.download,
                    LocalDownloadState::Downloading { .. }
                ) {
                    self.info.rewrite.download =
                        LocalDownloadState::Downloading { done: 0, total: 0 };
                }
            }
            SettingsChange::CancelLocalModelDownload => {
                self.info.rewrite.download = LocalDownloadState::Idle;
            }
            SettingsChange::DeleteLocalModel => {
                let view = &mut self.info.rewrite;
                view.model_installed = false;
                view.model_bytes = 0;
                view.ready_models.clear();
                view.download = LocalDownloadState::Idle;
                view.offer = None;
            }
            SettingsChange::InstallUpdate(_) | SettingsChange::OpenConfigFolder => {}
        }
        if is_config_write {
            self.info.config_error = None;
        } else {
            self.list_error = None;
        }
        true
    }

    fn clear(edit: &mut TextEdit) {
        let focused = edit.focused;
        *edit = TextEdit::new("");
        edit.focused = focused;
    }

    fn reseed_practice(&mut self) {
        let focused = self.practice.focused;
        self.practice = TextEdit::new(gram_core::PRACTICE_TEXT);
        self.practice.focused = focused;
    }

    fn sync_practice_text(&mut self) {
        self.onboarding
            .practice_mut()
            .edit(self.practice.text.clone());
    }

    fn in_accessibility_setup(&self) -> bool {
        self.guided_accessibility_setup
            && self.onboarding.step() == OnboardingStep::Setup
            && self.onboarding.can_go_back()
    }

    fn in_onboarding(&self) -> bool {
        self.page == Page::Help && (self.onboarding.shows_sheet() || self.in_accessibility_setup())
    }

    pub(crate) fn window_focus(&mut self, focused: bool, tx: &mut Tx) {
        self.window_focused = focused;
        SHARED.lock().unwrap().set_fix_target(self.fix_target());
        self.writing_practice.live.set_focused(focused);
        tx.wake_after(std::time::Duration::ZERO);
    }

    // Linux Try it forwards to desktop Fix for the real AT-SPI write and Undo.
    fn fix_target(&self) -> FixTarget {
        if !self.window_focused {
            FixTarget::Desktop
        } else if self.feedback.is_open() {
            FixTarget::Settings
        } else if self.practice.focused && self.shows_practice() {
            FixTarget::Practice
        } else if self.page == Page::Writing
            && self.writing_practice.input.focused
            && !search::active(self)
        {
            FixTarget::Writing
        } else {
            FixTarget::Settings
        }
    }

    fn shows_practice(&self) -> bool {
        self.page == Page::Help
            && !search::active(self)
            && (self.onboarding.step() == OnboardingStep::Practice
                || (!self.in_onboarding()
                    && !self.info.setup.guided
                    && self
                        .info
                        .setup
                        .steps
                        .iter()
                        .any(|step| step.id == crate::MAC_TRY_IT)))
    }

    fn search_available(&self) -> bool {
        !(self.in_onboarding() || self.page == Page::Help && self.info.setup.guided)
    }

    fn exit_onboarding(&mut self, tx: &mut Tx) {
        self.assistance_draft = None;
        self.onboarding.exit_to_setup();
        tx.focus_when_shown("nav-help", false);
    }

    fn set_assistance(&mut self, quiet: bool) -> bool {
        self.info.config.always_on == quiet || self.change(SettingsChange::AlwaysOn(quiet))
    }

    fn preview_assistance(&self) -> bool {
        self.assistance_draft.unwrap_or(self.info.config.always_on)
    }

    fn show_assistance(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.onboarding.show_assistance();
        tx.focus_when_shown(onboarding::assistance_key(self.preview_assistance()), true);
    }

    fn finish_onboarding(&mut self, tx: &mut Tx) {
        if !self.guided_accessibility_setup {
            self.setup_action(SetupAction::Advance);
        }
        self.exit_onboarding(tx);
    }

    fn enter_setup_from_intro(&mut self, tx: &mut Tx) {
        if self.guided_accessibility_setup {
            tx.focus_when_shown("onboarding-continue", false);
            return;
        }
        if !self.info.setup.steps.is_empty() && !self.info.setup.guided {
            self.info.setup.guided = true;
            self.info.setup.focus_index = 0;
        }
        if self.info.setup.guided
            && let Some(first) = self.info.setup.steps.first()
        {
            tx.focus_when_shown(format!("continue-{}", first.id), false);
        }
        self.setup_action(SetupAction::RunAgain);
    }

    pub(crate) fn fix_practice(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.sync_practice_text();
        if let PracticePhase::Fixed { undo, .. } = &self.onboarding.practice().phase
            && undo.applies_to(&self.onboarding.practice().text)
        {
            tx.focus("practice-field", false);
            return;
        }
        let passage = self.onboarding.practice().text.clone();
        let outcome = match &self.on_practice {
            Some(run) => run(&passage),
            None => Err(SurfaceError::Correction(
                gram_core::CorrectionError::Unavailable,
            )),
        };
        self.onboarding.practice_mut().apply_fix(outcome);
        self.practice
            .replace_text(self.onboarding.practice().text.clone());
        tx.focus("practice-field", false);
    }

    pub(crate) fn undo_practice(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.sync_practice_text();
        if self.onboarding.practice_mut().undo() {
            self.practice
                .replace_text(self.onboarding.practice().text.clone());
        }
        tx.focus("practice-field", false);
    }

    pub(crate) fn reset_practice(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.onboarding.practice_mut().reset();
        self.reseed_practice();
        tx.focus("practice-field", true);
    }

    pub(crate) fn onboarding_advance(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.sync_practice_text();
        match self.onboarding.step() {
            OnboardingStep::Assistance => {
                if self
                    .assistance_draft
                    .is_some_and(|quiet| !self.set_assistance(quiet))
                {
                    return;
                }
                self.assistance_draft = None;
            }
            OnboardingStep::Shortcut => {
                self.finish_onboarding(tx);
                return;
            }
            _ => {}
        }
        if self.in_accessibility_setup() {
            self.show_assistance(tx);
            return;
        }
        let was_intro = self.onboarding.shows_sheet();
        let step_count = self.info.setup.steps.len();
        self.onboarding.advance(step_count);
        match self.onboarding.step() {
            OnboardingStep::Welcome => {}
            OnboardingStep::Model => {
                tx.focus_when_shown(rewrite::model_key(self.info.rewrite.local_model), true)
            }
            OnboardingStep::Practice => {
                self.practice
                    .replace_text(self.onboarding.practice().text.clone());
                tx.focus_when_shown("practice-field", true);
            }
            OnboardingStep::Setup if was_intro => {
                self.enter_setup_from_intro(tx);
            }
            OnboardingStep::Setup => {}
            OnboardingStep::Assistance => unreachable!(),
            OnboardingStep::Shortcut => tx.focus_when_shown("onboarding-continue", true),
        }
    }

    pub(crate) fn onboarding_back(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.sync_practice_text();
        if self.onboarding.back() {
            match self.onboarding.step() {
                OnboardingStep::Welcome => tx.focus_when_shown("onboarding-continue", false),
                OnboardingStep::Model => {
                    tx.focus_when_shown(rewrite::model_key(self.info.rewrite.local_model), true)
                }
                OnboardingStep::Practice => {
                    self.practice
                        .replace_text(self.onboarding.practice().text.clone());
                    tx.focus_when_shown("practice-field", true);
                }
                OnboardingStep::Setup if self.in_accessibility_setup() => {
                    tx.focus_when_shown("onboarding-continue", true);
                }
                OnboardingStep::Setup if self.guided_accessibility_setup => {
                    tx.focus_when_shown("nav-help", false);
                }
                OnboardingStep::Setup => {
                    if let Some(step) = self.info.setup.focused_step() {
                        tx.focus_when_shown(format!("continue-{}", step.id), true);
                    }
                }
                OnboardingStep::Assistance => {
                    tx.focus_when_shown(
                        onboarding::assistance_key(self.preview_assistance()),
                        true,
                    );
                }
                OnboardingStep::Shortcut => unreachable!(),
            }
        }
    }

    pub(crate) fn onboarding_skip(&mut self, tx: &mut Tx) {
        if self.onboarding.step() == OnboardingStep::Model {
            self.onboarding_advance(tx);
            return;
        }
        if self.reduced_motion {
            tx.instant();
        }
        self.sync_practice_text();
        if matches!(
            self.onboarding.step(),
            OnboardingStep::Assistance | OnboardingStep::Shortcut
        ) {
            self.finish_onboarding(tx);
            return;
        }
        if self.guided_accessibility_setup {
            self.exit_onboarding(tx);
            return;
        }
        let was_intro = self.onboarding.shows_sheet();
        self.onboarding.skip();
        if was_intro {
            self.enter_setup_from_intro(tx);
        }
    }

    pub(crate) fn onboarding_run_again(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        self.onboarding.run_again();
        self.assistance_draft = None;
        self.reseed_practice();
        self.go_to(Page::Help, tx);
        tx.focus_when_shown("onboarding-continue", false);
    }

    pub(crate) fn setup_back(&mut self, tx: &mut Tx) {
        if self.reduced_motion {
            tx.instant();
        }
        if self.info.setup.focus_index == 0
            && self.onboarding.step() == OnboardingStep::Setup
            && self.onboarding.can_go_back()
        {
            self.onboarding.back();
            self.practice
                .replace_text(self.onboarding.practice().text.clone());
            tx.focus_when_shown("practice-field", true);
            return;
        }
        self.setup_action(SetupAction::Back);
    }

    fn setup_leads_to_assistance(&self) -> bool {
        !self.guided_accessibility_setup
            && self.onboarding.step() == OnboardingStep::Setup
            && !self.onboarding.guide().completed()
            && self.info.setup.guided
            && self.info.setup.focus_index + 1 == self.info.setup.steps.len()
    }

    fn setup_advance(&mut self, tx: &mut Tx) {
        if !self.setup_leads_to_assistance() {
            self.setup_action(SetupAction::Advance);
        } else if self.info.setup_changes.is_empty() {
            self.show_assistance(tx);
        }
    }

    pub(crate) fn add_dictionary_word(&mut self) {
        self.list_error = None;
        let word = match pages::dictionary_word(&self.dictionary_input.text) {
            Ok(word) => word,
            Err(error) => {
                self.list_error = Some(error);
                return;
            }
        };
        let known = self.info.config.dictionary.contains(&word.to_lowercase());
        if known || self.change(SettingsChange::AddDictionaryWord(word)) {
            Self::clear(&mut self.dictionary_input);
        }
    }

    pub(crate) fn remove_dictionary_word(&mut self, word: String) {
        self.list_error = None;
        self.change(SettingsChange::RemoveDictionaryWord(word));
    }

    pub(crate) fn add_typed_app(&mut self) {
        self.list_error = None;
        let app = match pages::app_id(&self.app_input.text) {
            Ok(app) => app,
            Err(error) => {
                self.list_error = Some(error);
                return;
            }
        };
        let known = self.info.config.blocks(&app);
        if known || self.change(SettingsChange::AddBlockedApp(app)) {
            Self::clear(&mut self.app_input);
        }
    }

    pub(crate) fn unblock_apps(&mut self, ids: Vec<String>) {
        self.list_error = None;
        self.change(SettingsChange::RemoveBlockedApps(ids));
    }

    /// Show the open windows, asking the daemon for a fresh list.
    pub(crate) fn start_picking(&mut self) {
        self.list_error = None;
        self.picking = true;
        self.info.open_apps = None;
        if let Some(list) = &self.on_list_apps {
            list();
        }
    }

    pub(crate) fn pick_app(&mut self, id: String) {
        self.list_error = None;
        if self.change(SettingsChange::AddBlockedApp(id)) {
            self.picking = false;
        }
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn choose_provider(&mut self, provider: RewriteChoice) {
        self.list_error = None;
        self.confirm_file_key = false;
        // A key typed for the previous provider must not be saved under this one.
        Self::clear(&mut self.key_input);
        self.change(SettingsChange::RewriteProvider(provider));
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn save_endpoint(&mut self) {
        self.list_error = None;
        let endpoint = self.endpoint_input.text.clone();
        if self.change(SettingsChange::RewriteEndpoint(endpoint)) {
            Self::clear(&mut self.endpoint_input);
        }
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn save_model_name(&mut self) {
        self.list_error = None;
        let model = self.model_input.text.clone();
        if self.change(SettingsChange::RewriteModel(model)) {
            Self::clear(&mut self.model_input);
        }
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn save_api_key(&mut self) {
        self.save_api_key_with_consent(false);
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn confirm_api_key_file(&mut self) {
        if self.confirm_file_key {
            self.save_api_key_with_consent(true);
        }
    }

    #[cfg(not(feature = "local-only"))]
    fn save_api_key_with_consent(&mut self, allow_file: bool) {
        self.list_error = None;
        let key = self.key_input.text.trim().to_owned();
        if key.is_empty() {
            self.confirm_file_key = false;
            self.list_error = Some("An API key cannot be empty.".into());
            return;
        }
        if !self.info.rewrite.keyring_available && !allow_file {
            self.confirm_file_key = true;
            return;
        }
        let provider = self.info.rewrite.provider;
        let change = if allow_file {
            SettingsChange::StoreApiKeyInFile(provider, key)
        } else {
            SettingsChange::StoreApiKey(provider, key)
        };
        if self.change(change) {
            self.confirm_file_key = false;
            Self::clear(&mut self.key_input);
        }
    }

    #[cfg(not(feature = "local-only"))]
    pub(crate) fn cancel_file_key(&mut self) {
        self.confirm_file_key = false;
    }

    pub(crate) fn save_idle(&mut self) {
        self.list_error = None;
        let minutes = match self.idle_input.text.trim().parse::<u64>() {
            Ok(minutes) => minutes,
            Err(_) => {
                self.list_error =
                    Some("Enter a number of minutes, or 0 to keep the model loaded.".into());
                return;
            }
        };
        if self.change(SettingsChange::IdleMinutes(minutes)) {
            Self::clear(&mut self.idle_input);
        }
    }

    pub(crate) fn download_local_model(&mut self) {
        self.list_error = None;
        self.change(SettingsChange::DownloadLocalModel(
            self.info.rewrite.local_model,
        ));
    }

    pub(crate) fn cancel_local_model_download(&mut self) {
        self.list_error = None;
        self.change(SettingsChange::CancelLocalModelDownload);
    }

    pub(crate) fn delete_local_model(&mut self) {
        self.list_error = None;
        self.change(SettingsChange::DeleteLocalModel);
    }
}

fn poll(model: &mut Model, now: f64, tx: &mut Tx) -> bool {
    tx.wake_after(REFRESH);
    let reduced = crate::platform::prefers_reduced_motion();
    let motion_changed = model.reduced_motion != reduced;
    model.reduced_motion = reduced;
    let preview = theme::poll(model, tx);
    let feedback_changed = feedback::poll(model, tx);
    let mut shared = SHARED.lock().unwrap();
    if model.on_practice.is_none() && shared.on_practice.is_some() {
        model.on_practice = shared.on_practice.clone();
    }
    if model.on_practice_spelling.is_none() && shared.on_practice_spelling.is_some() {
        model.on_practice_spelling = shared.on_practice_spelling.clone();
    }
    let show_setup = std::mem::take(&mut shared.show_setup);
    let start_intro = std::mem::take(&mut shared.pending_first_run);
    let practice_fix = shared.practice_fix.take();
    if start_intro {
        if model.reduced_motion {
            tx.instant();
        }
        model.onboarding = OnboardingFlow::new(true, false);
        model.assistance_draft = None;
        model.reseed_practice();
        model.go_to(Page::Help, tx);
        model.focus_welcome_continue = true;
    } else if show_setup {
        model.go_to(Page::Help, tx);
    }
    let focus_welcome = std::mem::take(&mut model.focus_welcome_continue);
    if focus_welcome && model.onboarding.step() == OnboardingStep::Welcome {
        tx.focus_when_shown("onboarding-continue", false);
    }
    if shared.version == model.seen {
        drop(shared);
        // An offered Fix shortcut, answered with no lock held. A fresh miss is forwarded
        // to the desktop Fix. A stale press is dropped.
        // A live spelling toggle applies before a queued Fix shortcut is answered.
        let live_toggled = model.apply_live_setting(now);
        let practice_shortcut = answer_practice_fix(model, practice_fix, tx);
        let practice_changed = model.poll_writing_practice(now, tx);
        return feedback_changed
            || show_setup
            || start_intro
            || focus_welcome
            || live_toggled
            || practice_shortcut
            || preview
            || motion_changed
            || practice_changed;
    }
    if model.in_accessibility_setup()
        && tx.focused() == Some("fix-mac-accessibility")
        && setup::accessibility_step(&shared.info.setup)
            .is_some_and(|step| matches!(step.state, gram_core::setup::StepState::Ready { .. }))
    {
        tx.focus_when_shown("onboarding-continue", true);
    }
    // A save and the watcher publication can land in different frames.
    // Swap the whole palette at once, including light-on-dark button labels.
    if model.info.config.theme != shared.info.config.theme {
        tx.instant();
    }
    model.seen = shared.version;
    model.release_errors.clone_from(&shared.release_errors);
    model.info = shared.info.clone();
    drop(shared);
    // A live spelling opt-out in this update applies before a queued Fix shortcut.
    model.apply_live_setting(now);
    answer_practice_fix(model, practice_fix, tx);
    model.poll_writing_practice(now, tx);
    if !model.search_available() {
        model.search_input = TextEdit::new("");
    }
    true
}

/// Only the status leaves the window. Never send corrected words in a shortcut reply.
fn practice_result(phase: &PracticePhase) -> (bool, String) {
    let ok = !matches!(phase, PracticePhase::Failed(_));
    (
        ok,
        phase
            .status_label()
            .unwrap_or_else(|| "Nothing to fix".into()),
    )
}

/// Answer an offered Fix shortcut. Returns whether the answer changed what the window
/// draws, so a poll that had nothing else still repaints.
fn answer_practice_fix(
    model: &mut Model,
    request: Option<PracticeFixRequest>,
    tx: &mut Tx,
) -> bool {
    let Some(request) = request else {
        return false;
    };
    let outcome = if request.queued_at.elapsed() > PRACTICE_FIX_STALE
        || request.target != model.fix_target()
    {
        super::PracticeFixAnswer::Drop
    } else {
        match request.target {
            FixTarget::Practice if tx.focused() == Some("practice-field") => {
                model.fix_practice(tx);
                let (ok, label) = practice_result(&model.onboarding.practice().phase);
                super::PracticeFixAnswer::Taken(ok, label)
            }
            FixTarget::Practice => super::PracticeFixAnswer::Drop,
            FixTarget::Writing => match model.shortcut_fix_writing_practice(tx) {
                Some((ok, label)) => super::PracticeFixAnswer::Taken(ok, label),
                None => super::PracticeFixAnswer::Drop,
            },
            FixTarget::Desktop | FixTarget::Settings => super::PracticeFixAnswer::Forward,
        }
    };
    let _ = request.reply.send(outcome);
    true
}

/// Settings colors for the active theme.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    finish: crate::Finish,
    reduced_motion: bool,
    pub(crate) sidebar: Color,
    pub(crate) panel: Color,
    pub(crate) surface: Color,
    pub(crate) input_bg: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) faint: Color,
    pub(crate) border: Color,
    control: Color,
    pub(crate) accent: Color,
    pub(crate) accent_hover: Color,
    pub(crate) accent_ink: Color,
    pub(crate) accent_text: Color,
    pub(crate) selected: Color,
    pub(crate) off: Color,
    pub(crate) danger: Color,
    pub(crate) success: Color,
    pub(crate) success_bg: Color,
    pub(crate) warning: Color,
    pub(crate) warning_bg: Color,
}

fn rgb(hex: u32) -> Color {
    rgba(hex, 1.0)
}

/// `0xRRGGBB` in sRGB, as the design values are written. Rune colours are linear light.
fn rgba(hex: u32, alpha: f32) -> Color {
    let channel = |shift: u32| srgb_decode(((hex >> shift) & 0xff) as f32 / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: alpha,
    }
}

impl Palette {
    fn new(theme: SurfaceTheme, dark: bool, high_contrast: bool) -> Self {
        let finish = crate::Finish {
            theme,
            high_contrast,
        };
        // Share the status inks and the black/white high-contrast grounds.
        // Set the finish here so every orb and the window use the same snapshot.
        let base = Self::base(finish, dark);
        match (theme, dark, high_contrast) {
            (SurfaceTheme::Cobalt, _, _) => base,
            (SurfaceTheme::Graphite, true, false) => Self {
                sidebar: rgb(0x0D0E11),
                panel: rgb(0x151619),
                surface: rgb(0x202226),
                input_bg: rgb(0x111215),
                text: rgb(0xF6F4EF),
                muted: rgb(0xC6C8CE),
                faint: rgb(0xAFB4BD),
                border: rgba(0xDDE2EC, 0.18),
                control: rgb(0x858A95),
                accent: finish.action(),
                accent_hover: rgb(0xD2D5DB),
                accent_ink: rgb(0x131519),
                accent_text: finish.ink(),
                selected: rgba(0xDDE2EC, 0.10),
                off: rgb(0x383B42),
                danger: rgb(0xFF908B),
                ..base
            },
            (SurfaceTheme::Graphite, false, false) => Self {
                sidebar: rgb(0xE9EBEF),
                panel: rgb(0xFAFAFB),
                surface: rgb(0xEFF0F3),
                input_bg: Color::WHITE,
                text: rgb(0x15161A),
                muted: rgb(0x41454D),
                faint: rgb(0x50545F),
                border: rgba(0x272D38, 0.18),
                control: rgb(0x737984),
                accent: rgb(0x2D3036),
                accent_hover: rgb(0x101115),
                accent_ink: finish.ink(),
                warning: rgb(0x795000),
                accent_text: rgb(0x181A20),
                selected: rgba(0x333C4E, 0.09),
                off: rgb(0xD3D6DC),
                ..base
            },
            (SurfaceTheme::Ember, true, false) => Self {
                sidebar: rgb(0x080809),
                panel: rgb(0x111113),
                surface: rgb(0x1E1D20),
                input_bg: rgb(0x0C0B0D),
                text: rgb(0xFFF9F5),
                muted: rgb(0xCFC6C4),
                faint: rgb(0xBEB2AF),
                border: rgba(0xFFDECE, 0.17),
                control: rgb(0x9C8280),
                accent: rgb(0xFF7068),
                accent_hover: rgb(0xFF9689),
                accent_ink: rgb(0x210606),
                accent_text: rgb(0xFF9B8F),
                selected: rgba(0xFF7565, 0.11),
                off: rgb(0x40393A),
                danger: rgb(0xFF9588),
                warning: rgb(0xFFC260),
                warning_bg: rgba(0xFFAB32, 0.13),
                ..base
            },
            (SurfaceTheme::Ember, false, false) => Self {
                sidebar: rgb(0xF2EDE9),
                panel: rgb(0xFFFCF9),
                surface: rgb(0xF6F1EE),
                input_bg: Color::WHITE,
                text: rgb(0x211C1B),
                muted: rgb(0x574947),
                faint: rgb(0x645452),
                border: rgba(0x4C2521, 0.16),
                control: rgb(0x907370),
                accent: rgb(0xAA2027),
                accent_hover: rgb(0x85151C),
                accent_text: rgb(0x951920),
                selected: rgba(0xB32024, 0.08),
                off: rgb(0xDFD5D1),
                danger: rgb(0x9F1923),
                warning: rgb(0x784500),
                warning_bg: rgba(0xC47500, 0.13),
                ..base
            },
            (SurfaceTheme::Graphite, true, true) => Self {
                accent: finish.action(),
                accent_hover: rgb(0xCCD1DA),
                accent_text: finish.ink(),
                accent_ink: Color::BLACK,
                selected: rgba(0xDDE2EC, 0.16),
                ..base
            },
            (SurfaceTheme::Graphite, false, true) => Self {
                accent: Color::BLACK,
                accent_hover: rgb(0x282B30),
                accent_text: Color::BLACK,
                selected: rgba(0x333C4E, 0.12),
                ..base
            },
            (SurfaceTheme::Ember, true, true) => Self {
                accent: rgb(0xFF8C81),
                accent_hover: rgb(0xFFB4A8),
                accent_text: rgb(0xFFB4A8),
                accent_ink: Color::BLACK,
                selected: rgba(0xFF7565, 0.16),
                ..base
            },
            (SurfaceTheme::Ember, false, true) => Self {
                accent: rgb(0x850F17),
                accent_hover: rgb(0x550B0E),
                accent_text: rgb(0x760B13),
                selected: rgba(0xB32024, 0.10),
                ..base
            },
        }
    }

    // Rune layers hover over the fill. Do not double the selection tint in high contrast.
    fn hover(self, selected: bool) -> Color {
        if selected && self.finish.high_contrast {
            Color::TRANSPARENT
        } else {
            self.selected
        }
    }

    // White labels on Cobalt blue reach 5.91:1. Use the darker action blues
    // for 7:1 text in high contrast, keeping the original blue switch tracks.
    fn primary_fills(self) -> (Color, Color) {
        if self.finish.high_contrast && self.finish.theme == SurfaceTheme::Cobalt {
            (rgb(0x2540D0), rgb(0x1B31A8))
        } else {
            (self.accent, self.accent_hover)
        }
    }

    fn progress_ink(self) -> Color {
        if self.finish.high_contrast {
            self.text
        } else {
            self.accent_text
        }
    }

    fn base(finish: crate::Finish, dark: bool) -> Self {
        match (dark, finish.high_contrast) {
            (true, false) => Self {
                finish,
                reduced_motion: false,
                sidebar: rgb(0x131720),
                panel: rgb(0x191D25),
                surface: rgb(0x222833),
                input_bg: rgb(0x191E27),
                text: rgb(0xF5F7FB),
                muted: rgb(0xB5BECD),
                faint: rgb(0xA9B3C4),
                border: rgba(0xFFFFFF, 0.10),
                control: rgb(0x818B9B),
                accent: rgb(0x245FC9),
                accent_hover: rgb(0x194DAF),
                accent_ink: rgb(0xFFFFFF),
                accent_text: rgb(0xB6D6FF),
                selected: rgba(0xFFFFFF, 0.07),
                off: rgba(0xFFFFFF, 0.18),
                danger: rgb(0xF17471),
                success: rgb(0x34C759),
                success_bg: rgba(0x34C759, 0.14),
                warning: rgb(0xF5A623),
                warning_bg: rgba(0xF5A623, 0.14),
            },
            (false, false) => Self {
                finish,
                reduced_motion: false,
                sidebar: rgb(0xF5F7FB),
                panel: rgb(0xFFFFFF),
                surface: rgb(0xF2F5FA),
                input_bg: rgb(0xFFFFFF),
                text: rgb(0x191D25),
                muted: rgb(0x4F5869),
                faint: rgb(0x545F71),
                border: rgba(0x000000, 0.10),
                control: rgb(0x777F8D),
                accent: rgb(0x245FC9),
                accent_hover: rgb(0x194DAF),
                accent_ink: rgb(0xFFFFFF),
                accent_text: rgb(0x194DAF),
                selected: rgba(0x000000, 0.06),
                off: rgba(0x000000, 0.20),
                danger: rgb(0xB82D35),
                success: rgb(0x146C2E),
                success_bg: rgba(0x1A7F37, 0.10),
                warning: rgb(0x855900),
                warning_bg: rgba(0x9A6700, 0.12),
            },
            (true, true) => Self {
                finish,
                reduced_motion: false,
                sidebar: rgb(0x000000),
                panel: rgb(0x000000),
                surface: rgb(0x000000),
                input_bg: rgb(0x000000),
                text: rgb(0xFFFFFF),
                muted: rgb(0xFFFFFF),
                faint: rgb(0xD6D6D6),
                border: rgba(0xFFFFFF, 0.70),
                control: rgb(0xD6D6D6),
                accent: rgb(0x245FC9),
                accent_hover: rgb(0x194DAF),
                accent_ink: rgb(0xFFFFFF),
                accent_text: rgb(0xC4D4FF),
                selected: rgba(0xFFFFFF, 0.16),
                off: rgba(0xFFFFFF, 0.38),
                danger: rgb(0xFF9D9A),
                success: rgb(0x6BE58A),
                success_bg: rgba(0x34C759, 0.16),
                warning: rgb(0xFFC457),
                warning_bg: rgba(0xF5A623, 0.16),
            },
            (false, true) => Self {
                finish,
                reduced_motion: false,
                sidebar: rgb(0xFFFFFF),
                panel: rgb(0xFFFFFF),
                surface: rgb(0xFFFFFF),
                input_bg: rgb(0xFFFFFF),
                text: rgb(0x000000),
                muted: rgb(0x000000),
                faint: rgb(0x2E2E2E),
                border: rgba(0x000000, 0.70),
                control: rgb(0x2E2E2E),
                accent: rgb(0x2540D0),
                accent_hover: rgb(0x1B31A8),
                accent_ink: rgb(0xFFFFFF),
                accent_text: rgb(0x1B31A8),
                selected: rgba(0x000000, 0.10),
                off: rgba(0x000000, 0.45),
                danger: rgb(0x8F1D24),
                success: rgb(0x0E5322),
                success_bg: rgba(0x1A7F37, 0.10),
                warning: rgb(0x5E3F00),
                warning_bg: rgba(0x9A6700, 0.12),
            },
        }
    }
}

const UI: TextStyle = TextStyle::new(13.0, 440.0);
const ITEM_TITLE: TextStyle = TextStyle::new(14.0, 570.0);
const DESCRIPTION: TextStyle = TextStyle::new(12.0, 440.0);
const DISPLAY: TextStyle = TextStyle::new(18.0, 600.0);

pub(crate) fn view(model: &Model, cx: &mut Cx<Model>) -> El {
    view_for_platform::<{ cfg!(target_os = "macos") }>(model, cx)
}

fn view_for_platform<const MACOS: bool>(model: &Model, cx: &mut Cx<Model>) -> El {
    let titlebar = if MACOS { MACOS_TITLEBAR_HEIGHT } else { 0.0 };
    let high_contrast = crate::platform::high_contrast_env_override().unwrap_or_else(|| {
        crate::platform::prefers_high_contrast() || cx.system_increased_contrast()
    });
    let reduced_motion =
        crate::platform::reduce_motion(model.reduced_motion, cx.system_reduced_motion());
    model.preview_reduced.set(reduced_motion);
    cx.reduced_motion(reduced_motion);
    let in_intro = model.in_onboarding();
    let mut palette = Palette::new(model.info.config.theme, cx.system_dark(), high_contrast);
    cx.focus_ring(2.0, 1.0, palette.accent_text);
    palette.reduced_motion = reduced_motion;
    let mut shell = row()
        .key("settings")
        .role("window")
        .w_full()
        .h_full()
        .fill(palette.panel)
        .on_key(escape);
    if model.feedback.is_open() {
        return shell.child(model.feedback.view(palette, titlebar));
    }
    if !in_intro {
        shell = shell.child(sidebar(model, palette, titlebar)).child(
            el().key("divider")
                .w(1.0)
                .h_full()
                .fill(palette.border)
                .a11y_hidden(),
        );
    }
    shell.child(content(model, palette, titlebar))
}

fn sidebar(model: &Model, p: Palette, titlebar: f32) -> El {
    col()
        .key("sidebar")
        .role("navigation")
        .label("Settings pages")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar)
        .padding(SIDEBAR_PADDING)
        .pt(SIDEBAR_PADDING.max(titlebar))
        .gap(2.0)
        .child(
            row()
                .key("sidebar-brand")
                .px(12.0)
                .pt(4.0)
                .pb(12.0)
                .gap(8.0)
                .items_center()
                .a11y_hidden()
                .child(
                    onboarding::orb_box(p.finish, 22.0, crate::OrbKind::Steady, true)
                        .key("sidebar-orb"),
                )
                .child(text("gram").font(ITEM_TITLE).color(p.text).a11y_hidden()),
        )
        .children(model.search_available().then(|| search::field(model, p)))
        .child(
            col()
                .key("sections")
                .role("tablist")
                .label("Sections")
                .focus_group()
                .gap(2.0)
                .children(Page::ALL.map(|page| nav_entry(page, model, p))),
        )
}

fn nav_entry(page: Page, model: &Model, p: Palette) -> El {
    let section = page.section();
    let selected = page == model.page;
    let needs_setup = page == Page::Help && model.info.setup.attention;
    let mut entry = row()
        .key(format!("nav-{}", section.id))
        .role("tab")
        .motion(rune::Spring::NONE)
        .hover_motion(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .label(section.title)
        .checked(selected)
        .focusable(true)
        .h(32.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .radius(6.0)
        .fill(if selected {
            p.selected
        } else {
            Color::TRANSPARENT
        })
        .hover(p.hover(selected))
        .children(selected.then(|| {
            el().absolute(3.0, 8.0)
                .size(3.0, 16.0)
                .radius(1.5)
                .fill(p.accent_text)
                .a11y_hidden()
        }))
        .on_press_tx(move |model: &mut Model, tx| model.go_to(page, tx))
        .child(
            text(section.title)
                .font(UI)
                .color(if selected { p.accent_text } else { p.muted })
                .a11y_hidden(),
        )
        .children(needs_setup.then(|| {
            el().key("setup-dot")
                .w(6.0)
                .h(6.0)
                .radius(3.0)
                .fill(p.danger)
        }));
    if needs_setup {
        entry = entry.description("Setup needed");
    }
    if model.search_available() {
        // Rune includes controls with their own keys in the macOS Tab order.
        entry = entry.on_key(search::escape);
    }
    entry
}

fn content(model: &Model, p: Palette, titlebar: f32) -> El {
    let section = model.page.section();
    let in_intro = model.in_onboarding();
    let searching = search::active(model);
    let mut column = col()
        .key("content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(p.panel)
        .padding(CONTENT_PADDING - RING_ROOM)
        .pt((CONTENT_PADDING - RING_ROOM).max(titlebar))
        .gap(24.0 - RING_ROOM);
    if !in_intro {
        column = column.child(
            col()
                .px(RING_ROOM)
                .pt(RING_ROOM)
                .gap(4.0)
                .child(
                    text(if searching {
                        "Search results"
                    } else {
                        section.title
                    })
                    .key("page-title")
                    .role("heading")
                    .level(1)
                    .font(DISPLAY)
                    .color(p.text),
                )
                .children((!searching).then(|| {
                    text(section.description)
                        .key("page-description")
                        .font(UI)
                        .color(p.muted)
                        .wrap()
                })),
        );
    }
    if let Some(error) = &model.info.config_error {
        column = column.child(
            col()
                .px(RING_ROOM)
                .gap(2.0)
                .child(
                    text(error.clone())
                        .key("config-error")
                        .wrap_anywhere()
                        .role("alert")
                        .font(UI)
                        .color(p.danger),
                )
                .child(
                    text("gram keeps using your last good settings.")
                        .key("config-error-note")
                        .font(UI)
                        .color(p.muted),
                ),
        );
    }
    if in_intro {
        return column.child(
            col()
                .key(section.id)
                .grow(1.0)
                .min_h(0.0)
                .padding(RING_ROOM)
                .child(spacer().grow(1.0).a11y_hidden())
                .child(onboarding::page(model, p, p.reduced_motion))
                .child(spacer().grow(1.6).a11y_hidden())
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    }
    if searching {
        return column.child(search::results(model, p));
    }
    column.child(
        col()
            .key(section.id)
            .grow(1.0)
            .min_h(0.0)
            .padding(RING_ROOM)
            .children(
                section
                    .entries
                    .iter()
                    .filter(|entry| (entry.available)(model))
                    .filter_map(|entry| {
                        let drawn = (entry.draw)(entry.title, model, p)?;
                        let mut anchor = col().key(search::destination_key(entry)).child(drawn);
                        if model.search_destination == Some(entry.id) {
                            anchor = anchor
                                .role("group")
                                .label(entry.title)
                                .focusable(true)
                                .focus_ring(2.0, 1.0, p.accent_text)
                                .tab_index(-1);
                        }
                        Some(anchor)
                    }),
            )
            .scroll(ScrollSpec {
                stick_bottom: false,
            }),
    )
}

pub(crate) fn format_download_progress(tier: LocalModelTier, done: u64, total: u64) -> String {
    let name = tier.model_name();
    if total == 0 {
        return format!("Starting {name} download…");
    }
    let percent = (done * 100 / total).min(100);
    format!(
        "Downloading {name}… {percent}% ({:.0} / {:.0} MB)",
        done as f64 / 1_000_000.0,
        total as f64 / 1_000_000.0
    )
}

pub(crate) fn download_progress_bar(p: Palette, done: u64, total: u64) -> El {
    const TRACK: f32 = 220.0;
    let ratio = if total > 0 {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    el().key("download-progress-bar")
        .w(TRACK)
        .h(6.0)
        .radius(3.0)
        .fill(p.off)
        .child(
            el().w((TRACK * ratio).clamp(0.0, TRACK))
                .h(6.0)
                .radius(3.0)
                .fill(p.progress_ink())
                .a11y_hidden(),
        )
}

fn toggle_row(
    p: Palette,
    key: &str,
    title: &str,
    description: &str,
    on: bool,
    change: fn(bool) -> SettingsChange,
) -> El {
    setting_row(
        p,
        key,
        title,
        description,
        switch(p, key, title, on, change(!on)),
    )
}

fn switch(p: Palette, key: &str, label: &str, on: bool, change: SettingsChange) -> El {
    let (width, height, knob) = (38.0, 22.0, 18.0);
    let inset = (height - knob) / 2.0;
    el().key(format!("{key}-switch"))
        .role("switch")
        .label(label)
        .checked(on)
        .focusable(true)
        .size(width, height)
        .radius(height / 2.0)
        .fill(if on { p.accent } else { p.off })
        .border(1.0, if on { p.accent_text } else { p.control })
        .on_press(move |model: &mut Model| {
            model.change(change.clone());
        })
        .child(
            el().size(knob, knob)
                .absolute(if on { width - knob - inset } else { inset }, inset)
                .radius(knob / 2.0)
                .fill(if on { p.accent_ink } else { p.text })
                .a11y_hidden(),
        )
}

fn button(
    p: Palette,
    key: String,
    label: &str,
    on_press: impl Fn(&mut Model, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(28.0)
        .px(12.0)
        .items_center()
        .radius(7.0)
        .focus_ring(2.0, 1.0, p.accent_text)
        .fill(p.surface)
        .border(1.0, p.control)
        .hover(p.selected)
        .on_press_tx(on_press)
        .child(text(label.to_owned()).font(UI).color(p.text).a11y_hidden())
}

fn keycap(p: Palette, key: String, label: String, active: bool) -> El {
    row()
        .px(8.0)
        .py(4.0)
        .radius(6.0)
        .fill(p.input_bg)
        .border(1.0, if active { p.accent_text } else { p.border })
        .child(text(label).key(key).font(DESCRIPTION).color(if active {
            p.accent_text
        } else {
            p.text
        }))
}

fn primary_button(
    p: Palette,
    key: String,
    label: &str,
    on_press: impl Fn(&mut Model, &mut Tx) + 'static,
) -> El {
    let (fill, hover) = p.primary_fills();
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(30.0)
        .px(14.0)
        .items_center()
        .radius(7.0)
        .focus_ring(2.0, 1.0, p.accent_text)
        .fill(fill)
        .border(1.0, p.accent_text)
        .hover(hover)
        .on_press_tx(on_press)
        .child(
            text(label.to_owned())
                .font(UI)
                .color(p.accent_ink)
                .a11y_hidden(),
        )
}

fn setting_row(p: Palette, key: &str, title: &str, description: &str, control: El) -> El {
    col()
        .key(key)
        .child(
            row()
                .min_h(60.0)
                .py(8.0)
                .items_center()
                .justify_between()
                .gap(24.0)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title.to_owned()).font(ITEM_TITLE).color(p.text))
                        .child(
                            text(description.to_owned())
                                .font(DESCRIPTION)
                                .color(p.faint)
                                .wrap(),
                        ),
                )
                .child(control),
        )
        .child(el().h(1.0).fill(p.border).a11y_hidden())
}

/// Record Rune's focused editor for shortcut callbacks between frames.
fn window_view(model: &Model, cx: &mut Cx<Model>) -> El {
    SHARED.lock().unwrap().set_fix_target(model.fix_target());
    view(model, cx)
}

fn escape(model: &mut Model, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if model.feedback.is_open() {
        if event.key == rune::Key::Escape && event.mods == rune::Mods::default() {
            feedback::close(model, tx);
            return true;
        }
        return false;
    }
    search::escape(model, event, tx)
}

pub(crate) fn spec(first_run: bool) -> AppSpec<Model> {
    let init: fn() -> Model = if first_run {
        || Model::new(true)
    } else {
        || Model::new(false)
    };
    AppSpec {
        min_size: Some(MIN_SIZE),
        poll: Some(poll),
        on_key: Some(escape),
        ..AppSpec::new("gram settings", SIZE, init, window_view)
    }
}

// Exercise the adapter's actual copy at the minimum window size on both platforms.
#[cfg(test)]
#[path = "../../gram-macos/src/setup/guidance.rs"]
mod mac_guidance;

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;

    use std::sync::MutexGuard;

    use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime};

    use super::*;

    /// `Model::new` reads the process-wide settings snapshot.
    pub(super) fn settings_lock() -> MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap()
    }

    pub(super) type Saved = Arc<Mutex<Vec<SettingsChange>>>;

    /// A desktop's shortcut rules, standing in for the platform adapter's.
    pub(super) const POLICY: HotkeyPolicy = HotkeyPolicy {
        backend: "test",
        default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
        previous_default_chords: None,
        reserved: |chord| (chord.to_string() == "Ctrl+C").then_some("copying"),
    };

    #[test]
    fn a_saved_provider_change_keeps_disclosing_the_provider_in_force() {
        let mut model = model(None);
        model.info.config.correction_engine = CorrectionEngine::Provider;
        model.info.rewrite.provider = RewriteChoice::OpenAi;
        model.on_change = Some(Arc::new(|_| Ok(SettingsSave::AwaitingReload)));

        assert!(model.change(SettingsChange::RewriteProvider(RewriteChoice::Local)));
        assert_eq!(
            model.info.always_on_sends_to(),
            (!cfg!(feature = "local-only")).then_some("OpenAI")
        );
    }

    pub(super) fn model(error: Option<&str>) -> Model {
        Model {
            window_generation: 0,
            feedback: Box::default(),
            release_errors: Vec::new(),
            page: Page::General,
            info: SettingsInfo {
                config_path: "/home/u/.config/gram/config.toml".into(),
                config_error: error.map(String::from),
                config: Config::default(),
                last_telemetry_event: None,
                blocklist_defaults_added: false,
                hotkey_policy: Some(POLICY),
                keys: vec![
                    KeyInfo {
                        trigger: Trigger::Fix,
                        label: Some("Super+.".into()),
                        unreadable: false,
                        bind_line: Some("bind".into()),
                    },
                    KeyInfo {
                        trigger: Trigger::Review,
                        label: Some("Super+Shift+.".into()),
                        unreadable: false,
                        bind_line: None,
                    },
                    KeyInfo {
                        trigger: Trigger::Rewrite,
                        label: Some("Super+Alt+.".into()),
                        unreadable: false,
                        bind_line: None,
                    },
                ],
                open_apps: None,
                setup: SetupView::default(),
                setup_changes: Vec::new(),
                desktop_setup: Vec::new(),
                desktop_setup_result: None,
                rewrite: RewriteView::default(),
                available_update: None,
                hotkeys_error: None,
            },
            onboarding: OnboardingFlow::new(false, true),
            on_change: None,
            on_list_apps: None,
            on_setup: None,
            on_practice: None,
            on_practice_spelling: None,
            seen: 0,
            dictionary_input: TextEdit::new(""),
            app_input: TextEdit::new(""),
            practice: TextEdit::new(gram_core::PRACTICE_TEXT),
            #[cfg(not(feature = "local-only"))]
            key_input: TextEdit::new(""),
            #[cfg(not(feature = "local-only"))]
            endpoint_input: TextEdit::new(""),
            #[cfg(not(feature = "local-only"))]
            model_input: TextEdit::new(""),
            idle_input: TextEdit::new(""),
            window_focused: true,
            writing_practice: writing::Practice::default(),
            theme_preview: None,
            preview_reduced: Default::default(),
            search_input: TextEdit::new(""),
            search_destination: None,
            list_error: None,
            picking: false,
            #[cfg(not(feature = "local-only"))]
            confirm_file_key: false,
            expanded_details: HashSet::new(),
            attempted_fix: HashSet::new(),
            recording: None,
            reduced_motion: false,
            guided_accessibility_setup: cfg!(target_os = "macos"),
            assistance_draft: None,
            focus_welcome_continue: false,
        }
    }

    pub(super) fn recording(mut model: Model) -> (Model, Saved) {
        let saved = Saved::default();
        let sink = saved.clone();
        model.on_change = Some(Arc::new(move |config| {
            sink.lock().unwrap().push(config);
            Ok(SettingsSave::Applied)
        }));
        (model, saved)
    }

    pub(super) fn runtime(model: Model) -> Runtime<Model> {
        let mut rt = Runtime::new(model, view, SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn shortcut_runtime(model: Model) -> Runtime<Model> {
        settings_visibility(true);
        let mut rt = Runtime::new(model, window_view, SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    pub(super) fn click(rt: &mut Runtime<Model>, key: &str) {
        // A control below the fold of its section scrolls into view first.
        rt.update(|_, tx| tx.scroll_into_view(key));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        // Let any changes within the page finish before the next click.
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn design_values_are_decoded_from_srgb() {
        let dark = Palette::new(SurfaceTheme::Cobalt, true, false);
        let light = Palette::new(SurfaceTheme::Cobalt, false, false);
        assert_eq!(dark.sidebar.hex(), "#131720ff");
        assert_eq!(light.panel.hex(), "#ffffffff");
        assert_eq!(dark.accent_text.hex(), "#b6d6ffff");
    }

    #[test]
    fn every_section_has_a_sidebar_entry_that_opens_it() {
        let mut rt = runtime(model(None));
        for page in Page::ALL {
            let id = page.section().id;
            click(&mut rt, &format!("nav-{id}"));
            assert_eq!(rt.state.page, page);
            for other in Page::ALL {
                assert_eq!(rt.find(other.section().id).is_some(), other == page, "{id}");
            }
        }
    }

    #[test]
    fn opens_on_general_with_the_keys_read_back() {
        let rt = runtime(model(None));

        assert_eq!(rt.state.page, Page::General);
        assert!(rt.find("nav-advanced").is_none());
        assert!(page_text(&rt).contains("Config file"));
        assert!(page_text(&rt).contains(&rt.state.info.config_path));
        assert!(rt.find("key-label-Fix").is_some());
        assert!(rt.find("copy-Fix").is_some(), "a set key can be copied");
        assert!(rt.find("key-label-Review").is_some());
        assert!(rt.find("key-label-Rewrite").is_some());
        assert!(rt.find("copy-Review").is_none());
        assert!(rt.find("copy-Rewrite").is_none());
        assert!(rt.find("install-update").is_none());
    }

    #[test]
    fn an_available_update_installs_only_from_its_button() {
        let (mut model, saved) = recording(model(None));
        let offer = AvailableUpdate {
            version: "0.2.0".into(),
            sha256_hex: "ab".repeat(32),
        };
        model.info.available_update = Some(offer.clone());
        let mut rt = runtime(model);
        click(&mut rt, "nav-help");
        assert!(rt.find("update-ready").is_some());
        click(&mut rt, "install-update");
        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::InstallUpdate(offer)],
            "the click carries the offer the button showed"
        );
    }

    #[test]
    fn a_first_run_opens_settings_on_setup() {
        let _lock = settings_lock();
        publish(SettingsInfo::default());
        assert_eq!(Model::new(true).page, Page::Help);
        assert_eq!(Model::new(false).page, Page::General);
    }

    #[test]
    fn a_general_toggle_writes_only_the_changed_setting() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);

        assert!(
            rt.state.info.config.launch_at_login,
            "launch at login is on by default"
        );
        click(&mut rt, "sounds-switch");
        click(&mut rt, "launch-at-login-switch");

        let saved = saved.lock().unwrap();
        assert_eq!(
            *saved,
            [
                SettingsChange::Sounds(false),
                SettingsChange::LaunchAtLogin(false),
            ]
        );
        assert!(
            !rt.state.info.config.sounds,
            "the window shows the change at once"
        );
    }

    #[test]
    fn how_much_help_and_pause_write_only_the_changed_setting() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-writing");
        assert!(rt.find("pause-500").is_none(), "no pause while asked only");

        click(&mut rt, "help-asked");
        assert!(
            saved.lock().unwrap().is_empty(),
            "picking the current choice writes nothing"
        );

        click(&mut rt, "help-quiet");
        click(&mut rt, "pause-1200");
        click(&mut rt, "help-asked");

        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::AlwaysOn(true),
                SettingsChange::Pause(Pause::Ms1200),
                SettingsChange::AlwaysOn(false),
            ]
        );
    }

    #[test]
    fn a_failed_write_shows_the_reason_and_keeps_the_old_value() {
        let mut model = model(None);
        model.on_change = Some(Arc::new(|_| {
            Err("config.toml is not valid, so gram did not change it".into())
        }));
        let mut rt = runtime(model);

        click(&mut rt, "sounds-switch");

        assert!(rt.state.info.config.sounds);
        assert!(rt.find("config-error").is_some());
    }

    #[test]
    fn an_invalid_file_shows_its_error() {
        let rt = runtime(model(Some("config.toml is not valid (line 2)")));
        assert!(rt.find("config-error").is_some());
        assert!(
            rt.find("config-error-note").is_some(),
            "the window says the last good settings stay in force"
        );
        assert!(runtime(model(None)).find("config-error").is_none());
    }

    /// The WCAG contrast of `text` on `layers`, painted bottom up. Rune blends in sRGB.
    fn contrast(text: Color, layers: &[Color]) -> f32 {
        let encode = |v: f32| {
            if v <= 0.003_130_8 {
                v * 12.92
            } else {
                1.055 * v.powf(1.0 / 2.4) - 0.055
            }
        };
        let channels = |c: Color| [c.r, c.g, c.b];
        let under = layers.iter().fold([0.0_f32; 3], |under, layer| {
            let top = channels(*layer);
            std::array::from_fn(|i| encode(top[i]) * layer.a + under[i] * (1.0 - layer.a))
        });
        let luminance = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let a = luminance(channels(text));
        let b = luminance(under.map(srgb_decode));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    pub(super) fn element_fill(elements: &[rune::ElementInfo], key: &str) -> Color {
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key}"))
            .fill
    }

    #[test]
    fn published_theme_repaints_open_settings_and_welcome_in_one_frame() {
        let _lock = settings_lock();
        let original = SHARED.lock().unwrap().info.clone();
        for welcome in [false, true] {
            let mut state = model(None);
            if welcome {
                state.page = Page::Help;
                state.onboarding = OnboardingFlow::new(true, false);
            }
            publish(state.info.clone());
            let mut rt = runtime(state);
            for theme in [
                SurfaceTheme::Graphite,
                SurfaceTheme::Ember,
                SurfaceTheme::Cobalt,
            ] {
                let mut info = rt.state.info.clone();
                info.config.theme = theme;
                publish(info);
                rt.update(|model, tx| assert!(poll(model, 0.0, tx)));
                rt.frame(0.0);
                let p = Palette::new(theme, true, false);
                let elements = rt.elements();
                let fill = |key| element_fill(&elements, key);
                assert_eq!(fill("settings"), p.panel);
                if welcome {
                    assert_eq!(fill("onboarding-sheet"), p.surface);
                    assert_eq!(fill("onboarding-continue"), p.primary_fills().0);
                } else {
                    assert_eq!(fill("sidebar"), p.sidebar);
                    assert_eq!(fill("settings-search-box"), p.input_bg);
                    assert_eq!(fill("sounds-switch"), p.accent);
                }
            }
        }
        publish(original);
    }

    #[test]
    fn settings_contrast_in_every_finish_and_appearance() {
        for theme in SurfaceTheme::ALL {
            for dark in [false, true] {
                for high in [false, true] {
                    check_contrast(theme, dark, high);
                }
            }
        }
    }

    fn check_contrast(theme: SurfaceTheme, dark: bool, high: bool) {
        let p = Palette::new(theme, dark, high);
        let text = if high { 7.0 } else { 4.5 };
        let ui = if high { 4.5 } else { 3.0 };
        let check = |name: &str, ink: Color, layers: &[Color], minimum| {
            let ratio = contrast(ink, layers);
            assert!(
                ratio >= minimum,
                "{theme:?} dark={dark} high={high}: {name} {} on {:?}: {ratio:.3} < {minimum}",
                ink.hex(),
                layers.iter().map(|c| c.hex()).collect::<Vec<_>>(),
            );
        };

        for bg in [p.sidebar, p.panel, p.surface, p.input_bg] {
            for (name, ink) in [
                ("body and secondary button", p.text),
                ("description", p.muted),
                ("placeholder and radio ring", p.faint),
                ("link, selection, focus ring and radio dot", p.accent_text),
            ] {
                check(name, ink, &[bg], text);
                check(name, ink, &[bg, p.selected], text);
                check(name, ink, &[bg, p.selected, p.hover(true)], text);
            }
            check("control outline", p.control, &[bg], ui);
            check(
                "hovered control outline",
                p.control,
                &[bg, p.hover(false)],
                ui,
            );
            check("error", p.danger, &[bg], text);
            check("warning", p.warning, &[bg], text);
            check("success", p.success, &[bg], text);
        }
        for bg in [p.panel, p.surface, p.input_bg] {
            check("warning badge", p.warning, &[bg, p.warning_bg], text);
            check("notice", p.text, &[bg, p.warning_bg], text);
            check("success badge", p.success, &[bg, p.success_bg], text);
        }
        for ink in [p.text, p.muted] {
            check(
                "focused search result on hover",
                ink,
                &[p.panel, p.selected, p.selected],
                text,
            );
        }
        check("hovered Remove", p.danger, &[p.panel, p.selected], text);
        check(
            "setup indicator",
            p.danger,
            &[p.sidebar, p.selected, p.hover(true)],
            ui,
        );
        for bg in [p.panel, p.surface, p.input_bg] {
            check("switch off", p.text, &[bg, p.off], ui);
            check("download progress", p.progress_ink(), &[bg, p.off], ui);
        }
        check("switch on", p.accent_ink, &[p.accent], ui);
        let (normal, hover) = p.primary_fills();
        check("primary button", p.accent_ink, &[normal], text);
        check("hovered primary button", p.accent_ink, &[hover], text);
    }

    fn tap(rt: &mut Runtime<Model>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn focused(rt: &Runtime<Model>) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|element| element.focused)
            .expect("something has focus")
    }

    #[test]
    fn the_sidebar_is_one_tab_stop_and_the_arrows_change_section() {
        let mut rt = Runtime::new(model(None), view, MIN_SIZE, Env::new(true, 1.0));
        rt.frame(0.0);

        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("settings-search"));
        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("nav-general"));
        for page in Page::ALL.into_iter().skip(1) {
            tap(&mut rt, Key::Down);
            assert_eq!(rt.state.page, page);
            let tab = focused(&rt);
            assert_eq!(tab.label.as_deref(), Some(page.section().title));
            assert!(tab.focus_visible, "{}", page.section().id);
        }
        assert_eq!(rt.state.page, Page::Help);
        tap(&mut rt, Key::Up);
        assert_eq!(rt.state.page, Page::Labs);
        tap(&mut rt, Key::Tab);
        assert!(
            !focused(&rt).key.is_some_and(|key| key.starts_with("nav-")),
            "Tab leaves the sidebar for the section"
        );
    }

    #[test]
    fn sidebar_selection_and_panel_switch_on_the_first_frame() {
        for reduced in [false, true] {
            let mut rt = runtime(model(None));
            rt.set_system_reduced_motion(reduced);
            let selected = element_fill(&rt.elements(), "nav-general");
            let mut previous = "nav-general";
            for (tab, panel) in [("nav-labs", "labs"), ("nav-writing", "writing")] {
                let (x, y) = rt.find(tab).unwrap();
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                let elements = rt.elements();
                assert!(elements.iter().all(|e| !e.exiting));
                assert_eq!(element_fill(&elements, previous), Color::TRANSPARENT);
                assert_eq!(element_fill(&elements, tab), selected);
                for key in [tab, panel] {
                    let item = elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap();
                    assert_eq!(item.opacity, 1.0, "{key}");
                    assert_eq!(item.rect, item.target, "{key}");
                }
                previous = tab;
            }
        }
    }

    #[test]
    fn config_file_search_opens_general_and_tabs_to_open_folder() {
        let (mut state, saved) = recording(model(None));
        state.page = Page::Writing;
        let mut rt = Runtime::new(state, view, MIN_SIZE, Env::new(true, 1.0));
        tap(&mut rt, Key::Tab);
        tap(&mut rt, Key::Text("config file".into()));
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.page, Page::General);
        let entry = focused(&rt);
        assert_eq!(entry.key.as_deref(), Some("settings-entry-settings-file"));
        assert_eq!(entry.label.as_deref(), Some("Config file"));
        assert!(entry.visible[3] >= entry.rect[3] - 0.5);
        assert!(saved.lock().unwrap().is_empty());
        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("open-config-folder"));
        tap(&mut rt, Key::Text(" ".into()));
        assert_eq!(*saved.lock().unwrap(), [SettingsChange::OpenConfigFolder]);
        assert!(!SettingsChange::OpenConfigFolder.writes_config());
    }

    #[test]
    fn search_opens_the_matching_setting_and_tabs_into_its_controls() {
        let mut state = model(None);
        state.page = Page::Dictionary;
        let mut rt = Runtime::new(state, view, MIN_SIZE, Env::new(true, 1.0));
        tap(&mut rt, Key::Tab);
        tap(&mut rt, Key::Text(" HOTKEY fix ".into()));
        assert_eq!(rt.state.page, Page::Dictionary);
        assert_eq!(
            rt.elements()
                .into_iter()
                .find(|row| row.key.as_deref() == Some("search-result-shortcuts"))
                .unwrap()
                .label
                .as_deref(),
            Some("Shortcuts, General")
        );
        assert!(rt.find("nav-dictionary").is_some());

        tap(&mut rt, Key::Down);
        assert_eq!(focused(&rt).key.as_deref(), Some("search-result-shortcuts"));
        assert!(focused(&rt).focus_visible);
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.page, Page::General);
        assert!(rt.state.search_input.text.is_empty());
        assert_eq!(
            focused(&rt).key.as_deref(),
            Some("settings-entry-shortcuts")
        );
        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("record-Fix"));

        rt.update(|_, tx| tx.focus("settings-search", true));
        tap(&mut rt, Key::Text("third-party".into()));
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.page, Page::Help);
        let destination = focused(&rt);
        assert_eq!(destination.key.as_deref(), Some("settings-entry-licences"));
        assert!(destination.visible[3] >= destination.rect[3] - 0.5);
    }

    #[test]
    fn search_escape_and_clear_return_to_the_previous_section() {
        let mut state = model(None);
        state.page = Page::Writing;
        let mut rt = Runtime::new(state, view, MIN_SIZE, Env::new(false, 1.0));
        tap(&mut rt, Key::Tab);
        tap(&mut rt, Key::Text("no such setting".into()));
        assert!(rt.find("settings-search-empty").is_some());
        tap(&mut rt, Key::Escape);
        assert_eq!(rt.state.page, Page::Writing);
        assert_eq!(focused(&rt).key.as_deref(), Some("nav-writing"));
        assert!(rt.find("settings-search-empty").is_none());
        assert!(rt.state.search_input.text.is_empty());

        // An empty search field still uses Rune's ordinary Escape behavior.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(focused(&rt).key.as_deref(), Some("settings-search"));
        tap(&mut rt, Key::Escape);
        assert!(!rt.has_focus());

        tap(&mut rt, Key::Tab);
        tap(&mut rt, Key::Text("spelling".into()));
        for id in [
            "instant-spelling-only-fix",
            #[cfg(target_os = "linux")]
            "spelling-other-apps",
            #[cfg(not(feature = "local-only"))]
            "correction-engine",
            "dictionary",
        ] {
            tap(&mut rt, Key::Down);
            assert_eq!(focused(&rt).key.unwrap(), format!("search-result-{id}"));
        }
        tap(&mut rt, Key::Escape);
        assert_eq!(focused(&rt).key.as_deref(), Some("nav-writing"));

        rt.update(|_, tx| tx.focus("settings-search", true));
        tap(&mut rt, Key::Text("tone".into()));
        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("clear-settings-search"));
        tap(&mut rt, Key::Enter);
        assert_eq!(focused(&rt).key.as_deref(), Some("nav-writing"));
        tap(&mut rt, Key::Down);
        assert_eq!(rt.state.page, Page::Models);
    }

    #[test]
    fn search_spans_all_sections_and_only_matches_public_copy() {
        let mut state = model(None);
        state.info.config.dictionary.insert("fixturelexeme".into());
        state.info.config.blocklist.insert("fixtureappid".into());
        state.info.open_apps = Some(Ok(vec![OpenApp {
            id: "fixturewindowid".into(),
            name: "fixturewindowtitle".into(),
        }]));
        state.info.rewrite.provider = RewriteChoice::OpenAi;
        state.info.rewrite.endpoint = "https://fixtureendpoint.invalid".into();
        state.info.rewrite.model = "fixturemodelname".into();
        #[cfg(not(feature = "local-only"))]
        {
            state.key_input = TextEdit::new("fixturekeyvalue");
        }
        state.info.keys[0].label = Some("fixturechord".into());
        state.on_change = Some(Arc::new(|_| panic!("search must not save settings")));
        let mut rt = Runtime::new(state, view, MIN_SIZE, Env::new(false, 1.0));
        for (page, query, id) in [
            (Page::General, "sign in", "launch-at-login"),
            (Page::Writing, "quiet hints", "how-much-help"),
            (Page::Models, "friendly", "tone"),
            (Page::Theme, "theme graphite", "surface-theme"),
            (Page::Dictionary, "words gram treats", "dictionary"),
            (Page::Privacy, "blocklist", "blocklist"),
            (Page::Labs, "labs preview", "peek-before-fix"),
            (Page::Labs, "click to revert", "click-to-revert"),
            (Page::Labs, "pre-checked checklist", "pre-checked-checklist"),
            (Page::Labs, "instant spelling", "instant-spelling-only-fix"),
            #[cfg(target_os = "linux")]
            (Page::Labs, "live spelling", "spelling-other-apps"),
            #[cfg(target_os = "linux")]
            (Page::Labs, "labs", "spelling-other-apps"),
            (Page::Labs, "warm up", "warm-up-on-startup"),
            (Page::Labs, "ngram-simple", "speculative-decoding"),
            (Page::Labs, "speculative decoding", "speculative-decoding"),
            (Page::Help, "feedback", "feedback"),
            (Page::Help, "diagnostic report", "report"),
            #[cfg(not(feature = "local-only"))]
            (Page::Models, "credential", "api-key"),
            (Page::General, "toml", "settings-file"),
        ] {
            rt.update(|model, _| model.search_input = TextEdit::new(query));
            rt.frame(0.0);
            let key = format!("search-result-{id}");
            let result = rt
                .elements()
                .into_iter()
                .find(|row| row.key.as_deref() == Some(key.as_str()))
                .unwrap_or_else(|| panic!("missing result {id}"));
            assert!(result.label.unwrap().ends_with(page.section().title));
        }
        for value in [
            "advanced",
            "homophones",
            "correction strictness",
            "fixturelexeme",
            "fixtureappid",
            "fixturewindowid",
            "fixturewindowtitle",
            "fixtureendpoint",
            "fixturemodelname",
            "fixturekeyvalue",
            "fixturechord",
        ] {
            rt.update(|model, _| model.search_input = TextEdit::new(value));
            rt.frame(0.0);
            assert!(rt.find("settings-search-empty").is_some());
        }
        rt.update(|model, _| {
            model.info.rewrite.provider = RewriteChoice::Local;
            model.search_input = TextEdit::new("credential");
        });
        rt.frame(0.0);
        assert!(rt.find("settings-search-empty").is_some());
    }

    /// A state with a remote Provider, and one with the local model, changed shortcuts and the
    /// window picker: between them, every control a section can show.
    fn crowded(page: Page, remote: bool) -> Model {
        let mut info = model(None);
        info.page = page;
        info.info.config.always_on = true;
        info.info.config.dictionary = ["gram".to_owned(), "rune".to_owned()].into();
        info.info.available_update = Some(AvailableUpdate {
            version: "0.2.0".into(),
            sha256_hex: "ab".repeat(32),
        });
        info.info.setup.steps = all_setup_steps();
        if remote {
            info.info.rewrite.provider = RewriteChoice::OpenAi;
            info.info.rewrite.keyring_available = false;
            #[cfg(not(feature = "local-only"))]
            {
                info.confirm_file_key = true;
            }
            info.info.config.correction_engine = CorrectionEngine::Provider;
        } else {
            info.info.config.correction_engine = CorrectionEngine::LocalLlm;
            info.info.rewrite.model_bytes = 1;
            info.info
                .config
                .hotkeys
                .set(Trigger::Fix, Chord::parse("Ctrl+Alt+G").unwrap());
            info.picking = true;
            info.info.open_apps = Some(Ok(open_apps(8)));
        }
        info
    }

    #[test]
    fn tab_reaches_every_control_of_every_section_at_the_smallest_window() {
        for (page, remote) in Page::ALL.into_iter().flat_map(|p| [(p, true), (p, false)]) {
            let mut rt = Runtime::new(crowded(page, remote), view, MIN_SIZE, Env::new(true, 1.0));
            for _ in 0..30 {
                rt.frame(1.0 / 60.0);
            }
            let id = page.section().id;
            let wanted: HashSet<String> = rt
                .elements()
                .into_iter()
                .filter(|element| element.focusable && element.role != "tab")
                .map(|element| element.path)
                .collect();

            let mut reached = HashSet::new();
            for _ in 0..=wanted.len() {
                tap(&mut rt, Key::Tab);
                let control = focused(&rt);
                if control.role == "tab" {
                    continue;
                }
                let [x, y, w, h] = control.rect;
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= MIN_SIZE.0 && y + h <= MIN_SIZE.1,
                    "{id}: {:?} is off screen at {:?}",
                    control.key,
                    control.rect
                );
                assert!(
                    control.visible[3] >= h - 0.5,
                    "{id}: {:?} is clipped to {:?} from {:?}",
                    control.key,
                    control.visible,
                    control.rect
                );
                reached.insert(control.path);
            }
            assert_eq!(reached, wanted, "{id} remote={remote}");
        }
    }

    #[test]
    fn a_long_shortcut_error_stays_inside_the_smallest_window() {
        let mut info = model(None);
        info.list_error = Some(
            "gram's keys are not set up in Hyprland yet. Run Fix on Keys in Settings → Help & Troubleshooting."
                .into(),
        );
        let mut rt = Runtime::new(info, view, MIN_SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        let [x, _, w, _] = rect(&rt, "general-error");
        assert!(x + w <= MIN_SIZE.0 - CONTENT_PADDING + 0.5, "{x} + {w}");
    }

    #[cfg(feature = "local-only")]
    #[test]
    fn tester_settings_offer_only_local_ai() {
        let mut info = model(None);
        info.page = Page::Models;
        let mut rt = runtime(info);
        for key in ["download-model", "idle-current"] {
            assert!(rt.find(key).is_some(), "{key}");
        }
        for key in [
            "correction-engine-fast",
            "correction-engine-provider",
            "providers",
            "provider-openai",
            "api-key-field",
            "model-current",
            "endpoint-current",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        click(&mut rt, "nav-general");
        assert!(rt.find("correction-engine").is_none());
        for query in ["remote", "credential", "endpoint", "opencode"] {
            rt.update(|model, _| model.search_input = TextEdit::new(query));
            rt.frame(0.0);
            assert!(rt.find("settings-search-empty").is_some(), "{query}");
        }
    }

    #[test]
    fn models_actions_stay_aligned_with_the_tiers_as_status_changes() {
        fn check_row(rt: &Runtime<Model>, label: &str, action: &str) {
            let [left, top, width, height] = rect(rt, "model-tiers");
            let [x, y, w, h] = rect(rt, label);
            let [ax, ay, aw, ah] = rect(rt, action);
            assert!((x - left).abs() <= 0.5, "{label} left edge");
            assert!((ax + aw - left - width).abs() <= 0.5, "{action} right edge");
            assert!(
                ay >= top + height && x + w < ax,
                "{label} overlaps {action}"
            );
            assert!((y + h / 2.0 - ay - ah / 2.0).abs() <= 1.0, "{label} center");
        }

        for size in [MIN_SIZE, SIZE] {
            let (mut state, _) = recording(model(None));
            state.page = Page::Models;
            state.info.rewrite.model_bytes = 586_100_000;
            let mut rt = Runtime::new(state, view, size, Env::new(false, 1.0));
            rt.frame(0.0);
            for (tier, mb) in LocalModelTier::ALL.into_iter().zip([533, 1280, 2741]) {
                click(&mut rt, &rewrite::model_key(tier));
                check_row(&rt, "model-status", "download-model");
                let before = rect(&rt, "download-model");
                rt.update(|model, _| {
                    model.info.rewrite.offer = Some(gram_core::DownloadOffer {
                        name: tier.model_name().into(),
                        bytes: mb * 1_000_000,
                    });
                });
                rt.frame(0.0);
                assert!(page_text(&rt).contains(&format!("{mb} MB to download")));
                assert_eq!(rect(&rt, "download-model"), before);
                check_row(&rt, "model-status", "download-model");
                check_row(&rt, "model-disk", "delete-model");
            }

            click(&mut rt, "download-model");
            assert!(rt.find("download-model").is_none());
            let [left, _, width, _] = rect(&rt, "model-tiers");
            let [x, y, w, h] = rect(&rt, "cancel-download");
            let [px, py, pw, ph] = rect(&rt, "model-download-progress");
            let [bx, by, bw, _] = rect(&rt, "download-progress-bar");
            assert!((x + w - left - width).abs() <= 0.5);
            assert!(px + pw < x && bx + bw < x && py + ph <= by && by < y + h);

            rt.update(|model, _| {
                model.info.rewrite.download =
                    LocalDownloadState::Failed("Download stopped.".into());
            });
            rt.frame(0.0);
            check_row(&rt, "model-status", "download-model");
            assert!(page_text(&rt).contains("Retry download"));
            assert!(rt.find("cancel-download").is_none());
            assert!(rt.find("download-progress-bar").is_none());
            let [_, y, _, h] = rect(&rt, "download-model");
            assert!(rect(&rt, "model-download-error")[1] >= y + h);
        }
    }

    #[test]
    fn models_shows_selection_download_and_disk_status() {
        let mut info = model(None);
        info.page = Page::Models;
        info.info.rewrite.model_installed = true;
        info.info.rewrite.ready_models = vec![LocalModelTier::Fast, LocalModelTier::Balanced];
        info.info.rewrite.model_bytes = 1_900_000_000;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        let labels = page_text(&rt);
        for line in [
            "Fast · Qwen3.5-0.8B · ~533 MB · Ready",
            "Balanced · Qwen3.5-2B · ~1.28 GB · Ready",
            "Accurate · Qwen3.5-4B · ~2.74 GB",
            "Models and runtime · 1900.0 MB on disk",
        ] {
            assert!(labels.contains(line), "missing {line}");
        }
        click(&mut rt, "local-model-accurate");
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::LocalLlm
        );
        assert!(page_text(&rt).contains("Not downloaded"));
        assert!(rt.find("delete-model").is_some());
        click(&mut rt, "download-model");
        assert!(page_text(&rt).contains("Starting Qwen3.5-4B download"));

        click(&mut rt, "cancel-download");
        click(&mut rt, "local-model-balanced");
        assert!(rt.find("download-model").is_none());
        assert_eq!(rt.state.info.rewrite.local_model, LocalModelTier::Balanced);
        assert!(rt.state.info.rewrite.model_installed);
        click(&mut rt, "delete-model");
        assert!(rt.state.info.rewrite.ready_models.is_empty());
        assert!(rt.find("model-disk").is_none());
        assert!(rt.find("download-model").is_some());
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::LocalModel(LocalModelTier::Accurate),
                SettingsChange::DownloadLocalModel(LocalModelTier::Accurate),
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::LocalModel(LocalModelTier::Balanced),
                SettingsChange::DeleteLocalModel,
            ]
        );
    }

    #[test]
    fn switching_while_downloading_waits_for_the_published_selection() {
        let mut info = model(None);
        info.page = Page::Models;
        info.info.rewrite.download = LocalDownloadState::Downloading { done: 1, total: 10 };
        info.on_change = Some(Arc::new(|change| {
            assert_eq!(change, SettingsChange::LocalModel(LocalModelTier::Balanced));
            Ok(SettingsSave::AwaitingReload)
        }));
        let mut rt = runtime(info);
        click(&mut rt, "local-model-balanced");
        assert_eq!(rt.state.info.rewrite.local_model, LocalModelTier::Fast);
        assert!(page_text(&rt).contains("Downloading Qwen3.5-0.8B"));
    }

    #[test]
    fn models_is_the_only_home_for_the_local_model_and_idle_unload() {
        let mut rt = runtime(model(None));
        assert!(rt.find("nav-rewrite").is_none());
        click(&mut rt, "nav-models");
        for key in ["local-model", "download-model", "idle-current", "tone"] {
            assert!(rt.find(key).is_some(), "{key}");
        }
        click(&mut rt, "nav-general");
        assert!(rt.find("settings-file-path").is_some());
        for key in ["local-model", "download-model", "idle-current", "providers"] {
            assert!(rt.find(key).is_none(), "{key}");
        }
    }

    #[test]
    fn model_search_opens_models_with_enter() {
        for query in [
            "rewrite",
            "tone",
            "model",
            "models",
            "local",
            "qwen",
            "idle",
            "unload",
            "idle unload",
            "provider",
        ] {
            let mut state = model(None);
            state.info.config.always_on = true;
            #[cfg(not(feature = "local-only"))]
            {
                state.info.rewrite.provider = RewriteChoice::OpenAi;
            }
            let mut rt = runtime(state);
            tap(&mut rt, Key::Tab);
            tap(&mut rt, Key::Text(query.into()));
            tap(&mut rt, Key::Enter);
            assert_eq!(rt.state.page, Page::Models, "{query}");
            assert!(rt.state.search_destination.is_some(), "{query}");
        }
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn a_long_endpoint_and_model_name_stay_inside_the_smallest_window() {
        let mut info = model(None);
        info.page = Page::Models;
        info.info.rewrite.provider = RewriteChoice::OpenAi;
        info.info.rewrite.endpoint = format!("https://{}.example/v1", "long".repeat(40));
        info.info.rewrite.model = "model".repeat(40);
        let mut rt = Runtime::new(info, view, MIN_SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        for key in ["endpoint-current", "model-current"] {
            let [x, _, w, _] = rect(&rt, key);
            assert!(
                x + w <= MIN_SIZE.0 - CONTENT_PADDING + 0.5,
                "{key}: {x} + {w}"
            );
        }
    }

    #[test]
    fn the_content_fits_the_minimum_window() {
        let mut rt = Runtime::new(model(None), view, MIN_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.find("sidebar").is_some());
        assert!(rt.find("content").is_some());
    }

    #[test]
    fn the_window_follows_new_info_without_reopening() {
        let _lock = settings_lock();
        publish(SettingsInfo {
            config_path: "/a".into(),
            ..SettingsInfo::default()
        });
        let mut model = Model::new(false);
        let mut tx = Tx::default();
        assert!(!poll(&mut model, 0.0, &mut tx), "nothing new yet");

        publish(SettingsInfo {
            config_path: "/a".into(),
            config_error: Some("config.toml is not valid (line 2)".into()),
            ..SettingsInfo::default()
        });

        assert!(poll(&mut model, 0.0, &mut tx));
        assert_eq!(
            model.info.config_error.as_deref(),
            Some("config.toml is not valid (line 2)")
        );
        assert!(!poll(&mut model, 0.0, &mut tx));
    }

    #[test]
    fn an_offered_fix_shortcut_is_answered_from_the_next_poll() {
        let _lock = settings_lock();
        let mut state = model(None);
        state.page = Page::Writing;
        state.on_practice = Some(Arc::new(|_| {
            Err(gram_core::SurfaceError::Correction(
                gram_core::CorrectionError::Unavailable,
            ))
        }));
        let mut rt = shortcut_runtime(state);
        rt.poll = Some(poll);
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let reply = queue_practice_fix().unwrap().reply;
        assert!(reply.try_recv().is_err(), "the request waits for the poll");
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            reply
                .recv_timeout(Duration::from_secs(1))
                .unwrap_or_else(|_| panic!("the poll answered")),
            crate::PracticeFixAnswer::Taken(false, "Correction engine unavailable".into())
        );
        settings_visibility(false);
    }

    /// Live spelling turned off and a Fix shortcut queued before the same poll: the
    /// shortcut must see the opt-out first, so it fixes what a fresh full check finds.
    #[test]
    fn a_fix_shortcut_in_the_same_poll_as_the_live_opt_out_ignores_live_keeps() {
        let _lock = settings_lock();
        let mut state = model(None);
        state.page = Page::Writing;
        state.info.config.live_spelling_practice = true;
        state.on_practice = Some(Arc::new(offline_practice_edits));
        state.on_practice_spelling = Some(Arc::new(offline_practice_spelling));
        publish(state.info.clone());
        state.seen = SHARED.lock().unwrap().version;
        let mut rt = shortcut_runtime(state);
        rt.poll = Some(poll);
        rt.update(|_, tx| tx.focus_when_shown("writing-practice-field", true));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        // Keep a live offer, then let Check now count the rest: the kept word is left out.
        for ch in " teh ".chars() {
            rt.paste(ch.encode_utf8(&mut [0; 4]));
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.writing_practice.live.offer().is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "writing-practice-action");
        assert!(page_text(&rt).contains("2 to fix"));
        rt.update(|_, tx| tx.focus("writing-practice-field", true));
        rt.frame(1.0 / 60.0);

        // Both reach Settings before its next poll.
        let mut off = rt.state.info.clone();
        off.config.live_spelling_practice = false;
        publish(off);
        let reply = queue_practice_fix().unwrap().reply;
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            reply.recv_timeout(Duration::from_secs(1)).ok(),
            Some(crate::PracticeFixAnswer::Taken(true, "3 fixed".into()))
        );
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{} the ", gram_core::PRACTICE_FIXED)
        );
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods {
                ctrl: !cfg!(target_os = "macos"),
                cmd: cfg!(target_os = "macos"),
                ..Mods::default()
            },
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.writing_practice.input.text,
            format!("{} teh ", gram_core::PRACTICE_TEXT)
        );
        settings_visibility(false);
    }

    #[test]
    fn a_stale_or_replaced_fix_shortcut_request_is_refused_not_applied() {
        let _lock = settings_lock();
        let mut model = model(None);
        model.page = Page::Writing;
        // A stale press must not run the correction at all.
        model.on_practice = Some(Arc::new(|_| {
            panic!("a refused press must not check the practice text")
        }));
        let mut tx = Tx::default();
        tx.focus("writing-practice-field", true);

        // A second press replaces the first, which is refused at once.
        settings_visibility(true);
        let first_reply = queue_practice_fix().unwrap().reply;
        let second_reply = queue_practice_fix().unwrap().reply;
        assert_eq!(first_reply.try_recv(), Ok(crate::PracticeFixAnswer::Drop));

        std::thread::sleep(PRACTICE_FIX_STALE + Duration::from_millis(60));
        poll(&mut model, 0.0, &mut tx);
        assert_eq!(
            second_reply.recv_timeout(Duration::from_secs(1)).ok(),
            Some(crate::PracticeFixAnswer::Drop),
            "a stale press is dropped and does not reach the desktop"
        );
        settings_visibility(false);
    }

    pub(super) fn type_into(rt: &mut Runtime<Model>, field: &str, text: &str) {
        click(rt, field);
        // A secure field ignores IME. Paste is how a password reaches it.
        if field == "api-key-field" {
            rt.paste(text);
        } else {
            rt.ime(Ime::Commit(text.into()));
        }
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn a_dictionary_word_is_added_and_the_field_clears() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-dictionary");
        assert!(rt.find("dictionary-empty").is_some());

        type_into(&mut rt, "dictionary-input-field", "Hyprland");
        click(&mut rt, "dictionary-add");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::AddDictionaryWord("Hyprland".into())]
        );
        assert!(
            rt.find("word-hyprland").is_some(),
            "the word is listed at once"
        );
        assert!(rt.find("dictionary-empty").is_none());
        assert_eq!(rt.state.dictionary_input.text, "");
    }

    #[test]
    fn a_dictionary_word_is_removed() {
        let (mut model, saved) = recording(model(None));
        model.info.config.dictionary = ["gram".to_owned(), "rune".to_owned()].into();
        let mut rt = runtime(model);
        click(&mut rt, "nav-dictionary");

        click(&mut rt, "remove-word-gram");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::RemoveDictionaryWord("gram".into())]
        );
        assert!(rt.find("word-gram").is_none());
        assert!(rt.find("word-rune").is_some());
    }

    #[test]
    fn a_dictionary_entry_with_spaces_or_nothing_is_refused_in_the_window() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-dictionary");

        click(&mut rt, "dictionary-add");
        assert!(rt.find("dictionary-error").is_some(), "empty");
        type_into(&mut rt, "dictionary-input-field", "two words");
        click(&mut rt, "dictionary-add");

        assert!(rt.find("dictionary-error").is_some());
        assert!(saved.lock().unwrap().is_empty());
        assert_eq!(
            rt.state.dictionary_input.text, "two words",
            "kept for editing"
        );
    }

    #[test]
    fn a_word_already_in_the_dictionary_is_not_written_again() {
        let (mut model, saved) = recording(model(None));
        model.info.config.dictionary = ["gram".to_owned()].into();
        let mut rt = runtime(model);
        click(&mut rt, "nav-dictionary");

        type_into(&mut rt, "dictionary-input-field", "GRAM");
        click(&mut rt, "dictionary-add");

        assert!(saved.lock().unwrap().is_empty());
        assert_eq!(rt.state.dictionary_input.text, "");
    }

    #[test]
    fn privacy_stats_preview_and_reset_follow_consent() {
        let (initial, saved) = recording(model(None));
        let mut rt = runtime(initial);
        click(&mut rt, "nav-privacy");
        assert!(rt.find("stats-preview").is_none());
        assert!(rt.find("reset-stats-id").is_none());
        click(&mut rt, "share-stats-switch");
        assert!(page_text(&rt).contains("No event recorded yet."));
        rt.update(|model, _| model.info.last_telemetry_event = Some(r#"{"flow":"fix"}"#.into()));
        rt.frame(0.0);
        assert!(page_text(&rt).contains(r#"{"flow":"fix"}"#));
        click(&mut rt, "reset-stats-id");
        assert!(page_text(&rt).contains("No event recorded yet."));
        click(&mut rt, "share-stats-switch");
        assert!(rt.find("stats-preview").is_none());
        assert_eq!(
            *saved.lock().unwrap(),
            [
                SettingsChange::Telemetry(true),
                SettingsChange::ResetTelemetryId,
                SettingsChange::Telemetry(false)
            ]
        );
    }

    #[test]
    fn privacy_shows_each_default_app_once_and_states_the_fixed_rules() {
        let mut rt = runtime(model(None));
        click(&mut rt, "nav-privacy");

        for app in ["keepassxc", "1password", "bitwarden"] {
            assert!(rt.find(&format!("blocked-{app}")).is_some(), "{app}");
        }
        for rule in ["rule-passwords", "rule-triggers", "rule-telemetry"] {
            assert!(rt.find(rule).is_some(), "{rule}");
        }
        assert!(rt.find("blocklist-upgrade-note").is_none());
        assert!(
            rt.find("app-picker").is_none(),
            "the picker opens on request"
        );
    }

    #[test]
    fn privacy_explains_new_defaults_in_a_saved_blocklist() {
        let mut model = model(None);
        model.info.blocklist_defaults_added = true;
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        assert!(rt.find("blocklist-upgrade-note").is_some());
        assert!(rt.find("unblock-apple passwords").is_some());
    }

    #[test]
    fn blocking_by_class_writes_it_and_lists_the_app() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        type_into(&mut rt, "app-input-field", "org.example.Vault");
        click(&mut rt, "app-add");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::AddBlockedApp("org.example.Vault".into())]
        );
        assert!(rt.find("blocked-org.example.vault").is_some());
        assert_eq!(rt.state.app_input.text, "");
    }

    #[test]
    fn an_app_is_unblocked_under_every_one_of_its_ids() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        click(&mut rt, "unblock-keepassxc");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::RemoveBlockedApps(vec![
                "keepassxc".into(),
                "org.keepassxc.keepassxc".into()
            ])]
        );
        assert!(rt.find("blocked-keepassxc").is_none());
        assert!(rt.find("blocked-bitwarden").is_some());
    }

    #[test]
    fn the_window_picker_asks_for_the_open_windows_and_blocks_the_one_picked() {
        let asked = Arc::new(Mutex::new(0));
        let (mut model, saved) = recording(model(None));
        let count = asked.clone();
        model.on_list_apps = Some(Arc::new(move || *count.lock().unwrap() += 1));
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        click(&mut rt, "app-pick");
        assert_eq!(*asked.lock().unwrap(), 1, "the list is read when asked for");
        assert!(rt.find("picker-loading").is_some());

        // The daemon answers; KeePassXC is already blocked, so it is not offered.
        rt.update(|model, _| {
            model.info.open_apps = Some(Ok(vec![
                OpenApp {
                    id: "firefox".into(),
                    name: "firefox".into(),
                },
                OpenApp {
                    id: "org.keepassxc.keepassxc".into(),
                    name: "KeePassXC".into(),
                },
            ]))
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("pick-org.keepassxc.keepassxc").is_none());
        click(&mut rt, "pick-firefox");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::AddBlockedApp("firefox".into())]
        );
        assert!(rt.find("blocked-firefox").is_some());
        assert!(
            rt.find("app-picker").is_none(),
            "the picker closes after a pick"
        );
    }

    #[test]
    fn the_picker_says_when_the_windows_cannot_be_listed() {
        let mut model = model(None);
        model.picking = true;
        model.info.open_apps = Some(Err("Cannot list open windows".into()));
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");
        click(&mut rt, "app-pick");
        rt.update(|model, _| model.info.open_apps = Some(Err("Cannot list open windows".into())));
        rt.frame(1.0 / 60.0);

        assert!(rt.find("picker-error").is_some());
    }

    #[test]
    fn about_shows_the_version_the_licence_and_the_credits() {
        let mut rt = runtime(model(None));
        assert!(rt.find("sidebar-brand").is_some());
        click(&mut rt, "nav-help");

        assert!(rt.find("about-brand").is_some());
        assert!(rt.find("version").is_some());
        assert!(rt.find("licence").is_some());
        assert!(rt.find("credit-spelling").is_some());
        assert!(page_text(&rt).contains("Spelling comes from Harper"));
        assert!(rt.find("copy-licences").is_some());
        assert_eq!(pages::VERSION, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_blocklist_shows_one_row_per_app_sorted_by_name() {
        let apps = pages::blocked_apps(&Config::default());
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        let mut expected: Vec<_> = gram_core::DEFAULT_BLOCKLIST
            .into_iter()
            .map(|id| gram_core::known_app_name(id).expect("default app has a name"))
            .collect();
        expected.sort_unstable();
        expected.dedup();
        assert_eq!(names, expected);
        let one_password = apps.iter().find(|app| app.name == "1Password").unwrap();
        assert_eq!(one_password.ids.len(), 4);
        let keepass = apps.iter().find(|app| app.name == "KeePassXC").unwrap();
        assert_eq!(keepass.ids, ["keepassxc", "org.keepassxc.keepassxc"]);
    }

    #[test]
    fn apps_that_only_end_in_the_same_word_are_separate_rows() {
        let config = Config {
            blocklist: ["org.alpha.editor".to_owned(), "org.beta.editor".to_owned()].into(),
            ..Config::default()
        };
        let apps = pages::blocked_apps(&config);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].ids, ["org.alpha.editor"]);
        assert_eq!(apps[1].ids, ["org.beta.editor"]);
    }

    #[test]
    fn an_app_id_that_only_contains_a_known_name_is_its_own_row() {
        // "notbitwarden" is not Bitwarden: a known app matches only as a whole ID,
        // so it never shares (or is removed with) the Bitwarden row.
        let config = Config {
            blocklist: ["bitwarden".to_owned(), "notbitwarden".to_owned()].into(),
            ..Config::default()
        };
        let apps = pages::blocked_apps(&config);
        let names: Vec<_> = apps.iter().map(|app| app.name.as_str()).collect();
        assert_eq!(names, ["Bitwarden", "notbitwarden"]);
        assert_eq!(apps[0].ids, ["bitwarden"]);
        assert_eq!(apps[1].ids, ["notbitwarden"]);
    }

    #[test]
    fn unblocking_one_app_leaves_another_with_the_same_last_word() {
        let (mut model, saved) = recording(model(None));
        model.info.config.blocklist =
            ["org.alpha.editor".to_owned(), "org.beta.editor".to_owned()].into();
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        click(&mut rt, "unblock-org.alpha.editor");

        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::RemoveBlockedApps(vec![
                "org.alpha.editor".into()
            ])]
        );
        assert!(rt.state.info.config.blocks("org.beta.editor"));
        assert!(!rt.state.info.config.blocks("org.alpha.editor"));
    }

    #[test]
    fn a_window_class_with_spaces_or_capitals_is_one_id_for_saving_and_checking() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-privacy");

        type_into(&mut rt, "app-input-field", "Visual Studio Code");
        click(&mut rt, "app-add");
        assert_eq!(
            *saved.lock().unwrap(),
            [SettingsChange::AddBlockedApp("Visual Studio Code".into())]
        );
        assert!(rt.state.info.config.blocks("visual studio code"));

        // Picking `Éditeur` saves the lower-case ID, and the check finds it again.
        rt.update(|model, _| model.pick_app("Éditeur".into()));
        assert!(rt.state.info.config.blocks("Éditeur"));
        assert!(rt.state.info.config.blocks("éditeur"));
        let apps = pages::blocked_apps(&rt.state.info.config);
        let editeur = apps.iter().find(|app| app.key == "éditeur").unwrap();
        rt.update(|model, _| model.unblock_apps(editeur.ids.clone()));
        assert!(!rt.state.info.config.blocks("Éditeur"));
    }

    fn open_apps(count: usize) -> Vec<OpenApp> {
        (0..count)
            .map(|n| OpenApp {
                id: format!("org.example.app{n:02}"),
                name: format!("App {n:02}"),
            })
            .collect()
    }

    fn rect(rt: &Runtime<Model>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("no {key}"))
            .rect
    }

    #[test]
    fn a_long_picker_scrolls_and_leaves_the_blocklist_a_viewport() {
        let mut model = model(None);
        model.picking = true;
        model.page = Page::Privacy;
        model.info.open_apps = Some(Ok(open_apps(15)));
        let mut rt = Runtime::new(model, view, MIN_SIZE, Env::new(true, 1.0));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let picker = rect(&rt, "app-picker");
        let list = rect(&rt, "picker-list");
        let blocklist = rect(&rt, "blocklist");
        assert!(
            list[3] <= pages::PICKER_MAX_HEIGHT + 0.5,
            "the picker list is bounded ({})",
            list[3]
        );
        assert!(
            picker[1] + picker[3] <= MIN_SIZE.1,
            "the picker is in the window"
        );
        assert!(
            blocklist[3] >= 60.0 && blocklist[1] < MIN_SIZE.1,
            "the Blocklist keeps a viewport: {blocklist:?}"
        );

        // The last entry is not on screen yet; scrolling the list brings it into view.
        let last = "pick-org.example.app14";
        let before = rect(&rt, last);
        assert!(before[1] > list[1] + list[3], "below the viewport");
        let (x, y) = (list[0] + list[2] / 2.0, list[1] + list[3] / 2.0);
        for _ in 0..40 {
            rt.wheel(x, y, -120.0);
            rt.frame(1.0 / 60.0);
        }
        let after = rect(&rt, last);
        assert!(
            after[1] >= list[1] && after[1] + after[3] <= list[1] + list[3] + 0.5,
            "reachable by scrolling: {after:?} in {list:?}"
        );
    }

    #[test]
    fn the_picker_tells_no_open_windows_from_all_of_them_blocked() {
        let mut model = model(None);
        model.picking = true;
        model.page = Page::Privacy;
        model.info.open_apps = Some(Ok(Vec::new()));
        let mut rt = runtime(model);
        assert!(rt.find("picker-empty").is_some());
        let none = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("picker-empty"))
            .and_then(|e| e.text)
            .unwrap();
        assert_eq!(none, "No windows are open.");

        rt.update(|model, _| {
            model.info.open_apps = Some(Ok(vec![OpenApp {
                id: "bitwarden".into(),
                name: "Bitwarden".into(),
            }]))
        });
        rt.frame(1.0 / 60.0);
        let all = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("picker-empty"))
            .and_then(|e| e.text)
            .unwrap();
        assert_eq!(all, "Every open app is already on the Blocklist.");
    }

    #[test]
    fn a_dictionary_word_gram_cannot_protect_whole_is_refused_in_the_window() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-dictionary");

        type_into(&mut rt, "dictionary-input-field", "c++");
        click(&mut rt, "dictionary-add");

        assert!(rt.find("dictionary-error").is_some());
        assert!(saved.lock().unwrap().is_empty());
    }

    fn step(id: &str, title: &str, state: gram_core::setup::StepState) -> gram_core::StepReport {
        gram_core::StepReport {
            id: id.into(),
            title: title.into(),
            needs_app_restart: false,
            applied_fix: false,
            state,
        }
    }

    #[test]
    fn long_settings_paths_and_error_words_wrap_at_minimum_size() {
        let marker = "long".repeat(90);
        for (page, key) in [
            (Page::General, "settings-file-path"),
            (Page::Dictionary, "dictionary-error"),
        ] {
            let mut state = model(None);
            state.page = page;
            state.info.config_path = format!("/{marker}/config.toml");
            state.list_error = Some(marker.clone());
            let mut rt = Runtime::new(state, view, MIN_SIZE, Env::new(false, 1.0));
            rt.frame(0.0);
            let [x, _, w, h] = element_rect(&rt, key);
            assert!(x + w <= MIN_SIZE.0 - CONTENT_PADDING + 0.5);
            assert!(h > 32.0, "{key} must wrap within the settings pane");
        }
    }

    #[test]
    fn copy_command_copies_the_platform_report_command() {
        let mut state = model(None);
        state.page = Page::Help;
        let mut rt = runtime(state);
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        assert!(clipboard.text().is_none());

        click(&mut rt, "copy-report");

        assert_eq!(
            clipboard.text().as_ref().map(|text| text.as_str()),
            Some(crate::platform::REPORT_COMMAND)
        );
    }

    #[test]
    fn settings_opens_on_setup_when_a_check_fails_and_dots_the_sidebar() {
        let _lock = settings_lock();
        publish(SettingsInfo::default());
        let quiet = runtime(Model::new(false));
        assert_eq!(quiet.state.page, Page::General);
        assert!(quiet.find("setup-dot").is_none());

        let mut broken = SettingsInfo::default();
        broken.setup.attention = true;
        publish(broken);
        let dotted = runtime(Model::new(false));
        assert_eq!(dotted.state.page, Page::Help);
        assert!(dotted.find("setup-dot").is_some());
        publish(SettingsInfo::default());
    }

    #[test]
    fn a_second_request_moves_an_open_window_to_help_only_when_setup_needs_it() {
        let _lock = settings_lock();
        let mut tx = Tx::default();
        publish(SettingsInfo::default());
        let mut model = Model::new(false);
        model.go_to(Page::Dictionary, &mut tx);

        show_setup(false);
        poll(&mut model, 0.0, &mut tx);
        assert_eq!(model.page, Page::Dictionary);

        show_setup(true);
        poll(&mut model, 0.0, &mut tx);
        assert_eq!(model.page, Page::Help);

        let mut broken = SettingsInfo::default();
        broken.setup.attention = true;
        publish(broken);
        model.go_to(Page::Dictionary, &mut tx);
        show_setup(false);
        poll(&mut model, 0.0, &mut tx);
        assert_eq!(model.page, Page::Help);
        publish(SettingsInfo::default());
    }

    #[test]
    fn setup_displays_manual_hyprland_binds_on_separate_lines_without_fix_button() {
        use gram_core::setup::StepState;
        let mut model = model(None);
        model.page = Page::Help;
        let paste = [
            "bindd = SUPER, period, gram fix, exec, /home/user/.local/share/gram/versions/current/gram trigger fix",
            "bindd = SUPER SHIFT, period, gram review, exec, /home/user/.local/share/gram/versions/current/gram trigger review",
            "bindd = SUPER ALT, period, gram rewrite, exec, /home/user/.local/share/gram/versions/current/gram trigger rewrite",
            "layerrule = no_anim on, match:namespace gram-status",
        ]
        .join("\n");
        let guidance = format!(
            "Add these lines to /home/user/.config/hypr/hyprland.conf (gram does not edit hyprland.conf):\n{paste}"
        );
        model.info.setup.steps = vec![
            step("welcome", "Welcome", StepState::Ready { warning: None }),
            step(
                "accessibility",
                "Accessibility",
                StepState::Ready { warning: None },
            ),
            step(
                "input-method",
                "Input method",
                StepState::Ready { warning: None },
            ),
            step(
                "keys",
                "Keys",
                StepState::Manual {
                    guidance: guidance.clone(),
                },
            ),
            step(
                "restarts",
                "App restarts",
                StepState::Ready { warning: None },
            ),
            step("try-it", "Try it", StepState::Ready { warning: None }),
        ];

        let mut rt = Runtime::new(model, view, MIN_SIZE, Env::new(true, 1.0));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("fix-keys").is_none());
        let rendered = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("step-line-keys"))
            .and_then(|element| element.text)
            .unwrap();
        assert_eq!(rendered, guidance);

        let setup = rect(&rt, "help");
        let keys_line = rect(&rt, "step-line-keys");
        assert!(
            keys_line[0] + keys_line[2] <= setup[0] + setup[2] + 0.5,
            "manual Hyprland paste lines stay inside the Setup viewport at MIN_SIZE: {keys_line:?} in {setup:?}"
        );
        assert!(
            keys_line[0] + keys_line[2] <= MIN_SIZE.0 - 32.0 + 0.5,
            "manual Hyprland paste lines stay inside the window at MIN_SIZE: {keys_line:?}"
        );

        let try_again = wheel_to(&mut rt, "help", "practice-again");
        assert!(
            try_again[1] >= setup[1] && try_again[1] + try_again[3] <= setup[1] + setup[3] + 0.5,
            "Try again button is reachable by scrolling Setup at MIN_SIZE: {try_again:?} in {setup:?}"
        );
    }

    #[test]
    fn macos_setup_opens_accessibility_settings_only_when_clicked() {
        use gram_core::setup::StepState;
        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup.steps = vec![step(
            "mac-accessibility",
            "Accessibility",
            StepState::NeedsFix {
                guidance: mac_guidance::access_off(),
            },
        )];
        let actions = Arc::new(Mutex::new(Vec::new()));
        let sink = actions.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));

        let mut rt = runtime(model);
        assert!(actions.lock().unwrap().is_empty());
        assert!(page_text(&rt).contains(&mac_guidance::access_off()));
        click(&mut rt, "fix-mac-accessibility");
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            &[SetupAction::Fix("mac-accessibility".into())]
        );
    }

    #[test]
    fn the_setup_page_lists_restarts_and_seeds_the_practice_field() {
        use gram_core::setup::StepState;
        use gram_core::{AppRestart, PRACTICE_TEXT};

        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: false,
            focus_index: 0,
            attention: true,
            practice: PRACTICE_TEXT.into(),
            restarts: vec![
                AppRestart {
                    name: "Slack".into(),
                    readable: false,
                },
                AppRestart {
                    name: "Chromium".into(),
                    readable: true,
                },
            ],
            restarts_error: None,
            steps: vec![
                step(
                    "restarts",
                    "Restarts",
                    StepState::NeedsFix {
                        guidance: "Restart Slack".into(),
                    },
                ),
                step("try-it", "Try it", StepState::Ready { warning: None }),
            ],
        };
        let rt = runtime(model);
        assert!(rt.find("restart-Slack").is_some());
        assert!(rt.find("restart-Slack-done").is_none());
        assert!(rt.find("restart-Chromium-done").is_some());
        assert!(rt.find("restart-Firefox").is_none());
        assert!(rt.find(gram_core::SETUP_SHORTCUT_PRACTICE_FIELD).is_some());
        assert_eq!(rt.state.practice.text, PRACTICE_TEXT);
        assert!(
            rt.find("fix-restarts").is_none(),
            "gram does not restart apps"
        );
        let line = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("step-line-restarts"))
            .and_then(|element| element.text)
            .unwrap();
        assert!(
            line.contains("Restart these open apps"),
            "plain-English restarts guidance: {line}"
        );
        assert!(rt.find("practice-again").is_some());
        let input_box = rect(&rt, "practice-input-box");
        let try_again = rect(&rt, "practice-again");
        assert!(
            input_box[2] > try_again[2] * 2.0,
            "practice text box ({input_box:?}) should be unmistakably wider than the compact Try again button ({try_again:?})"
        );
    }

    #[test]
    fn guided_setup_hides_technical_jargon_until_expanded_and_supports_back() {
        use gram_core::setup::StepState;

        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: true,
            focus_index: 1,
            attention: true,
            practice: gram_core::PRACTICE_TEXT.into(),
            restarts: Vec::new(),
            restarts_error: None,
            steps: vec![
                step("welcome", "Welcome", StepState::Ready { warning: None }),
                step(
                    "accessibility",
                    "Accessibility",
                    StepState::NeedsFix {
                        guidance: "Add --force-renderer-accessibility to chromium-flags.conf."
                            .into(),
                    },
                ),
            ],
        };
        let actions = Arc::new(Mutex::new(Vec::new()));
        let sink = actions.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));

        let mut rt = runtime(model);
        let counter = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("setup-step-counter"))
            .and_then(|element| element.text)
            .unwrap();
        assert_eq!(counter, "Step 2 of 2");
        assert!(
            !page_text(&rt).contains("--force-renderer-accessibility"),
            "raw technical flags stay tucked behind Technical details by default"
        );
        assert!(rt.find("step-details-accessibility").is_none());

        click(&mut rt, "details-toggle-accessibility");
        assert!(rt.find("step-details-accessibility").is_some());
        assert!(page_text(&rt).contains("--force-renderer-accessibility"));

        click(&mut rt, "setup-back");
        assert_eq!(actions.lock().unwrap().as_slice(), &[SetupAction::Back]);
    }

    #[test]
    fn failed_fix_opens_details_and_unsupported_platform_hides_dead_fix_button() {
        use gram_core::setup::StepState;

        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: false,
            focus_index: 0,
            attention: true,
            practice: gram_core::PRACTICE_TEXT.into(),
            restarts: Vec::new(),
            restarts_error: None,
            steps: vec![
                step(
                    "accessibility",
                    "Accessibility",
                    StepState::NeedsFix {
                        guidance: "Write failed: permission denied".into(),
                    },
                ),
                step(
                    "keys",
                    "Keys",
                    StepState::NeedsFix {
                        guidance: "Omarchy was not detected. Configure Hyprland binds manually."
                            .into(),
                    },
                ),
            ],
        };
        let mut rt = runtime(model);

        // Non-Omarchy guidance is shown directly with no dead Fix button.
        assert!(rt.find("fix-keys").is_none());
        assert!(page_text(&rt).contains("Omarchy was not detected."));

        // Clicking Fix opens technical details and shows a retry note if the step stays NeedsFix.
        assert!(rt.find("step-details-accessibility").is_none());
        click(&mut rt, "fix-accessibility");
        assert!(rt.find("step-details-accessibility").is_some());
        assert!(rt.find("step-retry-note-accessibility").is_some());
        assert!(page_text(&rt).contains("Write failed: permission denied"));
    }

    #[test]
    fn setup_changes_without_pending_consent_does_not_say_permission_needed() {
        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup_changes = vec![ShownChange {
            path: Some("/home/u/.config/hypr/gram.lua".into()),
            preview: "-- gram binds".into(),
            needs_yes: false,
            seq: 1,
        }];
        let rt = runtime(model);
        let rendered = page_text(&rt);
        assert!(!rendered.contains("Permission needed"));
        assert!(rendered.contains("Applying setup changes"));
        assert!(rt.find("setup-allow").is_none());
    }

    #[test]
    fn a_failed_window_list_is_shown_instead_of_an_empty_restart_list() {
        use gram_core::setup::StepState;

        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: false,
            focus_index: 0,
            attention: true,
            practice: String::new(),
            restarts: Vec::new(),
            restarts_error: Some("Cannot list open apps: hyprctl failed: down".into()),
            steps: vec![step(
                "restarts",
                "Restarts",
                StepState::NeedsFix {
                    guidance: "Cannot list open apps: hyprctl failed: down".into(),
                },
            )],
        };
        let rt = runtime(model);
        assert!(rt.find("restarts-none").is_none());
        let error = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("restarts-error"))
            .and_then(|element| element.text)
            .unwrap();
        assert_eq!(error, "Cannot list open apps: hyprctl failed: down");
    }

    #[test]
    fn try_again_reseeds_the_practice_field() {
        use gram_core::PRACTICE_TEXT;
        use gram_core::setup::StepState;

        let mut model = model(None);
        model.page = Page::Help;
        model.practice.text = "Keep the dog running today.".into();
        model.info.setup = SetupView {
            guided: false,
            focus_index: 0,
            attention: false,
            practice: PRACTICE_TEXT.into(),
            restarts: Vec::new(),
            restarts_error: None,
            steps: vec![step("try-it", "Try it", StepState::Ready { warning: None })],
        };
        let mut rt = runtime(model);
        click(&mut rt, "practice-again");
        assert_eq!(rt.state.practice.text, PRACTICE_TEXT);
    }

    #[test]
    fn a_user_file_change_is_shown_and_needs_a_yes() {
        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup_changes = vec![ShownChange {
            path: Some("/home/u/.config/hypr/hyprland.lua".into()),
            preview: "require(\"hypr.gram\") -- # gram".into(),
            needs_yes: true,
            seq: 4,
        }];
        let saved = Arc::new(Mutex::new(Vec::new()));
        let sink = saved.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));
        let mut rt = runtime(model);
        let preview = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("change-0-preview"))
            .and_then(|element| element.text)
            .unwrap();
        assert!(preview.contains("# gram"));
        click(&mut rt, "setup-allow");
        assert_eq!(saved.lock().unwrap().as_slice(), &[SetupAction::Allow(4)]);
    }

    fn desktop_offer(index: usize) -> gram_core::DesktopSetupApp {
        let id = format!("app-{index:02}.desktop");
        gram_core::DesktopSetupApp {
            id: id.clone(),
            name: format!("App {index:02}"),
            repair: false,
            changes: vec![gram_core::DesktopSetupChange {
                path: format!("~/.local/share/applications/{id}"),
                preview: format!(
                    "Exec=env ACCESSIBILITY_ENABLED=1 app-{index:02} --force-renderer-accessibility %U"
                ),
            }],
        }
    }

    fn all_setup_steps() -> Vec<gram_core::StepReport> {
        use gram_core::setup::StepState;
        vec![
            step("welcome", "Welcome", StepState::Ready { warning: None }),
            step(
                "accessibility",
                "Accessibility",
                StepState::NeedsFix {
                    guidance: "Enable accessibility".into(),
                },
            ),
            step(
                "input-method",
                "Input method",
                StepState::NeedsFix {
                    guidance: "Install input helper".into(),
                },
            ),
            step(
                "keys",
                "Keys",
                StepState::NeedsFix {
                    guidance: "Add shortcuts".into(),
                },
            ),
            step("restarts", "Restarts", StepState::Ready { warning: None }),
            step("try-it", "Try it", StepState::Ready { warning: None }),
        ]
    }

    fn find_a11y_node<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if node.get("key").and_then(|value| value.as_str()) == Some(key) {
            return Some(node);
        }
        node.get("children")?
            .as_array()?
            .iter()
            .find_map(|child| find_a11y_node(child, key))
    }

    #[test]
    fn first_run_welcome_stays_visible_above_a_long_app_offer_list() {
        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: true,
            focus_index: 0,
            attention: true,
            practice: gram_core::PRACTICE_TEXT.into(),
            restarts: Vec::new(),
            restarts_error: None,
            steps: all_setup_steps(),
        };
        model.info.desktop_setup = (1..=12).map(desktop_offer).collect();

        let mut rt = Runtime::new(model, view, MIN_SIZE, Env::new(true, 1.0));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        let setup = rect(&rt, "help");
        for key in [
            "setup-step-counter",
            "step-welcome",
            "step-title-welcome",
            "continue-welcome",
        ] {
            let box_rect = rect(&rt, key);
            assert!(
                box_rect[1] >= setup[1] && box_rect[1] + box_rect[3] <= setup[1] + setup[3] + 0.5,
                "{key} ({box_rect:?}) must fit inside the Setup viewport ({setup:?}) without scrolling"
            );
        }
        let welcome = rect(&rt, "step-welcome");
        let offers = rect(&rt, "desktop-text-access");
        assert!(
            welcome[1] + welcome[3] <= offers[1] + 0.5,
            "Welcome ({welcome:?}) must sit above Text access for apps ({offers:?})"
        );
        let a11y = rt.accessibility_json();
        assert_eq!(
            find_a11y_node(&a11y, "step-title-welcome")
                .and_then(|node| node.get("name"))
                .and_then(|name| name.as_str()),
            Some("Welcome"),
            "Welcome title node must be in the accessibility tree"
        );
        assert_eq!(
            find_a11y_node(&a11y, "continue-welcome")
                .and_then(|node| node.get("name"))
                .and_then(|name| name.as_str()),
            Some("Continue"),
            "Continue button node must be in the accessibility tree"
        );

        assert!(
            rt.find("desktop-app-01.desktop-allow").is_none(),
            "app offers start collapsed during guided setup"
        );
        click(&mut rt, "desktop-text-access-toggle");
        assert!(
            rt.find("desktop-app-01.desktop-allow").is_some(),
            "clicking Show expands the app offers"
        );
        let welcome_after = rect(&rt, "step-welcome");
        let offers_after = rect(&rt, "desktop-text-access");
        assert!(
            welcome_after[1] < offers_after[1],
            "Welcome stays above expanded app offers"
        );

        let (x, y) = (setup[0] + setup[2] / 2.0, setup[1] + setup[3] / 2.0);
        let last_allow = wheel_to(&mut rt, "help", "desktop-app-12.desktop-allow");
        assert!(
            last_allow[1] >= setup[1] && last_allow[1] + last_allow[3] <= setup[1] + setup[3] + 0.5,
            "expanded app offers are reachable by scrolling ({last_allow:?} in {setup:?})"
        );

        for _ in 0..120 {
            rt.wheel(x, y, 120.0);
            rt.frame(1.0 / 60.0);
        }
        click(&mut rt, "desktop-text-access-toggle");
        assert!(
            rt.find("desktop-app-01.desktop-allow").is_none(),
            "clicking Hide collapses the app offers again"
        );
    }

    #[test]
    fn completed_setup_keeps_app_offers_expanded_and_scrollable() {
        let mut model = model(None);
        model.page = Page::Help;
        model.info.setup = SetupView {
            guided: false,
            focus_index: 0,
            attention: false,
            practice: gram_core::PRACTICE_TEXT.into(),
            restarts: Vec::new(),
            restarts_error: None,
            steps: all_setup_steps(),
        };
        model.info.desktop_setup = (1..=12).map(desktop_offer).collect();

        let mut rt = Runtime::new(model, view, MIN_SIZE, Env::new(true, 1.0));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }

        assert!(
            rt.find("desktop-app-01.desktop-allow").is_some(),
            "post-setup view shows app offers directly"
        );
        let setup = rect(&rt, "help");
        let try_again = wheel_to(&mut rt, "help", "practice-again");
        assert!(
            try_again[1] >= setup[1] && try_again[1] + try_again[3] <= setup[1] + setup[3] + 0.5,
            "Practice box stays reachable by scrolling past a long offer list ({try_again:?} in {setup:?})"
        );
    }

    /// Wheel down over `viewport` until `key` shows in it, as a user would; returns its rect.
    fn wheel_to(rt: &mut Runtime<Model>, viewport: &str, key: &str) -> [f32; 4] {
        let view = rect(rt, viewport);
        let (x, y) = (view[0] + view[2] / 2.0, view[1] + view[3] / 2.0);
        for _ in 0..300 {
            let target = rect(rt, key);
            if target[1] >= view[1] && target[1] + target[3] <= view[1] + view[3] + 0.5 {
                return target;
            }
            rt.wheel(x, y, -40.0);
            rt.frame(1.0 / 60.0);
        }
        panic!("{key} never scrolled into {viewport}");
    }

    pub(super) fn page_text(rt: &Runtime<Model>) -> String {
        rt.elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn the_models_page_stores_a_key_outside_the_settings_and_names_the_keyring() {
        let mut info = model(None);
        info.info.rewrite.key_line = gram_core::KEYRING_STORED.into();
        info.info.rewrite.key_note = gram_core::NO_PASSWORD_NOTE.into();
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");
        click(&mut rt, "provider-openai");
        type_into(&mut rt, "api-key-field", "sk-typed-key");
        click(&mut rt, "save-key");

        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[
                SettingsChange::RewriteProvider(RewriteChoice::OpenAi),
                SettingsChange::StoreApiKey(RewriteChoice::OpenAi, "sk-typed-key".into()),
            ]
        );
        assert!(rt.state.key_input.text.is_empty(), "the field is cleared");
        assert!(rt.state.info.rewrite.key_present);
        let text = page_text(&rt);
        assert!(text.contains("stored in your system keyring"));
        assert!(text.contains("This keyring has no password."));
        assert!(!text.to_lowercase().contains("encrypted"));
        assert!(!text.contains("sk-typed-key"));
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn the_api_key_field_hides_the_key_on_screen_and_in_the_accessibility_tree() {
        let mut rt = runtime(model(None));
        click(&mut rt, "nav-models");
        click(&mut rt, "provider-openai");
        type_into(&mut rt, "api-key-field", "sk-typed-key");

        assert_eq!(rt.state.key_input.text, "sk-typed-key");
        assert!(
            !page_text(&rt).contains("sk-typed-key"),
            "the key is not drawn"
        );
        let tree = rt.accessibility_json().to_string();
        assert!(
            !tree.contains("sk-typed-key"),
            "the key is not in the accessibility tree"
        );
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn opencode_says_its_default_model_is_optional() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::OpenCode;
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");

        let text = page_text(&rt);
        assert!(
            text.contains("OpenCode's default model"),
            "the empty model field names OpenCode's default: {text}"
        );
        assert!(
            text.contains("Optional. Leave this empty to use OpenCode's default model."),
            "the hint says the model is optional: {text}"
        );
        assert!(rt.find("model-input").is_some());

        type_into(&mut rt, "model-input-field", "opencode-go/deepseek-v4-pro");
        rt.update(|model, _| model.save_model_name());
        let text = page_text(&rt);
        assert!(text.contains("opencode-go/deepseek-v4-pro"));
        assert!(!text.contains("No model name yet"));
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn choosing_another_provider_clears_a_key_typed_for_the_previous_one() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-models");
        click(&mut rt, "provider-openai");
        type_into(&mut rt, "api-key-field", "sk-typed-key");
        click(&mut rt, "provider-anthropic");

        assert!(
            rt.state.key_input.text.is_empty(),
            "a key typed for one provider is not kept for the next"
        );
        assert!(!saved.lock().unwrap().iter().any(|change| matches!(
            change,
            SettingsChange::StoreApiKey(_, key) if key == "sk-typed-key"
        )));
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn a_failed_key_save_keeps_the_key_in_the_field() {
        let mut model = model(None);
        model.info.rewrite.provider = RewriteChoice::OpenAi;
        model.on_change = Some(Arc::new(|_| Err("The key could not be stored.".into())));
        let mut rt = runtime(model);
        click(&mut rt, "nav-models");
        type_into(&mut rt, "api-key-field", "sk-typed-key");
        click(&mut rt, "save-key");

        assert_eq!(rt.state.key_input.text, "sk-typed-key");
        assert!(rt.find("config-error").is_none());
        assert!(rt.find("rewrite-error").is_some());
        assert!(!rt.state.info.rewrite.key_present);
    }

    #[test]
    fn models_shows_local_model_action_errors_and_clears_them_on_retry() {
        let mut info = model(None);
        let view = &mut info.info.rewrite;
        view.provider = RewriteChoice::Local;
        view.ready_models = vec![LocalModelTier::Balanced];
        view.model_bytes = 1_320_000_000;
        view.offer = Some(gram_core::DownloadOffer {
            name: view.local_model.model_name().into(),
            bytes: 532_517_120,
        });
        info.on_change = Some(Arc::new(|change| match change {
            SettingsChange::DownloadLocalModel(_) => Err("The selected model changed.".into()),
            SettingsChange::DeleteLocalModel => Err("Could not delete the models.".into()),
            _ => panic!("unexpected change: {change:?}"),
        }));
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");
        for (button, message) in [
            ("download-model", "The selected model changed."),
            ("delete-model", "Could not delete the models."),
        ] {
            click(&mut rt, button);
            assert!(rt.find("config-error").is_none());
            assert!(rt.find("rewrite-error").is_some());
            assert!(page_text(&rt).contains(message));
            assert!(page_text(&rt).contains("533 MB to download"));
            assert!(rt.find("model-disk").is_some());
        }

        rt.update(|model, _| model.on_change = Some(Arc::new(|_| Ok(SettingsSave::Applied))));
        click(&mut rt, "delete-model");
        assert!(rt.find("rewrite-error").is_none());
        assert!(rt.find("model-disk").is_none());
        assert!(!page_text(&rt).contains("533 MB to download"));
    }

    #[test]
    fn delete_local_model_and_install_update_errors_use_page_error_not_config_error() {
        let mut model = model(None);
        model.info.rewrite.provider = RewriteChoice::Local;
        model.info.rewrite.model_installed = true;
        model.info.available_update = Some(AvailableUpdate {
            version: "0.2.0".into(),
            sha256_hex: "ab".repeat(32),
        });
        model.on_change = Some(Arc::new(|change| match change {
            SettingsChange::DeleteLocalModel => Err("Could not delete the model.".into()),
            SettingsChange::InstallUpdate(_) => Err("Update failed.".into()),
            _ => Ok(SettingsSave::Applied),
        }));
        let mut rt = runtime(model);

        click(&mut rt, "nav-help");
        click(&mut rt, "install-update");
        assert!(rt.find("config-error").is_none());
        assert!(rt.find("update-error").is_some());

        click(&mut rt, "nav-models");
        click(&mut rt, "delete-model");
        assert!(rt.find("config-error").is_none());
        assert!(rt.find("rewrite-error").is_some());
        assert!(rt.state.info.rewrite.model_installed);
    }

    #[test]
    fn debug_of_a_stored_key_redacts_it() {
        let change = SettingsChange::StoreApiKey(RewriteChoice::OpenAi, "sk-typed-key".into());
        let text = format!("{change:?}");
        assert!(!text.contains("sk-typed-key"));
        assert!(text.contains("<redacted>"));
        assert_eq!(
            change,
            SettingsChange::StoreApiKey(RewriteChoice::OpenAi, "sk-typed-key".into())
        );
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn an_environment_key_is_read_only_on_the_models_page() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Anthropic;
        info.info.rewrite.key_read_only = true;
        let rt = runtime(info);
        let mut rt = rt;
        click(&mut rt, "nav-models");
        assert!(rt.find("api-key-locked").is_some());
        assert!(rt.find("api-key-field").is_none());
        let text = page_text(&rt);
        assert!(text.contains("GRAM_ANTHROPIC_API_KEY"));
        assert!(!text.to_lowercase().contains("encrypted"));
    }

    #[test]
    fn deleting_the_local_model_clears_its_status() {
        let mut info = model(None);
        info.info.rewrite.model_installed = true;
        info.info.rewrite.model_bytes = 532_517_120;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");
        let before = page_text(&rt);
        assert!(before.contains("Ready"));
        assert!(before.contains("MB"));
        click(&mut rt, "delete-model");
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[SettingsChange::DeleteLocalModel]
        );
        assert!(!rt.state.info.rewrite.model_installed);
        assert_eq!(rt.state.info.rewrite.model_bytes, 0);
        assert!(page_text(&rt).contains("Not downloaded"));
    }

    #[test]
    fn idle_unload_writes_only_the_minutes() {
        let (info, saved) = recording(model(None));
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");
        assert!(rt.find("idle-current").is_some());
        type_into(&mut rt, "idle-input-field", "2");
        rt.update(|model, _| model.save_idle());
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[SettingsChange::IdleMinutes(2)]
        );
        assert_eq!(rt.state.info.rewrite.idle_minutes, 2);
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn a_missing_keyring_asks_consent_before_storing_the_key_in_the_file() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::OpenAi;
        info.info.rewrite.keyring_available = false;
        info.info.rewrite.key_line = gram_core::FILE_WARNING.into();
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        click(&mut rt, "nav-models");
        type_into(&mut rt, "api-key-field", "sk-typed-key");
        click(&mut rt, "save-key");

        assert!(
            saved.lock().unwrap().is_empty(),
            "first click asks consent instead of writing plaintext"
        );
        assert!(rt.find("file-key-consent").is_some());

        click(&mut rt, "save-key");
        click(&mut rt, "api-key-field");
        rt.key(rune::KeyEvent {
            key: rune::Key::Enter,
            mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(saved.lock().unwrap().is_empty());
        assert!(rt.find("file-key-consent").is_some());

        click(&mut rt, "confirm-file-key");
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[SettingsChange::StoreApiKeyInFile(
                RewriteChoice::OpenAi,
                "sk-typed-key".into()
            )]
        );
        assert!(rt.find("file-key-consent").is_none());
        assert!(rt.state.key_input.text.is_empty());
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn correction_engine_picker_updates_setting_and_status_description() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Anthropic;
        info.info.rewrite.model_installed = false;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);

        click(&mut rt, "nav-general");
        assert!(rt.find("correction-engine-fast").is_none());
        assert!(page_text(&rt).contains("Local AI"));
        assert!(page_text(&rt).contains("Bring your own AI"));

        click(&mut rt, "correction-engine-local_llm");
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::LocalLlm
        );
        let text = page_text(&rt);
        assert!(text.contains("Choose Download model in Settings → Models."));
        assert!(rt.find("download-model").is_none());
        click(&mut rt, "nav-models");
        assert!(rt.find("idle-current").is_some());

        click(&mut rt, "download-model");
        assert!(rt.find("download-progress-bar").is_some());
        assert!(rt.find("cancel-download").is_some());

        rt.update(|model, _| {
            model.info.rewrite.download = LocalDownloadState::Downloading {
                done: 266_500_000,
                total: 533_000_000,
            };
        });
        rt.frame(1.0 / 60.0);
        assert!(page_text(&rt).contains("50%"));

        click(&mut rt, "cancel-download");
        assert!(rt.find("download-model").is_some());

        rt.update(|model, _| {
            model.info.rewrite.model_installed = true;
            model.info.rewrite.download = LocalDownloadState::Idle;
        });
        rt.frame(1.0 / 60.0);
        click(&mut rt, "nav-general");
        assert!(page_text(&rt).contains("Qwen3.5-0.8B runs on this computer"));
        assert!(rt.find("correction-engine-note").is_none());

        click(&mut rt, "correction-engine-provider");
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::Provider
        );
        let text = page_text(&rt);
        assert!(text.contains("Uses Anthropic from Settings → Models. gram checks its answer and applies only small corrections."));
        assert!(text.contains("Corrections send text to Anthropic"));

        assert!(rt.find("correction-engine-note").is_some());

        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[
                SettingsChange::CorrectionEngine(CorrectionEngine::LocalLlm),
                SettingsChange::DownloadLocalModel(LocalModelTier::Fast),
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::CorrectionEngine(CorrectionEngine::Provider),
            ]
        );
    }

    #[cfg(not(feature = "local-only"))]
    #[test]
    fn a_remote_provider_is_named_next_to_its_choice_and_on_writing() {
        const CORRECTIONS: &str = "Corrections send text to OpenAI. With Quiet hints, gram also sends it each time you pause.";
        const REWRITE: &str = "Rewrite sends the text you rewrite to OpenAI.";
        let shown = |rt: &mut Runtime<Model>, section: &str| {
            click(rt, &format!("nav-{section}"));
            let text = page_text(rt);
            (text.contains(CORRECTIONS), text.contains(REWRITE))
        };
        for (engine, provider, corrections, rewrite) in [
            (
                CorrectionEngine::LocalLlm,
                RewriteChoice::Local,
                false,
                false,
            ),
            (
                CorrectionEngine::LocalLlm,
                RewriteChoice::OpenAi,
                false,
                true,
            ),
            (
                CorrectionEngine::Provider,
                RewriteChoice::Local,
                false,
                false,
            ),
            (
                CorrectionEngine::Provider,
                RewriteChoice::OpenAi,
                true,
                true,
            ),
        ] {
            let mut info = model(None);
            info.info.config.correction_engine = engine;
            info.info.rewrite.provider = provider;
            let mut rt = runtime(info);
            let case = format!("{engine:?} {provider:?}");

            assert_eq!(shown(&mut rt, "writing"), (corrections, rewrite), "{case}");
            assert_eq!(shown(&mut rt, "general"), (corrections, false), "{case}");
            assert_eq!(rt.find("correction-engine-note").is_some(), corrections);
            assert_eq!(shown(&mut rt, "models"), (corrections, rewrite), "{case}");
            assert_eq!(rt.find("provider-remote-note").is_some(), rewrite);
            if corrections {
                rt.update(|model, _| model.info.config.instant_spelling_only_fix = true);
                click(&mut rt, "nav-writing");
                assert!(page_text(&rt).contains("Review sends text to OpenAI. With Quiet hints"));
            }
        }
    }

    #[test]
    fn models_page_can_download_show_progress_and_cancel_local_model() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Local;
        info.info.rewrite.model_installed = false;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);

        click(&mut rt, "nav-models");
        assert!(page_text(&rt).contains("Not downloaded"));
        assert!(rt.find("download-model").is_some());

        click(&mut rt, "download-model");
        assert!(rt.find("model-download-progress").is_some());
        assert!(rt.find("cancel-download").is_some());

        rt.update(|model, _| {
            model.info.rewrite.download = LocalDownloadState::Downloading {
                done: 213_200_000,
                total: 533_000_000,
            };
        });
        rt.frame(1.0 / 60.0);
        assert!(page_text(&rt).contains("40%"));

        click(&mut rt, "cancel-download");
        assert!(rt.find("download-model").is_some());

        rt.update(|model, _| {
            model.info.rewrite.download =
                LocalDownloadState::Failed("Model download failed its SHA-256 check.".into());
        });
        rt.frame(1.0 / 60.0);
        assert!(page_text(&rt).contains("Download failed"));
        assert!(rt.find("model-download-error").is_some());
        assert!(rt.find("download-model").is_some());

        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[
                SettingsChange::DownloadLocalModel(LocalModelTier::Fast),
                SettingsChange::CancelLocalModelDownload,
            ]
        );
    }

    fn fake_practice_fixer() -> OnPractice {
        Arc::new(super::offline_practice_edits)
    }

    fn mac_setup() -> Model {
        let mut state = model(None);
        state.page = Page::Help;
        state.guided_accessibility_setup = true;
        state.info.setup.steps = vec![step(
            "mac-try-it",
            "Try a Fix",
            gram_core::setup::StepState::Ready { warning: None },
        )];
        state.info.keys[0].label = Some("Ctrl+Shift+F8".into());
        state.info.rewrite.offer = Some(gram_core::DownloadOffer {
            name: "Sample model".into(),
            bytes: 549_485_567,
        });
        state.on_practice = Some(fake_practice_fixer());
        state
    }

    fn offer_fix(rt: &mut Runtime<Model>) -> crate::PracticeFixAnswer {
        let request = queue_practice_fix().unwrap();
        rt.update(|model, tx| assert!(poll(model, 0.0, tx)));
        rt.frame(0.0);
        request.answered()
    }

    #[test]
    fn mac_setup_delayed_native_fix_cannot_follow_focus_to_another_app() {
        let _lock = settings_lock();
        // Carbon queues the activation on Rune's host, separately from the Settings poll.
        // Drive that FIFO by hand so the focus events land before delivery.
        let (post, host) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let (send, received) = std::sync::mpsc::channel();
        let fire = Arc::new(guard_native_fix(
            move |trigger| {
                let request = (trigger == Trigger::Fix).then(queue_practice_fix).flatten();
                send.send((trigger, request)).unwrap();
            },
            {
                let post = post.clone();
                move |update| post.send(update).unwrap()
            },
        ));
        let press = |trigger| {
            let fire = fire.clone();
            post.send(Box::new(move || fire(trigger))).unwrap();
        };
        let drain = || {
            for update in host.try_iter() {
                update();
            }
        };
        let state = mac_setup();
        publish(state.info.clone());
        let mut rt = shortcut_runtime(state);
        rt.update(|_, tx| tx.focus_when_shown("practice-field", true));
        rt.frame(0.0);
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        drain();
        press(Trigger::Fix);
        rt.update(|model, tx| model.window_focus(false, tx));
        drain();
        assert!(
            received.try_recv().is_err(),
            "a delayed Practice press reached the desktop"
        );

        press(Trigger::Fix);
        drain();
        let desktop = received.try_recv().unwrap().1.unwrap();
        rt.update(|model, tx| assert!(poll(model, 0.0, tx)));
        assert_eq!(desktop.answered(), crate::PracticeFixAnswer::Forward);

        rt.update(|model, tx| model.window_focus(true, tx));
        press(Trigger::Fix);
        rt.update(|model, tx| model.window_focus(false, tx));
        press(Trigger::Review);
        rt.update(|model, tx| model.window_focus(true, tx));
        press(Trigger::Fix);
        drain();
        assert_eq!(received.try_recv().unwrap().0, Trigger::Review);
        let fresh = received.try_recv().unwrap().1.unwrap();
        rt.update(|model, tx| assert!(poll(model, 0.0, tx)));
        assert_eq!(
            fresh.answered(),
            crate::PracticeFixAnswer::Taken(true, "2 fixed".into())
        );
        assert!(received.try_recv().is_err());

        press(Trigger::Fix);
        settings_visibility(false);
        press(Trigger::Fix);
        drain();
        // Only the fresh press after closing bypasses the Settings queue.
        assert!(received.try_recv().unwrap().1.is_none());
        assert!(received.try_recv().is_err());
        SHARED.lock().unwrap().on_fix_target_change = None;
        publish(SettingsInfo::default());
    }

    #[test]
    fn mac_setup_drops_a_queued_fix_when_focus_moves_or_settings_closes() {
        let _lock = settings_lock();
        let state = mac_setup();
        publish(state.info.clone());
        let mut rt = shortcut_runtime(state);
        rt.update(|_, tx| tx.focus_when_shown("practice-field", true));
        rt.frame(0.0);
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        let pending = queue_practice_fix().unwrap();
        rt.update(|model, tx| model.window_focus(false, tx));
        rt.update(|model, tx| {
            poll(model, 0.0, tx);
        });
        assert_eq!(pending.answered(), crate::PracticeFixAnswer::Drop);

        // A fresh shortcut in TextEdit still reaches the desktop.
        assert_eq!(offer_fix(&mut rt), crate::PracticeFixAnswer::Forward);
        rt.update(|model, tx| model.window_focus(true, tx));
        let pending = queue_practice_fix().unwrap();
        rt.update(|_, tx| tx.focus("practice-fix", true));
        rt.frame(0.0);
        rt.update(|model, tx| {
            poll(model, 0.0, tx);
        });
        assert_eq!(pending.answered(), crate::PracticeFixAnswer::Drop);

        rt.update(|_, tx| tx.focus("practice-field", true));
        rt.frame(0.0);
        // A missing poll times out at the caller. A late poll must not edit either field.
        let timed_out = queue_practice_fix().unwrap();
        assert_eq!(timed_out.answered(), crate::PracticeFixAnswer::Drop);
        rt.update(|model, tx| {
            poll(model, 0.0, tx);
        });
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);

        let pending = queue_practice_fix().unwrap();
        settings_visibility(false);
        assert!(queue_practice_fix().is_none());
        settings_visibility(true);
        rt.update(|model, tx| {
            poll(model, 0.0, tx);
        });
        assert_eq!(pending.answered(), crate::PracticeFixAnswer::Drop);
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);
        settings_visibility(false);
        publish(SettingsInfo::default());
    }

    #[test]
    fn mac_setup_help_fixes_the_edited_sample_and_undo_restores_it() {
        let _lock = settings_lock();
        let state = mac_setup();
        publish(state.info.clone());
        let mut rt = shortcut_runtime(state);
        assert!(rt.find("practice-field").is_some());
        assert!(rt.find("step-badge-mac-try-it").is_none());
        assert!(rt.find("practice-undo").is_none());
        assert!(page_text(&rt).contains("Ready to check this text"));
        assert!(page_text(&rt).contains("Ctrl+Shift+F8"));
        assert!(page_text(&rt).contains("TextEdit"));
        assert_eq!(offer_fix(&mut rt), crate::PracticeFixAnswer::Forward);
        rt.update(|_, tx| tx.focus_when_shown("practice-field", true));
        rt.frame(0.0);
        tap(&mut rt, Key::End);
        rt.ime(Ime::Commit(" teh".into()));
        rt.frame(0.0);
        rt.update(|model, tx| model.window_focus(false, tx));
        assert_eq!(offer_fix(&mut rt), crate::PracticeFixAnswer::Forward);
        rt.update(|model, tx| model.window_focus(true, tx));
        assert_eq!(
            offer_fix(&mut rt),
            crate::PracticeFixAnswer::Taken(true, "3 fixed".into())
        );
        assert_eq!(rt.state.practice.text, "Keep the dog running today. the");
        assert!(page_text(&rt).contains("3 fixed"));
        ctrl_z(&mut rt);
        assert_eq!(rt.state.practice.text, "Keep teh dog runing today. teh");
        assert!(page_text(&rt).contains("Original restored."));
        click(&mut rt, "practice-retry");
        click(&mut rt, "practice-fix");
        rt.ime(Ime::Commit("!".into()));
        rt.frame(0.0);
        assert!(!page_text(&rt).contains("2 fixed"));
        ctrl_z(&mut rt);
        assert_eq!(rt.state.practice.text, "Keep the dog running today.!");
        assert!(page_text(&rt).contains("Undo skipped. Text changed."));
        settings_visibility(false);
        publish(SettingsInfo::default());
    }

    #[test]
    fn linux_try_it_forwards_fix_to_the_guarded_desktop_path() {
        let _lock = settings_lock();
        let mut state = model(None);
        state.page = Page::Help;
        state.guided_accessibility_setup = false;
        state.info.setup.steps = vec![step(
            "try-it",
            "Try it",
            gram_core::setup::StepState::Ready { warning: None },
        )];
        state.on_practice = Some(fake_practice_fixer());
        publish(state.info.clone());
        let mut rt = shortcut_runtime(state);
        rt.update(|_, tx| tx.focus_when_shown(gram_core::SETUP_SHORTCUT_PRACTICE_FIELD, true));
        rt.frame(0.0);
        assert!(rt.state.practice.focused);
        assert_eq!(offer_fix(&mut rt), crate::PracticeFixAnswer::Forward);
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);
        settings_visibility(false);
        publish(SettingsInfo::default());
    }

    #[test]
    fn mac_setup_shortcut_stays_in_first_run_practice() {
        let _lock = settings_lock();
        let mut state = mac_setup();
        publish(state.info.clone());
        state.onboarding = OnboardingFlow::new(true, false);
        let mut rt = shortcut_runtime(state);
        click(&mut rt, "onboarding-continue");
        click(&mut rt, "onboarding-skip");
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(page_text(&rt).contains("Ctrl+Shift+F8"));
        let pending = queue_practice_fix().unwrap();
        rt.update(|model, tx| model.window_focus(false, tx));
        rt.update(|model, tx| model.window_focus(true, tx));
        assert_eq!(pending.answered(), crate::PracticeFixAnswer::Drop);
        assert_eq!(
            offer_fix(&mut rt),
            crate::PracticeFixAnswer::Taken(true, "2 fixed".into())
        );
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_FIXED);
        click(&mut rt, "practice-undo");
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);
        click(&mut rt, "onboarding-continue");
        assert_eq!(offer_fix(&mut rt), crate::PracticeFixAnswer::Forward);
        settings_visibility(false);
        publish(SettingsInfo::default());
    }

    #[test]
    fn mac_setup_controls_work_without_a_registered_shortcut_or_permission() {
        use gram_core::setup::StepState;
        let mut state = mac_setup();
        state.info.keys[0].label = None;
        state.info.setup.steps[0].state = StepState::Manual {
            guidance: "Change the shortcut in General.".into(),
        };
        state.info.setup.steps.push(step(
            "mac-accessibility",
            "Accessibility",
            StepState::NeedsFix {
                guidance: "Allow access.".into(),
            },
        ));
        let mut rt = runtime(state);
        assert!(page_text(&rt).contains("shortcut is unavailable"));
        assert!(page_text(&rt).contains("Change the shortcut in General."));
        assert!(!page_text(&rt).contains("TextEdit"));
        click(&mut rt, "practice-fix");
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_FIXED);
        click(&mut rt, "practice-undo");
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);
        rt.update(|model, _| model.practice.replace_text(gram_core::PRACTICE_FIXED));
        rt.frame(0.0);
        tap(&mut rt, Key::Enter);
        assert!(page_text(&rt).contains("Nothing to fix"));
        assert!(rt.find("practice-undo").is_none());
    }

    #[test]
    fn mac_setup_finishes_with_the_shortcut_and_assistance_without_a_second_offer() {
        for finish in ["onboarding-skip", "onboarding-continue"] {
            let (mut state, saved) = recording(mac_setup());
            state.info.config.hotkeys.set(
                Trigger::Fix,
                gram_core::Chord::parse("Ctrl+Shift+F8").unwrap(),
            );
            state.onboarding.show_assistance();
            let mut rt = Runtime::new(
                state,
                view_for_platform::<true>,
                MIN_SIZE,
                Env::new(true, 1.0),
            );
            rt.set_system_increased_contrast(true);
            rt.frame(0.0);
            assert!(element_rect(&rt, "onboarding-heading")[1] >= 36.0);
            click(&mut rt, "onboarding-continue");
            let text = page_text(&rt);
            assert!(text.contains("Ctrl+Shift+F8"));
            assert!(text.contains("Assistance: Only when asked"));
            assert!(!text.contains("Local AI (optional)"));
            assert!(rt.find("setup-rewrite").is_none());
            assert!(rt.find("setup-download").is_none());
            for key in [
                "onboarding-heading",
                "onboarding-back",
                "onboarding-fix-key",
                "onboarding-skip",
                "onboarding-continue",
            ] {
                let [x, y, w, h] = element_rect(&rt, key);
                assert!(
                    x >= 0.0 && y >= 36.0 && x + w <= MIN_SIZE.0 && y + h <= MIN_SIZE.1,
                    "{key}"
                );
            }
            click(&mut rt, finish);
            for key in ["practice-field", "practice-fix", "setup-download"] {
                let [x, _, w, _] = wheel_to(&mut rt, "help", key);
                assert!(x >= 0.0 && x + w <= MIN_SIZE.0, "{key}");
            }
            assert!(saved.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn mac_help_shows_download_progress_cancellation_and_retry() {
        let (state, saved) = recording(mac_setup());
        let mut rt = runtime(state);
        assert!(page_text(&rt).contains("Sample model (about 550 MB)"));
        click(&mut rt, "setup-download");
        assert!(rt.find("setup-download").is_none());
        rt.update(|model, _| {
            model.info.rewrite.download = LocalDownloadState::Downloading {
                done: 50,
                total: 100,
            }
        });
        rt.frame(0.0);
        assert!(page_text(&rt).contains("50%"));
        click(&mut rt, "setup-cancel-download");
        rt.update(|model, _| {
            model.info.rewrite.offer.as_mut().unwrap().bytes = 16_968_447;
            model.info.rewrite.download =
                LocalDownloadState::Failed("Check your connection.".into());
        });
        rt.frame(0.0);
        assert!(page_text(&rt).contains("Check your connection."));
        assert!(page_text(&rt).contains("about 17 MB"));
        click(&mut rt, "setup-download");
        rt.update(|model, _| model.info.rewrite.model_installed = true);
        rt.frame(0.0);
        assert!(page_text(&rt).contains("Installed. Local AI runs on this computer."));
        assert!(rt.find("setup-download").is_none());
        assert!(rt.find("setup-cancel-download").is_none());
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            [
                SettingsChange::DownloadLocalModel(LocalModelTier::Fast),
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::DownloadLocalModel(LocalModelTier::Fast),
            ]
        );
    }

    #[test]
    fn mac_setup_does_not_replace_a_provider_or_offer_unavailable_files() {
        let mut state = mac_setup();
        state.info.rewrite.provider = RewriteChoice::OpenAi;
        let mut rt = runtime(state);
        assert!(rt.find("setup-rewrite").is_none());
        rt.update(|model, _| {
            model.info.rewrite.provider = RewriteChoice::Local;
            model.info.rewrite.offer = None;
        });
        rt.frame(0.0);
        assert!(rt.find("setup-download").is_none());
    }

    fn ctrl_z(rt: &mut Runtime<Model>) {
        rt.key(KeyEvent {
            key: Key::Command('z'),
            mods: Mods {
                ctrl: !cfg!(target_os = "macos"),
                cmd: cfg!(target_os = "macos"),
                ..Mods::default()
            },
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn element_rect(rt: &Runtime<Model>, key: &str) -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key}"))
            .rect
    }

    fn first_run_info_with_steps() -> SettingsInfo {
        use gram_core::setup::StepState;
        let mut info = SettingsInfo::default();
        info.setup.guided = true;
        info.setup.focus_index = 0;
        info.setup.steps = vec![
            step("welcome", "Welcome", StepState::Ready { warning: None }),
            step(
                "accessibility",
                "Accessibility",
                StepState::NeedsFix {
                    guidance: "Needs permission.".into(),
                },
            ),
        ];
        info
    }

    #[test]
    fn onboarding_model_selection_is_keyboard_accessible_and_download_is_explicit() {
        let mut state = model(None);
        state.page = Page::Help;
        state.onboarding = OnboardingFlow::new(true, false);
        state.info.rewrite.ready_models = vec![LocalModelTier::Accurate];
        let (state, saved) = recording(state);
        let mut rt = runtime(state);
        click(&mut rt, "onboarding-continue");
        let text = page_text(&rt);
        for label in [
            "Choose your model",
            "2 of 6",
            "Fast · Qwen3.5-0.8B · ~533 MB",
            "Balanced · Qwen3.5-2B · ~1.28 GB",
            "Accurate · Qwen3.5-4B · ~2.74 GB · Ready",
        ] {
            assert!(text.contains(label), "{label}");
        }
        assert_eq!(
            text.contains("use your own AI"),
            !cfg!(feature = "local-only")
        );
        assert_eq!(focused(&rt).key.as_deref(), Some("local-model-fast"));
        tap(&mut rt, Key::Down);
        assert_eq!(focused(&rt).key.as_deref(), Some("local-model-balanced"));
        tap(&mut rt, Key::Enter);
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[SettingsChange::LocalModel(LocalModelTier::Balanced)]
        );
        tap(&mut rt, Key::Tab);
        assert_eq!(focused(&rt).key.as_deref(), Some("download-model"));
        tap(&mut rt, Key::Enter);
        rt.update(|model, _| {
            model.info.rewrite.download = LocalDownloadState::Downloading {
                done: 15,
                total: 60,
            }
        });
        rt.frame(0.0);
        assert!(page_text(&rt).contains("25%"));
        click(&mut rt, "cancel-download");
        assert!(rt.find("download-model").is_some());
        click(&mut rt, "download-model");
        rt.update(|model, _| {
            model.info.rewrite.download =
                LocalDownloadState::Failed("Check your connection.".into())
        });
        rt.frame(0.0);
        assert!(page_text(&rt).contains("Retry download"));
        click(&mut rt, "download-model");
        click(&mut rt, "cancel-download");
        click(&mut rt, "local-model-accurate");
        assert!(rt.find("download-model").is_none());
        assert!(rt.find("delete-model").is_none());
        click(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[
                SettingsChange::LocalModel(LocalModelTier::Balanced),
                SettingsChange::DownloadLocalModel(LocalModelTier::Balanced),
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::DownloadLocalModel(LocalModelTier::Balanced),
                SettingsChange::DownloadLocalModel(LocalModelTier::Balanced),
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::LocalModel(LocalModelTier::Accurate),
            ]
        );
    }

    #[test]
    fn welcome_stats_fit_above_the_footer() {
        use gram_core::telemetry::{DESCRIPTION, RECOMMENDATION, TITLE};

        fn assert_inside(inner: [f32; 4], outer: [f32; 4]) {
            let [x, y, w, h] = inner;
            let [left, top, width, height] = outer;
            assert!(
                w > 0.0
                    && h > 0.0
                    && x >= left
                    && y >= top
                    && x + w <= left + width
                    && y + h <= top + height,
                "{inner:?} must fit inside {outer:?}"
            );
        }

        let explanation = format!("{RECOMMENDATION}. {DESCRIPTION}");
        for render in [view_for_platform::<false>, view_for_platform::<true>] {
            for size in [MIN_SIZE, SIZE] {
                for scale in [1.0, 1.25] {
                    let mut state = model(None);
                    state.page = Page::Help;
                    state.onboarding.run_again(); // Include Back as well as Skip and Continue.
                    let mut rt = Runtime::new(state, render, size, Env::new(false, scale));
                    rt.frame(0.0);

                    let card = rect(&rt, "onboarding-sheet");
                    let row = rect(&rt, "welcome-stats");
                    let switch = rect(&rt, "welcome-stats-switch");
                    assert_inside(card, [0.0, 0.0, size.0, size.1]);
                    assert_inside(row, card);
                    assert_inside(switch, row);

                    let elements = rt.elements();
                    let text_rect = |label: &str| {
                        elements
                            .iter()
                            .find(|e| e.text.as_deref() == Some(label))
                            .unwrap()
                            .rect
                    };
                    let description = text_rect(&explanation);
                    assert!(
                        description[2] > card[2] / 2.0,
                        "narrow explanation: {description:?}"
                    );
                    for text in [text_rect(TITLE), description] {
                        assert_inside(text, row);
                        assert!(
                            text[0] + text[2] < switch[0],
                            "{text:?} overlaps {switch:?}"
                        );
                    }
                    for key in ["onboarding-back", "onboarding-skip", "onboarding-continue"] {
                        let button = rect(&rt, key);
                        assert_inside(button, card);
                        assert!(row[1] + row[3] < button[1], "{row:?} overlaps {key}");
                    }
                }
            }
        }
    }

    #[test]
    fn welcome_stats_save_each_choice_immediately() {
        let (mut state, saved) = recording(model(None));
        state.page = Page::Help;
        state.onboarding = OnboardingFlow::new(true, false);
        let mut rt = runtime(state);
        assert!(!rt.state.info.config.telemetry.enabled);
        assert!(saved.lock().unwrap().is_empty());
        let mut expected = Vec::new();
        for enabled in [true, false] {
            click(&mut rt, "welcome-stats-switch");
            expected.push(SettingsChange::Telemetry(enabled));
            assert_eq!(rt.state.info.config.telemetry.enabled, enabled);
            assert_eq!(*saved.lock().unwrap(), expected);
        }
    }

    #[test]
    fn first_run_welcome_and_practice_fix_undo_and_keep_text_and_focus_across_back() {
        let _lock = settings_lock();
        publish(first_run_info_with_steps());
        set_on_practice(fake_practice_fixer());
        request_first_run();

        let mut rt = Runtime::new(Model::new(true), view, SIZE, Env::new(true, 1.0));
        rt.poll = Some(poll);
        rt.frame(0.0);
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        assert!(rt.find("sidebar").is_none());
        assert!(rt.find("divider").is_none());
        assert!(rt.find("nav-general").is_none());
        assert!(rt.find("nav-help").is_none());
        let welcome_sheet = element_rect(&rt, "onboarding-sheet");
        let welcome_cx = welcome_sheet[0] + welcome_sheet[2] / 2.0;
        let welcome_cy = welcome_sheet[1] + welcome_sheet[3] / 2.0;
        assert!(
            (welcome_cx - SIZE.0 / 2.0).abs() < 1.0,
            "Welcome sheet not horizontally centered: {welcome_sheet:?}"
        );
        assert!(
            welcome_sheet[1] > 80.0 && welcome_cy < SIZE.1 / 2.0,
            "Welcome sheet should sit slightly above vertical middle: {welcome_sheet:?}"
        );
        assert_eq!(rt.state.page, Page::Help);
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Welcome);
        assert!(rt.find("welcome-orb").is_some());
        assert!(rt.find("welcome-stats-switch").is_some());
        assert!(!rt.state.info.config.telemetry.enabled);
        assert!(rt.find("onboarding-back").is_none());
        assert_eq!(
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("onboarding-heading"))
                .and_then(|e| e.text)
                .as_deref(),
            Some("Welcome to gram")
        );

        let skip_welcome = element_rect(&rt, "onboarding-skip");
        let continue_welcome = element_rect(&rt, "onboarding-continue");
        click(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Model);

        click(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(rt.find("sidebar").is_none());

        let skip_practice = element_rect(&rt, "onboarding-skip");
        let continue_practice = element_rect(&rt, "onboarding-continue");
        assert!((skip_welcome[0] - skip_practice[0]).abs() < 1.0);
        assert!((continue_welcome[0] - continue_practice[0]).abs() < 1.0);

        // User edits the seeded sentence; fix runs via Enter and preserves focus + text.
        rt.key(KeyEvent {
            key: Key::End,
            mods: Mods::default(),
        });
        rt.ime(Ime::Commit(" right now".into()));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.practice.text,
            "Keep teh dog runing today. right now"
        );

        tap(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.practice.text,
            "Keep the dog running today. right now"
        );
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(rt.find("practice-popup").is_some());
        assert!(rt.find("practice-undo").is_some());
        assert!(page_text(&rt).contains("2 fixed"));

        // Pressing Enter again before editing keeps the Fixed pop-up and Undo intact.
        tap(&mut rt, Key::Enter);
        assert!(rt.find("practice-undo").is_some());
        assert!(page_text(&rt).contains("2 fixed"));

        // Navigating Back to Model and forward again keeps the user's text, phase, and focus.
        click(&mut rt, "onboarding-back");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Model);
        click(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
        assert_eq!(
            rt.state.practice.text,
            "Keep the dog running today. right now"
        );
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(rt.find("practice-undo").is_some());

        // Ctrl+Z / Cmd+Z undoes via TextUndo and keeps focus + typed suffix.
        ctrl_z(&mut rt);
        assert_eq!(
            rt.state.practice.text,
            "Keep teh dog runing today. right now"
        );
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(page_text(&rt).contains("Original restored."));

        // If the user edits text after a fix, a subsequent Fix runs on the updated text instead of
        // skipping, while Undo refuses cleanly without overwriting a manual edit.
        tap(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.practice.text,
            "Keep the dog running today. right now"
        );
        rt.ime(Ime::Commit(" teh".into()));
        rt.frame(1.0 / 60.0);
        tap(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.practice.text,
            "Keep the dog running today. right now the"
        );
        assert!(rt.find("practice-undo").is_some());
        assert!(page_text(&rt).contains("1 fixed"));
        // Repeat Fix with unchanged text still preserves Undo.
        tap(&mut rt, Key::Enter);
        assert!(rt.find("practice-undo").is_some());
        assert!(page_text(&rt).contains("1 fixed"));

        rt.ime(Ime::Commit("!".into()));
        rt.frame(1.0 / 60.0);
        click(&mut rt, "practice-undo");
        assert_eq!(
            rt.state.practice.text,
            "Keep the dog running today. right now the!"
        );
        assert!(page_text(&rt).contains("Undo skipped. Text changed."));

        click(&mut rt, "practice-retry");
        assert_eq!(rt.state.practice.text, gram_core::PRACTICE_TEXT);
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        publish(SettingsInfo::default());
    }

    #[test]
    fn onboarding_keyboard_only_skip_and_back_work_everywhere() {
        let _lock = settings_lock();
        let actions = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        set_on_setup(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
        }));
        let mut info = first_run_info_with_steps();
        info.setup.guided = !cfg!(target_os = "macos");
        publish(info);
        set_on_practice(fake_practice_fixer());
        request_first_run();

        let mut rt = Runtime::new(Model::new(true), view, SIZE, Env::new(true, 1.0));
        rt.poll = Some(poll);
        rt.frame(0.0);
        // Focus starts on Continue, and Tab only visits visible intro controls (no hidden sidebar).
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        let mut seen = Vec::new();
        for _ in 0..6 {
            tap(&mut rt, Key::Tab);
            let k = focused(&rt).key.expect("focused element");
            assert!(
                !k.starts_with("nav-"),
                "hidden sidebar tab {k:?} reached via Tab"
            );
            seen.push(k);
        }
        assert!(seen.iter().any(|k| k == "welcome-stats-switch"));
        assert!(seen.iter().any(|k| k == "onboarding-skip"));
        assert!(seen.iter().any(|k| k == "onboarding-continue"));
        if focused(&rt).key.as_deref() != Some("onboarding-continue") {
            tap(&mut rt, Key::Tab);
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        tap(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Model);
        assert!(!rt.state.info.config.telemetry.enabled);
        for _ in 0..5 {
            tap(&mut rt, Key::Tab);
            if focused(&rt).key.as_deref() == Some("onboarding-skip") {
                break;
            }
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-skip"));
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        assert!(rt.find("sidebar").is_none());

        // Edit via keyboard, fix with Enter, undo with Ctrl+Z, advance via keyboard Continue to SetupGuide.
        rt.ime(Ime::Commit("!".into()));
        rt.frame(1.0 / 60.0);
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.practice.text, "Keep the dog running today.!");
        ctrl_z(&mut rt);
        assert_eq!(rt.state.practice.text, "Keep teh dog runing today.!");

        for _ in 0..10 {
            tap(&mut rt, Key::Tab);
            if focused(&rt).key.as_deref() == Some("onboarding-continue") {
                break;
            }
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        tap(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Setup);
        if !cfg!(target_os = "macos") {
            assert!(rt.find("sidebar").is_some());
            assert!(rt.find("nav-help").is_some());
            assert!(rt.find("setup").is_some());
            assert!(rt.find("setup-back").is_some());

            // Enter on SetupGuide Continue sends SetupAction::Advance, and advancing to step 1 then pressing
            // Back stays in SetupGuide (with sidebar) and sends SetupAction::Back rather than jumping to Practice.
            actions.lock().unwrap().clear();
            for _ in 0..25 {
                tap(&mut rt, Key::Tab);
                if focused(&rt).key.as_deref() == Some("continue-welcome") {
                    break;
                }
            }
            assert_eq!(focused(&rt).key.as_deref(), Some("continue-welcome"));
            tap(&mut rt, Key::Enter);
            assert_eq!(actions.lock().unwrap().as_slice(), &[SetupAction::Advance]);

            let mut step_two = first_run_info_with_steps();
            step_two.setup.focus_index = 1;
            publish(step_two);
            rt.update(|m, tx| {
                poll(m, 0.0, tx);
            });
            rt.frame(0.0);
            actions.lock().unwrap().clear();
            click(&mut rt, "setup-back");
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Setup);
            assert!(rt.find("sidebar").is_some());
            assert_eq!(actions.lock().unwrap().as_slice(), &[SetupAction::Back]);
            publish(first_run_info_with_steps());
            rt.update(|m, tx| {
                poll(m, 0.0, tx);
            });
            rt.frame(0.0);

            // Back from SetupGuide step 0 returns to Practice with typed text and focus intact, hiding sidebar again.
            for _ in 0..20 {
                tap(&mut rt, Key::Tab);
                if focused(&rt).key.as_deref() == Some("setup-back") {
                    break;
                }
            }
            assert_eq!(focused(&rt).key.as_deref(), Some("setup-back"));
            tap(&mut rt, Key::Text(" ".into()));
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
            assert!(rt.find("sidebar").is_none());
            assert_eq!(rt.state.practice.text, "Keep teh dog runing today.!");
            assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        } else {
            assert!(rt.find("sidebar").is_none());
            assert!(rt.find("onboarding-back").is_some());
            assert!(!actions.lock().unwrap().contains(&SetupAction::RunAgain));
            click(&mut rt, "onboarding-back");
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);
            assert_eq!(rt.state.practice.text, "Keep teh dog runing today.!");
            assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        }

        // Back to Welcome (restores focus on Continue), then Skip restores sidebar + lands in SetupGuide.
        for _ in 0..10 {
            tap(&mut rt, Key::Tab);
            if focused(&rt).key.as_deref() == Some("onboarding-back") {
                break;
            }
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-back"));
        tap(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Model);
        for _ in 0..5 {
            tap(&mut rt, Key::Tab);
            if focused(&rt).key.as_deref() == Some("onboarding-back") {
                break;
            }
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-back"));
        tap(&mut rt, Key::Enter);
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Welcome);
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        assert!(rt.find("sidebar").is_none());

        actions.lock().unwrap().clear();
        for _ in 0..10 {
            tap(&mut rt, Key::Tab);
            if focused(&rt).key.as_deref() == Some("onboarding-skip") {
                break;
            }
        }
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-skip"));
        tap(&mut rt, Key::Text(" ".into()));
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Setup);
        assert!(rt.find("sidebar").is_some());
        assert!(rt.find("nav-help").is_some());
        assert!(rt.find("setup").is_some());
        if cfg!(target_os = "macos") {
            assert!(!actions.lock().unwrap().contains(&SetupAction::RunAgain));
        } else {
            assert!(actions.lock().unwrap().contains(&SetupAction::RunAgain));
        }
        publish(SettingsInfo::default());
    }

    #[test]
    fn macos_onboarding_reuses_live_accessibility_and_requires_explicit_consent() {
        use gram_core::setup::StepState;

        let _lock = settings_lock();
        let actions = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        set_on_setup(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
        }));
        let permission = |state| step("mac-accessibility", "Accessibility", state);
        let missing = || {
            permission(StepState::NeedsFix {
                guidance: mac_guidance::access_off(),
            })
        };
        let mut info = SettingsInfo::default();
        info.setup.steps = vec![missing()];
        publish(info.clone());
        let mut model = Model::new(false);
        model.guided_accessibility_setup = true;
        model.on_practice = Some(fake_practice_fixer());
        let mut rt = runtime(model);
        let show = |rt: &mut Runtime<Model>, info: &SettingsInfo| {
            publish(info.clone());
            rt.update(|model, tx| {
                poll(model, 0.0, tx);
            });
            rt.frame(0.0);
        };

        click(&mut rt, "nav-help");
        click(&mut rt, "run-setup-again");
        click(&mut rt, "onboarding-continue");
        click(&mut rt, "onboarding-skip");
        rt.ime(Ime::Commit("!".into()));
        rt.frame(0.0);
        tap(&mut rt, Key::Enter);
        let typed = rt.state.practice.text.clone();
        info.setup.steps.clear();
        show(&mut rt, &info);
        click(&mut rt, "onboarding-continue");
        assert!(page_text(&rt).contains("Checking Accessibility"));
        assert!(rt.find("sidebar").is_none());
        assert!(rt.find("fix-mac-accessibility").is_none());

        info.setup.steps = vec![missing()];
        show(&mut rt, &info);
        ctrl_z(&mut rt);
        click(&mut rt, "onboarding-back");
        assert_eq!(rt.state.practice.text, typed);
        assert!(rt.find("practice-undo").is_some());
        assert_eq!(focused(&rt).key.as_deref(), Some("practice-field"));
        click(&mut rt, "onboarding-continue");
        assert!(page_text(&rt).contains("Access off"));
        assert!(page_text(&rt).contains(&mac_guidance::access_off()));
        assert!(page_text(&rt).contains("gram never reads password fields."));
        assert!(actions.lock().unwrap().is_empty());

        rt.update(|_, tx| tx.focus("fix-mac-accessibility", false));
        rt.frame(0.0);
        tap(&mut rt, Key::Enter);
        assert_eq!(
            *actions.lock().unwrap(),
            [SetupAction::Fix("mac-accessibility".into())]
        );

        info.setup.steps = vec![permission(StepState::NeedsFix {
            guidance: mac_guidance::open_failed(),
        })];
        show(&mut rt, &info);
        assert!(page_text(&rt).contains(&mac_guidance::open_failed()));
        click(&mut rt, "fix-mac-accessibility");
        assert_eq!(actions.lock().unwrap().len(), 2);

        rt.update(|_, tx| tx.focus("fix-mac-accessibility", true));
        rt.frame(0.0);
        info.setup.steps = vec![permission(StepState::Ready { warning: None })];
        show(&mut rt, &info);
        assert!(page_text(&rt).contains("Accessibility is on."));
        assert!(page_text(&rt).contains("in the apps you allow"));
        assert!(!page_text(&rt).contains("Override System Protections"));
        assert!(rt.find("fix-mac-accessibility").is_none());
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        click(&mut rt, "onboarding-continue");
        assert!(rt.find("onboarding-asked").is_some());
        click(&mut rt, "onboarding-back");
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        assert!(page_text(&rt).contains("Accessibility is on."));
        click(&mut rt, "onboarding-continue");
        click(&mut rt, "onboarding-continue");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Shortcut);
        click(&mut rt, "onboarding-continue");
        assert!(rt.find("sidebar").is_some());
        assert!(rt.find("setup").is_some());

        info.setup.steps = vec![missing()];
        show(&mut rt, &info);
        for steps_before_skip in [0, 2, 3, 4, 5] {
            click(&mut rt, "run-setup-again");
            assert!(page_text(&rt).contains("Welcome to gram"));
            for _ in 0..steps_before_skip {
                click(&mut rt, "onboarding-continue");
            }
            click(&mut rt, "onboarding-skip");
            assert!(rt.find("sidebar").is_some());
            assert!(rt.find("fix-mac-accessibility").is_some());
        }
        click(&mut rt, "run-setup-again");
        click(&mut rt, "onboarding-back");
        assert!(rt.find("setup").is_some());
        assert_eq!(focused(&rt).key.as_deref(), Some("nav-help"));
        assert_eq!(actions.lock().unwrap().len(), 2);
        publish(SettingsInfo::default());
    }

    #[test]
    fn assistance_keyboard_preview_saves_only_on_continue_and_survives_back() {
        for macos in [false, true] {
            let writes = Arc::new(Mutex::new(Vec::new()));
            let actions = Arc::new(Mutex::new(Vec::new()));
            let mut model = model(None);
            model.page = Page::Help;
            model.guided_accessibility_setup = macos;
            model.onboarding = OnboardingFlow::new(true, false);
            for _ in 0..3 {
                model.onboarding.advance(0);
            }
            if !macos {
                model.info.setup = first_run_info_with_steps().setup;
                model.info.setup.focus_index = 1;
            }
            model.on_change = Some({
                let writes = Arc::clone(&writes);
                Arc::new(move |change| {
                    let mut writes = writes.lock().unwrap();
                    writes.push(change);
                    if writes.len() == 1 {
                        Err("Could not save settings.".into())
                    } else {
                        Ok(SettingsSave::Applied)
                    }
                })
            });
            model.on_setup = Some({
                let actions = Arc::clone(&actions);
                Arc::new(move |action| actions.lock().unwrap().push(action))
            });
            let mut rt = runtime(model);
            let setup_continue = if macos {
                "onboarding-continue"
            } else {
                "continue-accessibility"
            };
            click(&mut rt, setup_continue);
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-asked"));
            assert!(rt.find("assistance-waiting").is_some());
            assert!(rt.find("assistance-hint").is_none());
            assert!(page_text(&rt).contains(gram_core::PRACTICE_TEXT));
            tap(&mut rt, Key::Down);
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-quiet"));
            assert!(rt.find("assistance-hint").is_some());
            assert!(rt.find("assistance-waiting").is_none());
            assert!(rt.find("sidebar").is_none());
            assert!(!rt.state.info.config.always_on);
            assert!(writes.lock().unwrap().is_empty());
            assert!(actions.lock().unwrap().is_empty());

            tap(&mut rt, Key::Tab);
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-back"));
            tap(&mut rt, Key::Enter);
            assert_eq!(focused(&rt).key.as_deref(), Some(setup_continue));
            tap(&mut rt, Key::Enter);
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-quiet"));
            assert!(rt.find("assistance-hint").is_some());
            for key in ["onboarding-back", "onboarding-skip", "onboarding-continue"] {
                tap(&mut rt, Key::Tab);
                assert_eq!(focused(&rt).key.as_deref(), Some(key));
            }
            tap(&mut rt, Key::Enter);
            assert!(page_text(&rt).contains("Could not save settings."));
            assert!(rt.find("assistance-hint").is_some());
            assert!(!rt.state.info.config.always_on);
            assert!(actions.lock().unwrap().is_empty());

            tap(&mut rt, Key::Enter);
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Shortcut);
            assert!(rt.find("sidebar").is_none());
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
            assert!(page_text(&rt).contains("6 of 6"));
            assert!(page_text(&rt).contains("Assistance: Quiet hints"));
            assert!(rt.state.info.config.always_on);
            assert!(actions.lock().unwrap().is_empty());

            for key in ["onboarding-back", "onboarding-skip", "onboarding-continue"] {
                tap(&mut rt, Key::Tab);
                assert_eq!(focused(&rt).key.as_deref(), Some(key));
            }
            tap(&mut rt, Key::Tab);
            tap(&mut rt, Key::Enter);
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-quiet"));
            assert!(rt.find("assistance-hint").is_some());
            click(&mut rt, "onboarding-asked");
            click(&mut rt, "onboarding-continue");
            assert!(page_text(&rt).contains("Assistance: Only when asked"));
            tap(&mut rt, Key::Enter);
            assert!(rt.find("sidebar").is_some());
            assert_eq!(focused(&rt).key.as_deref(), Some("nav-help"));
            assert_eq!(
                writes.lock().unwrap().as_slice(),
                [
                    SettingsChange::AlwaysOn(true),
                    SettingsChange::AlwaysOn(true),
                    SettingsChange::AlwaysOn(false),
                ]
            );
            assert_eq!(
                actions.lock().unwrap().as_slice(),
                if macos {
                    &[][..]
                } else {
                    &[SetupAction::Advance][..]
                }
            );
        }
    }

    #[test]
    fn onboarding_shortcut_uses_current_config_and_binding_status() {
        // The policies carry the Linux and macOS defaults into the same Rune view.
        for policy in [POLICY, crate::MAC_POLICY] {
            let mut model = model(None);
            model.page = Page::Help;
            model.info.hotkey_policy = Some(policy);
            model.info.keys[0].label = Some(policy.default_chords[0].into());
            model.onboarding.show_assistance();
            model.onboarding.advance(0);
            let mut rt = runtime(model);
            let default = crate::platform::format_chord(policy.defaults().get(Trigger::Fix));
            assert!(page_text(&rt).contains(&default));
            assert!(page_text(&rt).contains("Active on your system."));

            let custom = gram_core::Chord::parse("Ctrl+Shift+F8").unwrap();
            assert!(policy.check(&custom).is_ok());
            rt.update(|model, _| {
                model.info.config.hotkeys.set(Trigger::Fix, custom);
            });
            rt.frame(0.0);
            assert!(page_text(&rt).contains("Ctrl+Shift+F8"));
            assert!(page_text(&rt).contains(&format!("Your system still has {default} bound.")));

            rt.update(|model, _| model.info.keys[0].label = None);
            rt.frame(0.0);
            assert!(page_text(&rt).contains("Not set up on your system."));
            rt.update(|model, _| model.info.keys[0].unreadable = true);
            rt.frame(0.0);
            assert!(page_text(&rt).contains("Cannot check: your system did not answer."));
            rt.update(|model, _| model.info.hotkey_policy = None);
            rt.frame(0.0);
            assert!(page_text(&rt).contains("Shortcut settings are unavailable."));
            assert!(!page_text(&rt).contains("Ctrl+Shift+F8"));
        }
    }

    #[test]
    fn reopen_before_setup_refresh_keeps_continue_on_try_it() {
        use gram_core::setup::StepState;

        let _lock = settings_lock();
        let actions = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        set_on_setup(Arc::new(move |action| {
            recorded.lock().unwrap().push(action);
        }));
        // The first setup refresh has not published yet. `guided` is still false
        // only because the page is empty, not because setup finished.
        publish(SettingsInfo::default());
        let mut model = Model::new(false);
        model.page = Page::Help;
        model.guided_accessibility_setup = false;

        let mut arrived = SettingsInfo::default();
        arrived.setup.guided = true;
        arrived.setup.steps = vec![step("try-it", "Try it", StepState::Ready { warning: None })];
        // The refresh lands after the window has already read the first snapshot.
        publish(arrived);

        let mut rt = Runtime::new(model, view, SIZE, Env::new(true, 1.0));
        rt.poll = Some(poll);
        rt.frame(0.0);

        let next = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("continue-try-it"))
            .expect("Try it has no next action");
        assert_eq!(
            next.label.as_deref(),
            Some("Continue"),
            "an unfinished guide still offers Continue after the setup state arrives"
        );
        click(&mut rt, "continue-try-it");
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-asked"));
        assert!(
            actions.lock().unwrap().is_empty(),
            "Continue opens the assistance choice instead of finishing the guide"
        );
        publish(SettingsInfo::default());
    }

    #[test]
    fn completed_linux_setup_without_intro_shows_status_after_refresh() {
        let _lock = settings_lock();
        let mut completed = first_run_info_with_steps();
        completed.setup.guided = false;
        for open_before_refresh in [false, true] {
            publish(if open_before_refresh {
                SettingsInfo::default()
            } else {
                completed.clone()
            });
            let mut model = Model::new(false);
            model.page = Page::Help;
            model.guided_accessibility_setup = false;
            publish(completed.clone());

            let mut rt = Runtime::new(model, view, SIZE, Env::new(true, 1.0));
            rt.poll = Some(poll);
            rt.frame(0.0);
            assert!(rt.find("step-accessibility").is_some());
            assert!(rt.find("continue-accessibility").is_none());
            assert!(rt.find("run-setup-again").is_some());
        }
        publish(SettingsInfo::default());
    }

    #[test]
    fn linux_resumes_assistance_on_the_last_step_after_reopening_settings() {
        let _lock = settings_lock();
        let actions = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&actions);
        set_on_setup(Arc::new(move |action| {
            recorded.lock().unwrap().push(action)
        }));
        let mut info = first_run_info_with_steps();
        info.setup.focus_index = 1;
        info.setup_changes.push(ShownChange {
            path: None,
            preview: "A setup change is still running.".into(),
            needs_yes: false,
            seq: 1,
        });
        publish(info.clone());
        let mut model = Model::new(false);
        model.page = Page::Help;
        model.guided_accessibility_setup = false;
        let mut rt = runtime(model);
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Setup);
        assert!(!rt.state.onboarding.can_go_back());

        click(&mut rt, "continue-accessibility");
        assert!(rt.find("step-accessibility").is_some());
        assert!(actions.lock().unwrap().is_empty());

        rt.update(|model, _| model.info.setup_changes.clear());
        rt.frame(0.0);
        click(&mut rt, "continue-accessibility");
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-asked"));
        assert!(actions.lock().unwrap().is_empty());
        tap(&mut rt, Key::Down);
        assert!(rt.find("assistance-hint").is_some());
        drop(rt);

        info.setup_changes.clear();
        publish(info);
        let mut model = Model::new(false);
        model.page = Page::Help;
        model.guided_accessibility_setup = false;
        let mut rt = runtime(model);
        click(&mut rt, "continue-accessibility");
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-asked"));
        assert!(rt.find("assistance-waiting").is_some());
        assert!(actions.lock().unwrap().is_empty());
        click(&mut rt, "onboarding-skip");
        assert!(!rt.state.setup_leads_to_assistance());
        assert_eq!(actions.lock().unwrap().as_slice(), [SetupAction::Advance]);
        publish(SettingsInfo::default());
    }

    #[test]
    fn assistance_uses_saved_choice_and_skip_or_close_discards_preview() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        for skip in [false, true] {
            let mut model = model(None);
            model.page = Page::Help;
            model.guided_accessibility_setup = true;
            model.info.config.always_on = true;
            model.info.config.correction_engine = CorrectionEngine::Provider;
            model.info.rewrite.provider = RewriteChoice::OpenAi;
            model.onboarding = OnboardingFlow::new(true, false);
            for _ in 0..3 {
                model.onboarding.advance(0);
            }
            model.on_change = Some({
                let writes = Arc::clone(&writes);
                Arc::new(move |change| {
                    writes.lock().unwrap().push(change);
                    Ok(SettingsSave::Applied)
                })
            });

            let mut rt = runtime(model);
            click(&mut rt, "onboarding-continue");
            assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-quiet"));
            assert!(rt.find("assistance-hint").is_some());
            assert_eq!(
                page_text(&rt).contains("Corrections send text to OpenAI."),
                !cfg!(feature = "local-only")
            );
            click(&mut rt, "onboarding-asked");
            assert!(rt.find("assistance-waiting").is_some());
            assert!(rt.state.info.config.always_on);
            if skip {
                click(&mut rt, "onboarding-skip");
                assert!(rt.find("sidebar").is_some());
                assert!(rt.state.info.config.always_on);
                assert_eq!(rt.state.assistance_draft, None);
            }
            drop(rt);
            assert!(writes.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn settings_headers_clear_the_macos_titlebar_and_keep_linux_spacing() {
        for (macos, brand_top, title_top, viewport_top) in
            [(false, 12.0, 32.0, 28.0), (true, 36.0, 40.0, 36.0)]
        {
            let render = if macos {
                view_for_platform::<true>
            } else {
                view_for_platform::<false>
            };
            let mut rt = Runtime::new(model(None), render, MIN_SIZE, Env::new(false, 1.0));
            rt.frame(0.0);
            assert_eq!(element_rect(&rt, "sidebar-brand")[1], brand_top);
            assert_eq!(element_rect(&rt, "page-title")[1], title_top);

            rt.update(|model, _| {
                model.page = Page::Help;
                model.onboarding.run_again();
            });
            rt.frame(0.0);
            assert!(rt.find("sidebar").is_none());
            assert_eq!(element_rect(&rt, "help")[1], viewport_top);
            for key in ["onboarding-heading", "onboarding-back"] {
                let [_, y, _, h] = element_rect(&rt, key);
                assert!(y >= 36.0 && y + h <= MIN_SIZE.1, "{key}: {y} + {h}");
            }
        }
    }

    #[test]
    fn macos_onboarding_accessibility_fits_the_minimum_window() {
        use gram_core::setup::StepState;

        for dark in [false, true] {
            for high_contrast in [false, true] {
                for state in [
                    StepState::NeedsFix {
                        guidance: mac_guidance::access_off(),
                    },
                    StepState::NeedsFix {
                        guidance: mac_guidance::open_failed(),
                    },
                    StepState::Ready { warning: None },
                ] {
                    let mut model = model(None);
                    model.page = Page::Help;
                    model.guided_accessibility_setup = true;
                    model.reduced_motion = true;
                    model.onboarding = OnboardingFlow::new(true, false);
                    for _ in 0..3 {
                        model.onboarding.advance(0);
                    }
                    let needs_access = matches!(state, StepState::NeedsFix { .. });
                    model.info.setup.steps =
                        vec![step("mac-accessibility", "Accessibility", state)];
                    let mut rt = Runtime::new(
                        model,
                        view_for_platform::<true>,
                        MIN_SIZE,
                        Env::new(dark, 1.0),
                    );
                    rt.set_system_increased_contrast(high_contrast);
                    rt.set_system_reduced_motion(true);
                    rt.frame(0.0);

                    for key in [
                        "onboarding-heading",
                        "step-mac-accessibility",
                        "step-line-mac-accessibility",
                        "onboarding-privacy",
                        "onboarding-back",
                        "onboarding-skip",
                        "onboarding-continue",
                    ]
                    .into_iter()
                    .chain(needs_access.then_some("fix-mac-accessibility"))
                    {
                        let [x, y, w, h] = element_rect(&rt, key);
                        assert!(
                            x >= 0.0 && y >= 36.0 && x + w <= MIN_SIZE.0 && y + h <= MIN_SIZE.1,
                            "{key} is outside the minimum window: {:?}",
                            [x, y, w, h]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn onboarding_reduced_motion_high_contrast_and_min_size() {
        check_onboarding_min_size::<false>();
        check_onboarding_min_size::<true>();
    }

    fn check_onboarding_min_size<const MACOS: bool>() {
        let _lock = settings_lock();
        publish(first_run_info_with_steps());
        set_on_practice(fake_practice_fixer());

        for (name, dark, high_contrast) in [
            ("light", false, false),
            ("dark", true, false),
            ("light high contrast", false, true),
            ("dark high contrast", true, true),
        ] {
            request_first_run();
            let mut model = Model::new(true);
            model.guided_accessibility_setup = MACOS;
            model.reduced_motion = true;
            let mut rt = Runtime::new(
                model,
                view_for_platform::<MACOS>,
                MIN_SIZE,
                Env::new(dark, 1.0),
            );
            rt.set_system_increased_contrast(high_contrast);
            rt.set_system_reduced_motion(true);
            rt.frame(0.0);

            // Check Welcome fits inside MIN_SIZE with instant (0-frame) reduced-motion render.
            for key in ["onboarding-sheet", "onboarding-continue", "onboarding-skip"] {
                let rect = element_rect(&rt, key);
                assert!(
                    rect[0] >= 0.0
                        && rect[1] >= 0.0
                        && rect[0] + rect[2] <= MIN_SIZE.0 + 0.5
                        && rect[1] + rect[3] <= MIN_SIZE.1 + 0.5,
                    "{name}: {key} exceeded MIN_SIZE: {rect:?}"
                );
            }

            // Transition through Model to Practice settles in a single frame under reduced motion.
            let (cx, cy) = rt.find("onboarding-continue").unwrap();
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(0.0);
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Model);
            for key in [
                "local-model-fast",
                "local-model-accurate",
                "download-model",
                "onboarding-continue",
            ] {
                let [x, y, w, h] = element_rect(&rt, key);
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= MIN_SIZE.0 && y + h <= MIN_SIZE.1,
                    "{key}: {x} {y} {w} {h}"
                );
            }
            click(&mut rt, "onboarding-continue");
            assert_eq!(rt.state.onboarding.step(), OnboardingStep::Practice);

            tap(&mut rt, Key::Enter);
            assert!(rt.find("practice-popup").is_some());
            for key in [
                "onboarding-sheet",
                "practice-field-row",
                "practice-popup",
                "practice-undo",
                "onboarding-back",
                "onboarding-skip",
                "onboarding-continue",
            ] {
                let rect = element_rect(&rt, key);
                assert!(
                    rect[0] >= 0.0
                        && rect[1] >= 0.0
                        && rect[0] + rect[2] <= MIN_SIZE.0 + 0.5
                        && rect[1] + rect[3] <= MIN_SIZE.1 + 0.5,
                    "{name}: {key} exceeded MIN_SIZE: {rect:?}"
                );
            }

            // Read the colors Rune actually uses, including the opaque matte finishes.
            for theme in SurfaceTheme::ALL {
                let surface = Palette::new(theme, dark, high_contrast).surface;
                rt.update(|model, tx| {
                    model.info.config.theme = theme;
                    tx.instant();
                });
                rt.frame(0.0);
                let elements = rt.elements();
                let keyed = |key| {
                    elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                };
                let popup = keyed("practice-popup");
                let undo = keyed("practice-undo");
                let mut labels = 0;
                for element in &elements {
                    let Some(ink) = element.text_color else {
                        continue;
                    };
                    if !element.path.starts_with(&popup.path) {
                        continue;
                    }
                    let mut layers = vec![surface, popup.fill];
                    if element.path.starts_with(&undo.path) {
                        layers.push(undo.fill);
                    }
                    let ratio = contrast(ink, &layers);
                    let minimum = if high_contrast { 7.0 } else { 4.5 };
                    assert!(
                        ratio >= minimum,
                        "{name} {theme:?}: {} contrast {ratio:.2} < {minimum}",
                        element.path
                    );
                    labels += 1;
                }
                // Status, Undo, and at least one before / arrow / after row.
                assert!(labels >= 5, "{name} {theme:?}: missing practice labels");
            }
        }
        publish(SettingsInfo::default());
    }

    #[test]
    fn returning_users_bypass_intro_and_help_can_reopen_it() {
        let _lock = settings_lock();
        let mut completed = first_run_info_with_steps();
        completed.setup.guided = false;
        completed.setup.attention = false;
        publish(completed);

        // Returning user never enters Welcome/Practice, even with `first_run` arg passed as false or `show_setup(true)`.
        let mut returning = Model::new(false);
        assert_eq!(returning.page, Page::General);
        assert_eq!(returning.onboarding.step(), OnboardingStep::Setup);

        let mut tx = Tx::default();
        show_setup(true);
        poll(&mut returning, 0.0, &mut tx);
        assert_eq!(returning.page, Page::Help);
        assert_eq!(returning.onboarding.step(), OnboardingStep::Setup);

        // Model::new(true) without pending_first_run (e.g. `gram setup` CLI) lands in Setup, not Welcome.
        let cli_setup = Model::new(true);
        assert_eq!(cli_setup.page, Page::Help);
        assert_eq!(cli_setup.onboarding.step(), OnboardingStep::Setup);

        // Help & Troubleshooting "Run setup" hides the sidebar, opens Welcome focused on Continue,
        // and Back restores both Help status and the sidebar.
        let mut rt = runtime(returning);
        click(&mut rt, "run-setup-again");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Welcome);
        assert!(rt.find("sidebar").is_none());
        assert!(rt.find("nav-general").is_none());
        assert_eq!(focused(&rt).key.as_deref(), Some("onboarding-continue"));
        assert!(rt.find("onboarding-back").is_some());
        click(&mut rt, "onboarding-back");
        assert_eq!(rt.state.onboarding.step(), OnboardingStep::Setup);
        assert!(rt.find("sidebar").is_some());
        assert!(rt.find("run-setup-again").is_some());
        publish(SettingsInfo::default());
    }
}
