//! The Settings window: a sidebar of pages beside a content panel, in the OpenCode look.
//!
//! The window is created when the user opens Settings and destroyed when they close it
//! (ADR 0001). It edits `config.toml`: a change is handed to the daemon, which writes the file;
//! the daemon's file watcher then applies it like any hand edit. General, Always-on, Privacy,
//! Dictionary, Setup, About and Rewrite work.

mod hotkeys;
mod pages;
mod rewrite;
mod setup;

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use gram_core::{
    Chord, Config, CorrectionEngine, HotkeyOverrides, HotkeyPolicy, Hotkeys, Pause, SetupView,
    Trigger,
};
use rune::{
    AppSpec, Color, Cx, El, ScrollSpec, TextEdit, TextStyle, Tx, col, color::srgb_decode, el, row,
    text,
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
/// dependency list, with Proofbird's notice, Rune's MIT notice and the Wikipedia credit.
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

impl LocalDownloadState {
    pub(crate) fn percent(&self) -> u64 {
        match *self {
            Self::Downloading { done, total } if total > 0 => (done * 100 / total).min(100),
            _ => 0,
        }
    }
}

/// What the Rewrite page shows. The key itself is never here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewriteView {
    pub provider: RewriteChoice,
    pub endpoint: String,
    pub model: String,
    pub idle_minutes: u64,
    pub key_read_only: bool,
    pub key_present: bool,
    pub keyring_available: bool,
    /// "stored in your system keyring", the file warning, or the environment-variable line.
    pub key_line: String,
    /// Set when the keyring has no password.
    pub key_note: String,
    pub model_installed: bool,
    pub model_bytes: u64,
    pub download: LocalDownloadState,
}

impl Default for RewriteView {
    fn default() -> Self {
        Self {
            provider: RewriteChoice::Local,
            endpoint: String::new(),
            model: String::new(),
            idle_minutes: 15,
            key_read_only: false,
            key_present: false,
            keyring_available: true,
            key_line: String::new(),
            key_note: String::new(),
            model_installed: false,
            model_bytes: 0,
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
        (self.config.correction_engine == CorrectionEngine::Provider
            && self.rewrite.provider != RewriteChoice::Local)
            .then(|| self.rewrite.provider.label())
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
/// Called with the info each time it changes, while it is locked. It must not block or publish.
pub type OnPublish = Arc<dyn Fn(&SettingsInfo) + Send + Sync>;

/// The value selected in one Settings control.
#[derive(Clone, PartialEq, Eq)]
pub enum SettingsChange {
    LaunchAtLogin(bool),
    Sounds(bool),
    UpdateCheck(bool),
    AlwaysOn(bool),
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
    /// Minutes before the local model unloads. Zero keeps it loaded.
    IdleMinutes(u64),
    /// A key the user typed for `provider`. The daemon stores it outside config.toml.
    /// Debug prints `<redacted>` in place of the key.
    StoreApiKey(RewriteChoice, String),
    /// Store an API key in the `0600` file fallback after the user explicitly confirmed
    /// saving without a system keyring. Debug prints `<redacted>` in place of the key.
    StoreApiKeyInFile(RewriteChoice, String),
    DownloadLocalModel,
    CancelLocalModelDownload,
    DeleteLocalModel,
    /// Install the verified update Settings showed. This is not written to config.toml.
    InstallUpdate(AvailableUpdate),
}

impl fmt::Debug for SettingsChange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LaunchAtLogin(on) => formatter.debug_tuple("LaunchAtLogin").field(on).finish(),
            Self::Sounds(on) => formatter.debug_tuple("Sounds").field(on).finish(),
            Self::UpdateCheck(on) => formatter.debug_tuple("UpdateCheck").field(on).finish(),
            Self::AlwaysOn(on) => formatter.debug_tuple("AlwaysOn").field(on).finish(),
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
            Self::IdleMinutes(minutes) => {
                formatter.debug_tuple("IdleMinutes").field(minutes).finish()
            }
            Self::StoreApiKey(provider, _key) => {
                write!(formatter, "StoreApiKey({provider:?}, <redacted>)")
            }
            Self::StoreApiKeyInFile(provider, _key) => {
                write!(formatter, "StoreApiKeyInFile({provider:?}, <redacted>)")
            }
            Self::DownloadLocalModel => formatter.write_str("DownloadLocalModel"),
            Self::CancelLocalModelDownload => formatter.write_str("CancelLocalModelDownload"),
            Self::DeleteLocalModel => formatter.write_str("DeleteLocalModel"),
            Self::InstallUpdate(update) => write!(formatter, "InstallUpdate({update:?})"),
        }
    }
}

/// Writes one change to `config.toml`. The error is shown in the window.
pub type OnChange = Arc<dyn Fn(SettingsChange) -> Result<(), String> + Send + Sync>;

/// Asks the daemon for the apps with an open window. It answers through [`SettingsInfo`].
pub type OnListApps = Arc<dyn Fn() + Send + Sync>;

pub(crate) const SIZE: (f32, f32) = (980.0, 760.0);
pub(crate) const MIN_SIZE: (f32, f32) = (860.0, 560.0);
const SIDEBAR_WIDTH: f32 = 220.0;
const REFRESH: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Shared {
    info: SettingsInfo,
    on_change: Option<OnChange>,
    on_list_apps: Option<OnListApps>,
    on_setup: Option<OnSetup>,
    on_publish: Option<OnPublish>,
    version: u64,
    show_setup: bool,
}

static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(Mutex::default);

/// Publish new info for an open or future Settings window.
pub(crate) fn publish(info: SettingsInfo) {
    let mut shared = SHARED.lock().unwrap();
    if shared.info != info {
        shared.info = info;
        shared.version += 1;
        if let Some(observe) = &shared.on_publish {
            observe(&shared.info);
        }
    }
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

/// Tell the daemon the Settings window opened or closed, so it checks only while the window is up.
pub(crate) fn settings_visibility(open: bool) {
    if let Some(send) = &SHARED.lock().unwrap().on_setup {
        send(SetupAction::Visible(open));
    }
}

pub(crate) fn show_setup() {
    SHARED.lock().unwrap().show_setup = true;
}

/// Settings opens on Setup when a check is failing, and on General otherwise.
pub(crate) fn opening_page(attention: bool) -> Page {
    if attention {
        Page::Setup
    } else {
        Page::General
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    General,
    AlwaysOn,
    Privacy,
    Rewrite,
    Dictionary,
    Setup,
    About,
}

impl Page {
    pub(crate) const ALL: [Page; 7] = [
        Page::General,
        Page::AlwaysOn,
        Page::Privacy,
        Page::Rewrite,
        Page::Dictionary,
        Page::Setup,
        Page::About,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::AlwaysOn => "Always-on",
            Page::Privacy => "Privacy",
            Page::Rewrite => "Rewrite",
            Page::Dictionary => "Dictionary",
            Page::Setup => "Setup",
            Page::About => "About",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Page::General => "Startup, sounds, updates and your gram keys.",
            Page::AlwaysOn => "Let gram check a field when you pause typing.",
            Page::Privacy => "Apps gram never reads, and what it never does.",
            Page::Rewrite => "Choose where rewrites come from.",
            Page::Dictionary => "Words gram treats as correct and never changes.",
            Page::Setup => "Check that gram can reach the text fields you use.",
            Page::About => "Version, licence and credits.",
        }
    }
}

pub(crate) struct Model {
    pub(crate) page: Page,
    pub(crate) info: SettingsInfo,
    on_change: Option<OnChange>,
    on_list_apps: Option<OnListApps>,
    on_setup: Option<OnSetup>,
    seen: u64,
    pub(crate) dictionary_input: TextEdit,
    pub(crate) app_input: TextEdit,
    pub(crate) practice: TextEdit,
    pub(crate) key_input: TextEdit,
    pub(crate) endpoint_input: TextEdit,
    pub(crate) model_input: TextEdit,
    pub(crate) idle_input: TextEdit,
    /// Why the last Dictionary, Blocklist or Rewrite entry was not accepted.
    pub(crate) list_error: Option<String>,
    /// The open-window list is showing on the Privacy page.
    pub(crate) picking: bool,
    /// Waiting for explicit user confirmation to save an API key in the plaintext file fallback.
    pub(crate) confirm_file_key: bool,
    /// Setup step IDs whose "Technical details" block is currently expanded.
    pub(crate) expanded_details: HashSet<String>,
    /// Setup step IDs where the user clicked Fix, so a failed or declined fix shows why.
    pub(crate) attempted_fix: HashSet<String>,
    /// The shortcut the General page is waiting for the user to press.
    pub(crate) recording: Option<Trigger>,
}

impl Model {
    pub(crate) fn new(first_run: bool) -> Self {
        let shared = SHARED.lock().unwrap();
        let practice_text = shared.info.setup.practice.clone();
        Self {
            page: opening_page(first_run || shared.info.setup.attention),
            info: shared.info.clone(),
            on_change: shared.on_change.clone(),
            on_list_apps: shared.on_list_apps.clone(),
            on_setup: shared.on_setup.clone(),
            seen: shared.version,
            dictionary_input: TextEdit::new(""),
            app_input: TextEdit::new(""),
            practice: TextEdit::new(&practice_text),
            key_input: TextEdit::new(""),
            endpoint_input: TextEdit::new(""),
            model_input: TextEdit::new(""),
            idle_input: TextEdit::new(""),
            list_error: None,
            picking: false,
            confirm_file_key: false,
            expanded_details: HashSet::new(),
            attempted_fix: HashSet::new(),
            recording: None,
        }
    }

    fn setup_action(&self, action: SetupAction) {
        if let Some(send) = &self.on_setup {
            send(action);
        }
    }

    /// Hand an edited config or side-effecting action to the daemon. Config edits update the
    /// shown snapshot at once; actions report their own errors on the active page instead of
    /// the config banner. Returns whether the handler accepted it.
    fn change(&mut self, change: SettingsChange) -> bool {
        let is_config_write = !matches!(
            change,
            SettingsChange::StoreApiKey(_, _)
                | SettingsChange::StoreApiKeyInFile(_, _)
                | SettingsChange::DownloadLocalModel
                | SettingsChange::CancelLocalModelDownload
                | SettingsChange::DeleteLocalModel
                | SettingsChange::InstallUpdate(_)
        );
        if let Some(write) = &self.on_change
            && let Err(error) = write(change.clone())
        {
            if is_config_write {
                self.info.config_error = Some(error);
            } else {
                self.list_error = Some(error);
            }
            return false;
        }
        let config = &mut self.info.config;
        match change {
            SettingsChange::LaunchAtLogin(on) => config.launch_at_login = on,
            SettingsChange::Sounds(on) => config.sounds = on,
            SettingsChange::UpdateCheck(on) => config.update_check = on,
            SettingsChange::AlwaysOn(on) => config.always_on = on,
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
            SettingsChange::IdleMinutes(minutes) => self.info.rewrite.idle_minutes = minutes,
            SettingsChange::StoreApiKey(_, _) | SettingsChange::StoreApiKeyInFile(_, _) => {
                self.info.rewrite.key_present = true;
            }
            SettingsChange::DownloadLocalModel => {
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
                self.info.rewrite.model_installed = false;
                self.info.rewrite.model_bytes = 0;
                self.info.rewrite.download = LocalDownloadState::Idle;
            }
            SettingsChange::InstallUpdate(_) => {}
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

    pub(crate) fn choose_provider(&mut self, provider: RewriteChoice) {
        self.list_error = None;
        self.confirm_file_key = false;
        // A key typed for the previous provider must not be saved under this one.
        Self::clear(&mut self.key_input);
        self.change(SettingsChange::RewriteProvider(provider));
    }

    pub(crate) fn save_endpoint(&mut self) {
        self.list_error = None;
        let endpoint = self.endpoint_input.text.clone();
        if self.change(SettingsChange::RewriteEndpoint(endpoint)) {
            Self::clear(&mut self.endpoint_input);
        }
    }

    pub(crate) fn save_model_name(&mut self) {
        self.list_error = None;
        let model = self.model_input.text.clone();
        if self.change(SettingsChange::RewriteModel(model)) {
            Self::clear(&mut self.model_input);
        }
    }

    pub(crate) fn save_api_key(&mut self) {
        self.save_api_key_with_consent(false);
    }

    pub(crate) fn confirm_api_key_file(&mut self) {
        if self.confirm_file_key {
            self.save_api_key_with_consent(true);
        }
    }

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
        self.change(SettingsChange::DownloadLocalModel);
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

fn poll(model: &mut Model, _: f64, tx: &mut Tx) -> bool {
    tx.wake_after(REFRESH);
    let mut shared = SHARED.lock().unwrap();
    let show_setup = std::mem::take(&mut shared.show_setup);
    if show_setup {
        model.page = Page::Setup;
    }
    if shared.version == model.seen {
        return show_setup;
    }
    model.seen = shared.version;
    model.info = shared.info.clone();
    true
}

/// Colours of the OpenCode settings look, dark or light.
#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) sidebar: Color,
    pub(crate) panel: Color,
    pub(crate) surface: Color,
    pub(crate) input_bg: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) faint: Color,
    pub(crate) border: Color,
    pub(crate) accent: Color,
    pub(crate) accent_hover: Color,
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
    pub(crate) fn new(dark: bool) -> Self {
        if dark {
            Self {
                sidebar: rgb(0x080808),
                panel: rgb(0x161616),
                surface: rgb(0x1E1E1E),
                input_bg: rgb(0x111111),
                text: rgb(0xFAFAFA),
                muted: rgb(0xAEAEAE),
                faint: rgb(0x808080),
                border: rgba(0xFFFFFF, 0.10),
                accent: rgb(0x3B5CF6),
                accent_hover: rgb(0x4C6CF8),
                accent_text: rgb(0xA2BCFF),
                selected: rgba(0xFFFFFF, 0.07),
                off: rgba(0xFFFFFF, 0.18),
                danger: rgb(0xF17471),
                success: rgb(0x34C759),
                success_bg: rgba(0x34C759, 0.14),
                warning: rgb(0xF5A623),
                warning_bg: rgba(0xF5A623, 0.14),
            }
        } else {
            Self {
                sidebar: rgb(0xFAFAFA),
                panel: rgb(0xFFFFFF),
                surface: rgb(0xF5F5F7),
                input_bg: rgb(0xFFFFFF),
                text: rgb(0x161616),
                muted: rgb(0x5C5C5C),
                faint: rgb(0x808080),
                border: rgba(0x000000, 0.10),
                accent: rgb(0x3B5CF6),
                accent_hover: rgb(0x2F4EE0),
                accent_text: rgb(0x3B5CF6),
                selected: rgba(0x000000, 0.06),
                off: rgba(0x000000, 0.20),
                danger: rgb(0xB82D35),
                success: rgb(0x1A7F37),
                success_bg: rgba(0x1A7F37, 0.10),
                warning: rgb(0x9A6700),
                warning_bg: rgba(0x9A6700, 0.12),
            }
        }
    }
}

const UI: TextStyle = TextStyle::new(13.0, 440.0);
const ITEM_TITLE: TextStyle = TextStyle::new(14.0, 500.0);
const DESCRIPTION: TextStyle = TextStyle::new(12.0, 440.0);
const DISPLAY: TextStyle = TextStyle::new(18.0, 600.0);

pub(crate) fn view(model: &Model, cx: &mut Cx<Model>) -> El {
    let palette = Palette::new(cx.system_dark());
    row()
        .key("settings")
        .role("window")
        .w_full()
        .h_full()
        .fill(palette.panel)
        .child(sidebar(model.page, model.info.setup.attention, palette))
        .child(
            el().key("divider")
                .w(1.0)
                .h_full()
                .fill(palette.border)
                .a11y_hidden(),
        )
        .child(content(model, palette))
}

fn sidebar(current: Page, attention: bool, p: Palette) -> El {
    col()
        .key("sidebar")
        .role("navigation")
        .label("Settings pages")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(p.sidebar)
        .padding(12.0)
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
                .child(crate::icon::brand_mark(20.0))
                .child(text("gram").font(ITEM_TITLE).color(p.text).a11y_hidden()),
        )
        .children(Page::ALL.map(|page| {
            let selected = page == current;
            row()
                .key(format!("nav-{}", page.title()))
                .role("tab")
                .label(page.title())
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
                .hover(p.selected)
                .on_press(move |model: &mut Model| {
                    model.page = page;
                    model.list_error = None;
                    model.picking = false;
                    model.confirm_file_key = false;
                    model.recording = None;
                })
                .child(
                    text(page.title())
                        .font(UI)
                        .color(if selected { p.accent_text } else { p.muted })
                        .a11y_hidden(),
                )
                .children((page == Page::Setup && attention).then(|| {
                    el().key("setup-dot")
                        .w(6.0)
                        .h(6.0)
                        .radius(3.0)
                        .fill(p.danger)
                }))
        }))
}

fn content(model: &Model, p: Palette) -> El {
    let page = model.page;
    let mut column = col()
        .key("content")
        .grow(1.0)
        .h_full()
        .fill(p.panel)
        .padding(32.0)
        .gap(24.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text(page.title())
                        .key("page-title")
                        .font(DISPLAY)
                        .color(p.text),
                )
                .child(
                    text(page.description())
                        .key("page-description")
                        .font(UI)
                        .color(p.muted),
                ),
        );
    if let Some(error) = &model.info.config_error {
        column = column.child(
            col()
                .gap(2.0)
                .child(
                    text(error.clone())
                        .key("config-error")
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
    column.child(match page {
        Page::General => general(model, p),
        Page::AlwaysOn => always_on(&model.info, p),
        Page::Privacy => pages::privacy(model, p),
        Page::Dictionary => pages::dictionary(model, p),
        Page::About => pages::about(p),
        Page::Rewrite => rewrite::page(model, p),
        Page::Setup => setup::page(model, p),
    })
}

fn general(model: &Model, p: Palette) -> El {
    let info = &model.info;
    let config = &info.config;
    let mut page = col()
        .key("general")
        .grow(1.0)
        .min_h(0.0)
        .child(correction_engine_row(p, info))
        .child(toggle_row(
            p,
            "launch-at-login",
            "Launch at login",
            "Start gram when you sign in.",
            config.launch_at_login,
            SettingsChange::LaunchAtLogin,
        ))
        .child(toggle_row(
            p,
            "sounds",
            "Sounds",
            "Play a short sound when gram starts, finishes or fails.",
            config.sounds,
            SettingsChange::Sounds,
        ))
        .child(toggle_row(
            p,
            "update-check",
            "Check for updates",
            "gram checks once a day. A new version installs only when you click.",
            config.update_check,
            SettingsChange::UpdateCheck,
        ));
    if let Some(update) = &info.available_update {
        let note = format!("gram {} passed the signature check.", update.version);
        let offer = update.clone();
        page = page.child(setting_row(
            p,
            "update-ready",
            "Update",
            &note,
            button(p, "install-update".into(), "Install", move |model, _| {
                model.change(SettingsChange::InstallUpdate(offer.clone()));
            }),
        ));
    }
    page = page.children(hotkeys::rows(model, p));
    page.child(setting_row(
        p,
        "config-path",
        "Settings file",
        "gram applies edits to this file as you save.",
        text(info.config_path.clone()).font(UI).color(p.muted),
    ))
    .child(pages::error_line(
        p,
        "general-error",
        // While recording, the shortcut's own row shows why a key was refused.
        model
            .list_error
            .as_deref()
            .filter(|_| model.recording.is_none()),
    ))
    .scroll(ScrollSpec {
        stick_bottom: false,
    })
}

fn correction_engine_row(p: Palette, info: &SettingsInfo) -> El {
    let selected = info.config.correction_engine;
    let download = &info.rewrite.download;
    let description = match selected {
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => selected.label().to_owned(),
        CorrectionEngine::Fast => "Built-in offline grammar and spelling (~60–250 ms).".to_owned(),
        CorrectionEngine::LocalLlm if info.rewrite.model_installed => {
            "Qwen3.5-0.8B on this computer, diff-guarded.".to_owned()
        }
        CorrectionEngine::LocalLlm => match download {
            LocalDownloadState::Downloading { done, total } => {
                format_download_progress(*done, *total)
            }
            LocalDownloadState::Failed(message) => format!("Download failed: {message}"),
            LocalDownloadState::Idle => "Qwen3.5-0.8B is not downloaded yet.".to_owned(),
        },
        CorrectionEngine::Provider => format!(
            "Uses {} from Rewrite, diff-guarded.",
            info.rewrite.provider.label()
        ),
    };
    let control = row()
        .key("correction-engine-control")
        .role("radiogroup")
        .label("Correction engine")
        .gap(2.0)
        .padding(2.0)
        .radius(8.0)
        .border(1.0, p.border)
        .children(CorrectionEngine::ALL.map(|engine| {
            let on = engine == selected;
            row()
                .key(format!("correction-engine-{}", engine.id()))
                .role("radio")
                .label(engine.label())
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .radius(6.0)
                .fill(if on { p.selected } else { Color::TRANSPARENT })
                .hover(p.selected)
                .on_press(move |model: &mut Model| {
                    model.change(SettingsChange::CorrectionEngine(engine));
                })
                .child(
                    text(engine.label())
                        .font(UI)
                        .color(if on { p.accent_text } else { p.muted })
                        .a11y_hidden(),
                )
        }));
    let mut section = col().key("correction-engine").child(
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
                    .child(text("Correction engine").font(ITEM_TITLE).color(p.text))
                    .child(text(description).font(DESCRIPTION).color(p.faint).wrap()),
            )
            .child(control),
    );
    match selected {
        CorrectionEngine::LocalLlm if !info.rewrite.model_installed => {
            section = section.child(local_download_banner(p, download));
        }
        CorrectionEngine::Provider if info.rewrite.provider != RewriteChoice::Local => {
            section = section.child(
                col().pb(10.0).child(
                    text(format!(
                        "Corrections send text to {}. If Always-on is on, text is sent when you pause.",
                        info.rewrite.provider.label()
                    ))
                    .key("correction-engine-note")
                    .font(DESCRIPTION)
                    .color(p.muted)
                    .wrap(),
                ),
            );
        }
        _ => {}
    }
    section.child(el().h(1.0).fill(p.border).a11y_hidden())
}

pub(crate) fn format_download_progress(done: u64, total: u64) -> String {
    if total == 0 {
        return "Starting Qwen3.5-0.8B download…".to_owned();
    }
    let percent = (done * 100 / total).min(100);
    format!(
        "Downloading Qwen3.5-0.8B… {percent}% ({:.0} / {:.0} MB)",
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
                .fill(p.accent)
                .a11y_hidden(),
        )
}

fn local_download_banner(p: Palette, download: &LocalDownloadState) -> El {
    match download {
        LocalDownloadState::Downloading { done, total } => row()
            .key("correction-engine-note")
            .pb(10.0)
            .gap(12.0)
            .items_center()
            .child(download_progress_bar(p, *done, *total))
            .child(button(
                p,
                "general-cancel-download".into(),
                "Cancel",
                |model: &mut Model, _: &mut Tx| model.cancel_local_model_download(),
            )),
        LocalDownloadState::Failed(_) => row()
            .key("correction-engine-note")
            .pb(10.0)
            .gap(12.0)
            .items_center()
            .child(
                text("Download did not finish. Try again to install Qwen3.5-0.8B (~570 MB).")
                    .font(DESCRIPTION)
                    .color(p.danger)
                    .wrap(),
            )
            .child(primary_button(
                p,
                "general-download-model".into(),
                "Retry download",
                |model: &mut Model, _: &mut Tx| model.download_local_model(),
            )),
        LocalDownloadState::Idle => row()
            .key("correction-engine-note")
            .pb(10.0)
            .gap(12.0)
            .items_center()
            .child(
                text("Download Qwen3.5-0.8B (~570 MB) to run local LLM corrections offline.")
                    .font(DESCRIPTION)
                    .color(p.muted)
                    .wrap(),
            )
            .child(primary_button(
                p,
                "general-download-model".into(),
                "Download model",
                |model: &mut Model, _: &mut Tx| model.download_local_model(),
            )),
    }
}

fn always_on(info: &SettingsInfo, p: Palette) -> El {
    let config = &info.config;
    let mut page = col()
        .key("always-on")
        .child(toggle_row(
            p,
            "always-on-toggle",
            "Always-on",
            "gram checks the field you are typing in when you pause.",
            config.always_on,
            SettingsChange::AlwaysOn,
        ))
        .child(setting_row(
            p,
            "always-on-pause",
            "Pause before checking",
            "How long you stop typing before gram looks.",
            pause_control(p, config),
        ));
    if let Some(service) = info.always_on_sends_to() {
        page = page.child(
            col().pt(12.0).child(
                text(format!(
                    "Always-on sends text to {service} after each pause while Correction engine is Rewrite provider.",
                ))
                .key("always-on-remote-note")
                .font(DESCRIPTION)
                .color(p.muted)
                .wrap(),
            ),
        );
    }
    page
}

fn pause_control(p: Palette, config: &Config) -> El {
    let enabled = config.always_on;
    row()
        .key("pause-control")
        .role("radiogroup")
        .label("Pause before checking")
        .gap(2.0)
        .padding(2.0)
        .radius(8.0)
        .border(1.0, p.border)
        .children(Pause::ALL.map(|pause| {
            let selected = pause == config.pause;
            let mut option = row()
                .key(format!("pause-{}", pause.millis()))
                .role("radio")
                .label(format!("{} ms", pause.millis()))
                .checked(selected)
                .h(28.0)
                .px(12.0)
                .items_center()
                .radius(6.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .child(
                    text(format!("{} ms", pause.millis()))
                        .font(UI)
                        .color(match (selected, enabled) {
                            (_, false) => p.faint,
                            (true, _) => p.accent_text,
                            _ => p.muted,
                        })
                        .a11y_hidden(),
                );
            if enabled {
                option =
                    option
                        .focusable(true)
                        .hover(p.selected)
                        .on_press(move |model: &mut Model| {
                            model.change(SettingsChange::Pause(pause));
                        });
            }
            option
        }))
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
        .on_press(move |model: &mut Model| {
            model.change(change.clone());
        })
        .child(
            el().size(knob, knob)
                .absolute(if on { width - knob - inset } else { inset }, inset)
                .radius(knob / 2.0)
                .fill(rgb(0xFFFFFF))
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
        .radius(6.0)
        .border(1.0, p.border)
        .hover(p.selected)
        .on_press_tx(on_press)
        .child(text(label.to_owned()).font(UI).color(p.text).a11y_hidden())
}

fn primary_button(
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
        .h(30.0)
        .px(14.0)
        .items_center()
        .radius(6.0)
        .fill(p.accent)
        .hover(p.accent_hover)
        .on_press_tx(on_press)
        .child(
            text(label.to_owned())
                .font(UI)
                .color(rgb(0xFFFFFF))
                .a11y_hidden(),
        )
}

fn setting_row(p: Palette, key: &str, title: &str, description: &str, control: El) -> El {
    col()
        .key(key)
        .child(
            row()
                .h(60.0)
                .items_center()
                .justify_between()
                .gap(24.0)
                .child(
                    col()
                        .gap(2.0)
                        .child(text(title.to_owned()).font(ITEM_TITLE).color(p.text))
                        .child(
                            text(description.to_owned())
                                .font(DESCRIPTION)
                                .color(p.faint),
                        ),
                )
                .child(control),
        )
        .child(el().h(1.0).fill(p.border).a11y_hidden())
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
        ..AppSpec::new("gram settings", SIZE, init, view)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;

    use std::sync::MutexGuard;

    use rune::{Env, Ime, Runtime};

    use super::*;

    /// `Model::new` reads the process-wide settings snapshot.
    fn settings_lock() -> MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap()
    }

    pub(super) type Saved = Arc<Mutex<Vec<SettingsChange>>>;

    /// A desktop's shortcut rules, standing in for the platform adapter's.
    pub(super) const POLICY: HotkeyPolicy = HotkeyPolicy {
        backend: "test",
        default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
        reserved: |chord| (chord.to_string() == "Ctrl+C").then_some("copying"),
    };

    pub(super) fn model(error: Option<&str>) -> Model {
        Model {
            page: Page::General,
            info: SettingsInfo {
                config_path: "/home/u/.config/gram/config.toml".into(),
                config_error: error.map(String::from),
                config: Config::default(),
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
            on_change: None,
            on_list_apps: None,
            on_setup: None,
            seen: 0,
            dictionary_input: TextEdit::new(""),
            app_input: TextEdit::new(""),
            practice: TextEdit::new(gram_core::PRACTICE_TEXT),
            key_input: TextEdit::new(""),
            endpoint_input: TextEdit::new(""),
            model_input: TextEdit::new(""),
            idle_input: TextEdit::new(""),
            list_error: None,
            picking: false,
            confirm_file_key: false,
            expanded_details: HashSet::new(),
            attempted_fix: HashSet::new(),
            recording: None,
        }
    }

    pub(super) fn recording(mut model: Model) -> (Model, Saved) {
        let saved = Saved::default();
        let sink = saved.clone();
        model.on_change = Some(Arc::new(move |config| {
            sink.lock().unwrap().push(config);
            Ok(())
        }));
        (model, saved)
    }

    pub(super) fn runtime(model: Model) -> Runtime<Model> {
        let mut rt = Runtime::new(model, view, SIZE, Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    pub(super) fn click(rt: &mut Runtime<Model>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        // Let the new page finish its entrance so the next click lands where it is drawn.
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn design_values_are_decoded_from_srgb() {
        assert_eq!(Palette::new(true).sidebar.hex(), "#080808ff");
        assert_eq!(Palette::new(false).panel.hex(), "#ffffffff");
        assert_eq!(Palette::new(true).accent_text.hex(), "#a2bcffff");
    }

    #[test]
    fn the_sidebar_lists_the_seven_pages_in_order() {
        let titles = Page::ALL.map(Page::title);
        assert_eq!(
            titles,
            [
                "General",
                "Always-on",
                "Privacy",
                "Rewrite",
                "Dictionary",
                "Setup",
                "About"
            ]
        );
    }

    #[test]
    fn every_page_has_a_sidebar_entry_that_opens_it() {
        let mut rt = runtime(model(None));
        for page in Page::ALL {
            click(&mut rt, &format!("nav-{}", page.title()));
            assert_eq!(rt.state.page, page);
            assert_eq!(rt.find("general").is_some(), page == Page::General);
            assert_eq!(rt.find("always-on").is_some(), page == Page::AlwaysOn);
            assert_eq!(rt.find("setup").is_some(), page == Page::Setup);
            assert_eq!(rt.find("rewrite").is_some(), page == Page::Rewrite);
        }
    }

    #[test]
    fn opens_on_general_with_the_keys_read_back() {
        let rt = runtime(model(None));

        assert_eq!(rt.state.page, Page::General);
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
        assert_eq!(Model::new(true).page, Page::Setup);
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
    fn always_on_toggle_and_pause_write_only_the_changed_setting() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-Always-on");

        click(&mut rt, "pause-500");
        assert!(
            saved.lock().unwrap().is_empty(),
            "the pause is off while Always-on is off"
        );

        click(&mut rt, "always-on-toggle-switch");
        click(&mut rt, "pause-1200");

        let saved = saved.lock().unwrap();
        assert_eq!(
            *saved,
            [
                SettingsChange::AlwaysOn(true),
                SettingsChange::Pause(Pause::Ms1200),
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

    fn type_into(rt: &mut Runtime<Model>, field: &str, text: &str) {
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
        click(&mut rt, "nav-Dictionary");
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
        click(&mut rt, "nav-Dictionary");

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
        click(&mut rt, "nav-Dictionary");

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
        click(&mut rt, "nav-Dictionary");

        type_into(&mut rt, "dictionary-input-field", "GRAM");
        click(&mut rt, "dictionary-add");

        assert!(saved.lock().unwrap().is_empty());
        assert_eq!(rt.state.dictionary_input.text, "");
    }

    #[test]
    fn privacy_shows_each_default_app_once_and_states_the_fixed_rules() {
        let mut rt = runtime(model(None));
        click(&mut rt, "nav-Privacy");

        for app in ["keepassxc", "1password", "bitwarden"] {
            assert!(rt.find(&format!("blocked-{app}")).is_some(), "{app}");
        }
        for rule in ["rule-passwords", "rule-triggers", "rule-telemetry"] {
            assert!(rt.find(rule).is_some(), "{rule}");
        }
        assert!(
            rt.find("app-picker").is_none(),
            "the picker opens on request"
        );
    }

    #[test]
    fn blocking_by_class_writes_it_and_lists_the_app() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-Privacy");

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
        click(&mut rt, "nav-Privacy");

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
        click(&mut rt, "nav-Privacy");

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
        click(&mut rt, "nav-Privacy");
        click(&mut rt, "app-pick");
        rt.update(|model, _| model.info.open_apps = Some(Err("Cannot list open windows".into())));
        rt.frame(1.0 / 60.0);

        assert!(rt.find("picker-error").is_some());
    }

    #[test]
    fn about_shows_the_version_the_licence_and_the_credits() {
        let mut rt = runtime(model(None));
        assert!(rt.find("sidebar-brand").is_some());
        click(&mut rt, "nav-About");

        assert!(rt.find("about-brand").is_some());
        assert!(rt.find("version").is_some());
        assert!(rt.find("licence").is_some());
        for credit in ["credit-proofbird", "credit-wikipedia", "credit-spelling"] {
            assert!(rt.find(credit).is_some(), "{credit}");
        }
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
        click(&mut rt, "nav-Privacy");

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
        click(&mut rt, "nav-Privacy");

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
        click(&mut rt, "nav-Dictionary");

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
        assert_eq!(dotted.state.page, Page::Setup);
        assert!(dotted.find("setup-dot").is_some());
        publish(SettingsInfo::default());
    }

    #[test]
    fn setup_displays_manual_hyprland_binds_on_separate_lines_without_fix_button() {
        use gram_core::setup::StepState;
        let mut model = model(None);
        model.page = Page::Setup;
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
                "correction-assets",
                "Correction assets",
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

        let setup = rect(&rt, "setup");
        let keys_line = rect(&rt, "step-line-keys");
        assert!(
            keys_line[0] + keys_line[2] <= setup[0] + setup[2] + 0.5,
            "manual Hyprland paste lines stay inside the Setup viewport at MIN_SIZE: {keys_line:?} in {setup:?}"
        );
        assert!(
            keys_line[0] + keys_line[2] <= MIN_SIZE.0 - 32.0 + 0.5,
            "manual Hyprland paste lines stay inside the window at MIN_SIZE: {keys_line:?}"
        );

        let (x, y) = (setup[0] + setup[2] / 2.0, setup[1] + setup[3] / 2.0);
        for _ in 0..80 {
            rt.wheel(x, y, -120.0);
            rt.frame(1.0 / 60.0);
        }
        let try_again = rect(&rt, "practice-again");
        assert!(
            try_again[1] >= setup[1] && try_again[1] + try_again[3] <= setup[1] + setup[3] + 0.5,
            "Try again button is reachable by scrolling Setup at MIN_SIZE: {try_again:?} in {setup:?}"
        );
    }

    #[test]
    fn macos_setup_opens_accessibility_settings_only_when_clicked() {
        use gram_core::setup::StepState;
        let mut model = model(None);
        model.page = Page::Setup;
        model.info.setup.steps = vec![step(
            "mac-accessibility",
            "Accessibility",
            StepState::NeedsFix {
                guidance: "Allow gram in System Settings.".into(),
            },
        )];
        let actions = Arc::new(Mutex::new(Vec::new()));
        let sink = actions.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));

        let mut rt = runtime(model);
        assert!(actions.lock().unwrap().is_empty());
        click(&mut rt, "fix-mac-accessibility");
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            &[SetupAction::Fix("mac-accessibility".into())]
        );
    }

    #[test]
    fn setup_can_request_correction_asset_repair() {
        use gram_core::setup::StepState;
        let mut model = model(None);
        model.page = Page::Setup;
        model.info.setup.steps = vec![step(
            "correction-assets",
            "Correction assets",
            StepState::NeedsFix {
                guidance: "Model is missing".into(),
            },
        )];
        let actions = Arc::new(Mutex::new(Vec::new()));
        let sink = actions.clone();
        model.on_setup = Some(Arc::new(move |action| sink.lock().unwrap().push(action)));

        let mut rt = runtime(model);
        click(&mut rt, "fix-correction-assets");
        assert_eq!(
            actions.lock().unwrap().as_slice(),
            &[SetupAction::Fix("correction-assets".into())]
        );
    }

    #[test]
    fn the_setup_page_lists_restarts_and_seeds_the_practice_field() {
        use gram_core::setup::StepState;
        use gram_core::{AppRestart, PRACTICE_TEXT};

        let mut model = model(None);
        model.page = Page::Setup;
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
        assert!(rt.find("practice-field").is_some());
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
        model.page = Page::Setup;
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
        model.page = Page::Setup;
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
        model.page = Page::Setup;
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
        model.page = Page::Setup;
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
        model.page = Page::Setup;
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
        model.page = Page::Setup;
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
            step(
                "correction-assets",
                "Correction assets",
                StepState::Ready { warning: None },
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
        model.page = Page::Setup;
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

        let setup = rect(&rt, "setup");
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
        for _ in 0..120 {
            rt.wheel(x, y, -120.0);
            rt.frame(1.0 / 60.0);
        }
        let last_allow = rect(&rt, "desktop-app-12.desktop-allow");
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
        model.page = Page::Setup;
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
        let setup = rect(&rt, "setup");
        let (x, y) = (setup[0] + setup[2] / 2.0, setup[1] + setup[3] / 2.0);
        for _ in 0..200 {
            rt.wheel(x, y, -120.0);
            rt.frame(1.0 / 60.0);
        }
        let try_again = rect(&rt, "practice-again");
        assert!(
            try_again[1] >= setup[1] && try_again[1] + try_again[3] <= setup[1] + setup[3] + 0.5,
            "Practice box stays reachable by scrolling past a long offer list ({try_again:?} in {setup:?})"
        );
    }

    pub(super) fn page_text(rt: &Runtime<Model>) -> String {
        rt.elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_rewrite_page_stores_a_key_outside_the_settings_and_names_the_keyring() {
        let mut info = model(None);
        info.info.rewrite.key_line = gram_core::KEYRING_STORED.into();
        info.info.rewrite.key_note = gram_core::NO_PASSWORD_NOTE.into();
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        click(&mut rt, "nav-Rewrite");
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

    #[test]
    fn the_api_key_field_hides_the_key_on_screen_and_in_the_accessibility_tree() {
        let mut rt = runtime(model(None));
        click(&mut rt, "nav-Rewrite");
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

    #[test]
    fn opencode_says_its_default_model_is_optional() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::OpenCode;
        let mut rt = runtime(info);
        click(&mut rt, "nav-Rewrite");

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

    #[test]
    fn choosing_another_provider_clears_a_key_typed_for_the_previous_one() {
        let (model, saved) = recording(model(None));
        let mut rt = runtime(model);
        click(&mut rt, "nav-Rewrite");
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

    #[test]
    fn a_failed_key_save_keeps_the_key_in_the_field() {
        let mut model = model(None);
        model.info.rewrite.provider = RewriteChoice::OpenAi;
        model.on_change = Some(Arc::new(|_| Err("The key could not be stored.".into())));
        let mut rt = runtime(model);
        click(&mut rt, "nav-Rewrite");
        type_into(&mut rt, "api-key-field", "sk-typed-key");
        click(&mut rt, "save-key");

        assert_eq!(rt.state.key_input.text, "sk-typed-key");
        assert!(rt.find("config-error").is_none());
        assert!(rt.find("rewrite-error").is_some());
        assert!(!rt.state.info.rewrite.key_present);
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
            _ => Ok(()),
        }));
        let mut rt = runtime(model);

        click(&mut rt, "install-update");
        assert!(rt.find("config-error").is_none());
        assert!(rt.find("general-error").is_some());

        click(&mut rt, "nav-Rewrite");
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

    #[test]
    fn an_environment_key_is_read_only_on_the_rewrite_page() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Anthropic;
        info.info.rewrite.key_read_only = true;
        let rt = runtime(info);
        let mut rt = rt;
        click(&mut rt, "nav-Rewrite");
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
        click(&mut rt, "nav-Rewrite");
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
        click(&mut rt, "nav-Rewrite");
        assert!(rt.find("idle-current").is_some());
        type_into(&mut rt, "idle-input-field", "2");
        rt.update(|model, _| model.save_idle());
        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[SettingsChange::IdleMinutes(2)]
        );
        assert_eq!(rt.state.info.rewrite.idle_minutes, 2);
    }

    #[test]
    fn a_missing_keyring_asks_consent_before_storing_the_key_in_the_file() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::OpenAi;
        info.info.rewrite.keyring_available = false;
        info.info.rewrite.key_line = gram_core::FILE_WARNING.into();
        let (info, saved) = recording(info);
        let mut rt = runtime(info);
        click(&mut rt, "nav-Rewrite");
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

    #[test]
    fn correction_engine_picker_updates_setting_and_status_description() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Anthropic;
        info.info.rewrite.model_installed = false;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);

        assert!(page_text(&rt).contains("Built-in offline grammar and spelling"));

        click(&mut rt, "correction-engine-local_llm");
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::LocalLlm
        );
        let text = page_text(&rt);
        assert!(text.contains("not downloaded yet"));
        assert!(rt.find("general-download-model").is_some());

        click(&mut rt, "general-download-model");
        assert!(rt.find("download-progress-bar").is_some());
        assert!(rt.find("general-cancel-download").is_some());

        rt.update(|model, _| {
            model.info.rewrite.download = LocalDownloadState::Downloading {
                done: 266_500_000,
                total: 533_000_000,
            };
        });
        rt.frame(1.0 / 60.0);
        assert!(page_text(&rt).contains("50%"));

        click(&mut rt, "general-cancel-download");
        assert!(rt.find("general-download-model").is_some());

        rt.update(|model, _| {
            model.info.rewrite.model_installed = true;
            model.info.rewrite.download = LocalDownloadState::Idle;
        });
        rt.frame(1.0 / 60.0);
        assert!(page_text(&rt).contains("Qwen3.5-0.8B on this computer"));
        assert!(rt.find("correction-engine-note").is_none());

        click(&mut rt, "correction-engine-provider");
        assert_eq!(
            rt.state.info.config.correction_engine,
            CorrectionEngine::Provider
        );
        let text = page_text(&rt);
        assert!(text.contains("Uses Anthropic from Rewrite, diff-guarded."));
        assert!(text.contains("Corrections send text to Anthropic"));
        assert!(text.contains("If Always-on is on"));

        click(&mut rt, "nav-Always-on");
        let always_on_text = page_text(&rt);
        assert!(rt.find("always-on-remote-note").is_some());
        assert!(always_on_text.contains("Always-on sends text to Anthropic"));

        assert_eq!(
            saved.lock().unwrap().as_slice(),
            &[
                SettingsChange::CorrectionEngine(CorrectionEngine::LocalLlm),
                SettingsChange::DownloadLocalModel,
                SettingsChange::CancelLocalModelDownload,
                SettingsChange::CorrectionEngine(CorrectionEngine::Provider),
            ]
        );
    }

    #[test]
    fn rewrite_page_can_download_show_progress_and_cancel_local_model() {
        let mut info = model(None);
        info.info.rewrite.provider = RewriteChoice::Local;
        info.info.rewrite.model_installed = false;
        let (info, saved) = recording(info);
        let mut rt = runtime(info);

        click(&mut rt, "nav-Rewrite");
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
                SettingsChange::DownloadLocalModel,
                SettingsChange::CancelLocalModelDownload,
            ]
        );
    }
}
