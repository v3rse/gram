//! `~/.config/gram/config.toml`: the source of truth for the Blocklist and the Dictionary.
//!
//! A key that is missing means the default. Blocklist edits record which defaults the user
//! has seen so later defaults can apply without bringing back removed entries. Keys gram does
//! not know are ignored and kept when gram saves. Errors never quote the file.

use std::{
    ffi::OsString,
    fmt, fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use futures::channel::mpsc;
use gram_core::{
    Chord, Config, CorrectionEngine, DEFAULT_BLOCKLIST, HotkeyOverrides, HotkeyPolicy,
    HotkeySource, Hotkeys, LocalModelTier, ParentLock, Pause, SurfaceTheme, Trigger, app_ids_match,
    is_protectable_word, lock_parent,
};
use gram_shell::{RewriteChoice, SettingsChange};
use serde::Deserialize;
use toml_edit::{Array, DocumentMut, Item, Table, Value};

use crate::host::watch::watch_folder;

// Defaults shipped before #163. A saved list recorded omissions from this set, but had no
// version marker. Freeze the set so an older omission never becomes a new default.
const LEGACY_BLOCKLIST_DEFAULTS: [&str; 6] = [
    "keepassxc",
    "org.keepassxc.keepassxc",
    "1password",
    "com.onepassword.onepassword",
    "bitwarden",
    "com.bitwarden.desktop",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

#[derive(Deserialize)]
struct File {
    blocklist: Option<Vec<String>>,
    blocklist_defaults: Option<Vec<String>>,
    dictionary: Option<Vec<String>>,
    general: Option<General>,
    telemetry: Option<Telemetry>,
    appearance: Option<Appearance>,
    always_on: Option<AlwaysOn>,
    live_spelling: Option<LiveSpelling>,
    labs: Option<Labs>,
    corrections: Option<Corrections>,
    hotkeys: Option<HotkeyFields>,
}

#[derive(Deserialize)]
struct HotkeyFields {
    fix: Option<String>,
    review: Option<String>,
    rewrite: Option<String>,
}

#[derive(Deserialize)]
struct Corrections {
    engine: Option<String>,
}

#[derive(Deserialize)]
struct Appearance {
    theme: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Telemetry {
    enabled: bool,
    install_id: Option<String>,
}

#[derive(Deserialize)]
struct General {
    launch_at_login: Option<bool>,
    sounds: Option<bool>,
    update_check: Option<bool>,
}

#[derive(Deserialize)]
struct Labs {
    peek_before_fix: Option<bool>,
    click_to_revert: Option<bool>,
    pre_checked_checklist: Option<bool>,
    instant_spelling_only_fix: Option<bool>,
    // Validate the retired switch in old profiles, but never use it to select a prompt.
    #[serde(rename = "catch_homophones")]
    _catch_homophones: Option<bool>,
    warm_up_on_startup: Option<bool>,
    speculative_decoding: Option<bool>,
}

#[derive(Deserialize)]
struct LiveSpelling {
    practice: Option<bool>,
    other_apps: Option<bool>,
}

#[derive(Deserialize)]
struct AlwaysOn {
    enabled: Option<bool>,
    pause_ms: Option<u32>,
}

/// The config path for the given `XDG_CONFIG_HOME` and `HOME` values.
pub fn path_from(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    crate::host::paths::config_path_from(xdg_config_home, home)
}

pub fn default_path() -> Option<PathBuf> {
    crate::host::paths::config_path()
}

pub fn parse(text: &str) -> Result<Config, ConfigError> {
    parse_snapshot(text).map(|snapshot| snapshot.core)
}

/// One validated snapshot of `config.toml` shared by the core and the Rewrite Providers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedConfig {
    pub core: Config,
    pub rewrite: RewriteFields,
    /// The effective Blocklist includes defaults absent from a saved list.
    pub blocklist_defaults_added: bool,
}

impl Default for ValidatedConfig {
    fn default() -> Self {
        Self {
            core: default_core(),
            rewrite: RewriteFields::default(),
            blocklist_defaults_added: false,
        }
    }
}

fn default_core() -> Config {
    Config {
        launch_at_login: crate::host::paths::DEFAULT_LAUNCH_AT_LOGIN,
        ..Config::default()
    }
}

type ChangeHook = Box<dyn Fn() + Send + Sync>;

/// Thread-safe handle to the last valid [`ValidatedConfig`].
#[derive(Clone, Default)]
pub struct SharedConfig {
    current: Arc<RwLock<ValidatedConfig>>,
    on_change: Arc<Mutex<Vec<ChangeHook>>>,
}

impl SharedConfig {
    pub fn new(initial: ValidatedConfig) -> Self {
        Self {
            current: Arc::new(RwLock::new(initial)),
            on_change: Arc::default(),
        }
    }

    /// Run `hook` each time another config is put in force.
    pub fn on_change(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.on_change.lock().unwrap().push(Box::new(hook));
    }

    pub fn get(&self) -> ValidatedConfig {
        self.current
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn set(&self, next: ValidatedConfig) {
        *self
            .current
            .write()
            .unwrap_or_else(|error| error.into_inner()) = next;
        for hook in self.on_change.lock().unwrap().iter() {
            hook();
        }
    }
}

/// [`parse_snapshot_with`] the rules of the adapter this gram is built with, for callers
/// that run without a platform.
pub fn parse_snapshot(text: &str) -> Result<ValidatedConfig, ConfigError> {
    parse_snapshot_with(text, &hotkey_policy())
}

/// Parse and validate both core settings and `[rewrite]` settings together, checking
/// shortcuts against the platform's `policy`. Any error rejects the whole file so core and
/// Providers never split across configs.
pub fn parse_snapshot_with(
    text: &str,
    policy: &HotkeyPolicy,
) -> Result<ValidatedConfig, ConfigError> {
    let file: File = toml::from_str(text).map_err(|error| {
        let line = error
            .span()
            .map(|span| text[..span.start.min(text.len())].matches('\n').count() + 1);
        ConfigError(match line {
            Some(line) => format!("config.toml is not valid (line {line})"),
            None => "config.toml is not valid".into(),
        })
    })?;
    let mut config = default_core();
    let mut blocklist_defaults_added = false;
    if let Some(mut blocklist) = file.blocklist {
        let seen = file.blocklist_defaults.unwrap_or_default();
        for id in DEFAULT_BLOCKLIST {
            let already_known = LEGACY_BLOCKLIST_DEFAULTS
                .into_iter()
                .chain(seen.iter().map(String::as_str))
                .any(|entry| app_ids_match(entry, id));
            if !already_known && !blocklist.iter().any(|entry| app_ids_match(entry, id)) {
                blocklist.push(id.to_owned());
                blocklist_defaults_added = true;
            }
        }
        config.blocklist = blocklist.into_iter().collect();
    }
    if let Some(dictionary) = file.dictionary {
        config.dictionary = dictionary
            .into_iter()
            .map(|word| word.to_lowercase())
            .collect();
    }
    if let Some(theme) = file.appearance.and_then(|appearance| appearance.theme) {
        config.theme = SurfaceTheme::parse(&theme).ok_or_else(|| {
            ConfigError("appearance.theme must be cobalt, graphite or ember".into())
        })?;
    }
    if let Some(stats) = file.telemetry {
        config.telemetry.enabled = stats.enabled;
        if stats.enabled {
            config.telemetry.install_id = stats
                .install_id
                .as_deref()
                .and_then(crate::telemetry::install_id)
                .map(|id| id.to_string());
        }
    }
    if let Some(general) = file.general {
        config.launch_at_login = general.launch_at_login.unwrap_or(config.launch_at_login);
        config.sounds = general.sounds.unwrap_or(config.sounds);
        config.update_check = general.update_check.unwrap_or(config.update_check);
    }
    if let Some(always_on) = file.always_on {
        config.always_on = always_on.enabled.unwrap_or(config.always_on);
        if let Some(millis) = always_on.pause_ms {
            config.pause = Pause::from_millis(millis)
                .ok_or_else(|| ConfigError("always_on.pause_ms must be 500, 700 or 1200".into()))?;
        }
    }
    if let Some(labs) = file.labs {
        config.click_to_revert = labs.click_to_revert.unwrap_or(config.click_to_revert);
        config.pre_checked_checklist = labs
            .pre_checked_checklist
            .unwrap_or(config.pre_checked_checklist);
        config.peek_before_fix = labs.peek_before_fix.unwrap_or(config.peek_before_fix);
        config.instant_spelling_only_fix = labs
            .instant_spelling_only_fix
            .unwrap_or(config.instant_spelling_only_fix);
        config.warm_up_on_startup = labs.warm_up_on_startup.unwrap_or(config.warm_up_on_startup);
        config.speculative_decoding = labs
            .speculative_decoding
            .unwrap_or(config.speculative_decoding);
    }
    if let Some(live) = file.live_spelling {
        config.live_spelling_practice = live.practice.unwrap_or(config.live_spelling_practice);
        config.live_spelling_other_apps =
            cfg!(target_os = "linux") && live.other_apps.unwrap_or(false);
    }
    if let Some(corrections) = file.corrections
        && let Some(engine) = corrections.engine
    {
        // Effective settings only. A single-key save edits the original TOML,
        // so switching builds restores the user's provider and engine together.
        config.correction_engine = CorrectionEngine::parse(&engine).ok_or_else(|| {
            let choices = "local_llm or provider";
            let choices = if cfg!(feature = "local-only") {
                "local_llm"
            } else {
                choices
            };
            ConfigError(format!("corrections.engine must be {choices}"))
        })?;
        if cfg!(feature = "local-only") && config.correction_engine == CorrectionEngine::Provider {
            config.correction_engine = CorrectionEngine::LocalLlm;
        }
    }
    if let Some(hotkeys) = file.hotkeys {
        config.hotkeys = hotkeys_from(hotkeys, policy)?;
    }
    let rewrite = rewrite_from(text)?;
    Ok(ValidatedConfig {
        core: config,
        rewrite,
        blocklist_defaults_added,
    })
}

/// The `[hotkeys]` key for `trigger`.
fn hotkey_key(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Fix => "fix",
        Trigger::Review => "review",
        Trigger::Rewrite => "rewrite",
    }
}

/// The shortcut rules of the platform adapter this gram is built with.
pub fn hotkey_policy() -> HotkeyPolicy {
    crate::host::hotkey_policy()
}

/// The shortcuts `config` binds: the platform's defaults with the user's choices over them.
pub fn bound_hotkeys(config: &Config) -> Hotkeys {
    hotkey_policy().resolve(&config.hotkeys)
}

fn hotkeys_from(
    fields: HotkeyFields,
    policy: &HotkeyPolicy,
) -> Result<HotkeyOverrides, ConfigError> {
    let mut chosen = HotkeyOverrides::default();
    for (trigger, text) in Trigger::ALL
        .into_iter()
        .zip([fields.fix, fields.review, fields.rewrite])
    {
        if let Some(text) = text {
            let chord = Chord::parse(&text).map_err(|error| {
                ConfigError(format!("hotkeys.{}: {error}", hotkey_key(trigger)))
            })?;
            chosen.set(trigger, chord);
        }
    }
    check_hotkeys(&policy.resolve(&chosen), policy)?;
    Ok(chosen)
}

fn check_hotkeys(keys: &Hotkeys, policy: &HotkeyPolicy) -> Result<(), ConfigError> {
    policy
        .validate(keys)
        .map_err(|error| ConfigError(format!("hotkeys: {error}")))
}

/// The shortcuts setup binds, read from the file each time it asks. A file gram cannot
/// use is an error, so setup never replaces the user's shortcuts with the defaults.
pub fn hotkey_source(path: Option<PathBuf>) -> HotkeySource {
    Arc::new(move || match &path {
        Some(path) => load(path)
            .map(|config| bound_hotkeys(&config))
            .map_err(|error| error.to_string()),
        None => Ok(hotkey_policy().defaults()),
    })
}

/// Whether the file overrides any shortcut. A missing or unreadable file does not.
pub fn has_custom_hotkeys(path: &Path) -> bool {
    read(path)
        .ok()
        .flatten()
        .and_then(|text| text.parse::<DocumentMut>().ok())
        .is_some_and(|document| document.contains_key("hotkeys"))
}

/// Load the full validated snapshot; a missing file is the default snapshot.
pub fn load_snapshot(path: &Path) -> Result<ValidatedConfig, ConfigError> {
    match read(path)? {
        Some(text) => parse_snapshot(&text),
        None => Ok(ValidatedConfig::default()),
    }
}

/// The Rewrite settings in `text`. A key written under `[rewrite]` is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewriteFields {
    pub provider: RewriteChoice,
    pub endpoint: String,
    pub model: String,
    pub local_model: LocalModelTier,
    pub idle_minutes: u64,
}

impl Default for RewriteFields {
    fn default() -> Self {
        Self {
            provider: RewriteChoice::Local,
            endpoint: String::new(),
            model: String::new(),
            local_model: LocalModelTier::default(),
            idle_minutes: 15,
        }
    }
}

pub fn rewrite_from(text: &str) -> Result<RewriteFields, ConfigError> {
    #[derive(Deserialize)]
    struct File {
        rewrite: Option<Section>,
    }
    #[derive(Default, Deserialize)]
    struct Section {
        // Ignore even obsolete names and provider-specific field types. They
        // must not invalidate unrelated preferences such as the Blocklist.
        #[cfg(not(feature = "local-only"))]
        provider: Option<String>,
        #[cfg(not(feature = "local-only"))]
        endpoint: Option<String>,
        #[cfg(not(feature = "local-only"))]
        model: Option<String>,
        local_model: Option<String>,
        idle_minutes: Option<u64>,
    }
    let file: File =
        toml::from_str(text).map_err(|_| ConfigError("config.toml is not valid".into()))?;
    let section = file.rewrite.unwrap_or_default();
    let local_model = match section.local_model.as_deref() {
        None => LocalModelTier::default(),
        Some(id) => LocalModelTier::parse(id).ok_or_else(|| {
            ConfigError("rewrite.local_model must be fast, balanced or accurate".into())
        })?,
    };
    #[cfg(feature = "local-only")]
    {
        Ok(RewriteFields {
            local_model,
            idle_minutes: section.idle_minutes.unwrap_or(15),
            ..RewriteFields::default()
        })
    }
    #[cfg(not(feature = "local-only"))]
    {
        let provider = match section.provider.as_deref() {
            None => RewriteChoice::Local,
            Some(name) => RewriteChoice::parse(name)
                .ok_or_else(|| ConfigError("rewrite.provider is not a known provider".into()))?,
        };
        Ok(RewriteFields {
            provider,
            endpoint: section.endpoint.unwrap_or_default(),
            model: section.model.unwrap_or_default(),
            local_model,
            idle_minutes: section.idle_minutes.unwrap_or(15),
        })
    }
}

fn read(path: &Path) -> Result<Option<String>, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(ConfigError("config.toml cannot be read".into())),
    }
}

/// Load the file; a missing file is the default config.
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    match read(path)? {
        Some(text) => parse(&text),
        None => Ok(default_core()),
    }
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn lock_folder(path: &Path) -> Result<ParentLock, ConfigError> {
    lock_parent(path).map_err(|_| ConfigError("config.toml cannot be written".into()))
}

/// Write one Settings change, preserving other keys and comments. The file must be valid
/// before editing it. The watcher only sees the completed write.
pub fn save(path: &Path, change: SettingsChange) -> Result<(), ConfigError> {
    let _lock = lock_folder(path)?;
    save_locked(path, change)
}

fn save_locked(path: &Path, change: SettingsChange) -> Result<(), ConfigError> {
    let original = read(path)?;
    let text = original.as_deref().unwrap_or_default();
    // Restoring the default shortcuts must work when a bad shortcut is what is wrong.
    let current = match change {
        SettingsChange::ResetHotkeys => Config::default(),
        _ => parse(text)?,
    };
    let mut document = text
        .parse::<DocumentMut>()
        .map_err(|_| ConfigError("config.toml is not valid".into()))?;

    let edited = match change {
        SettingsChange::LaunchAtLogin(on) => {
            set_in(&mut document, "general", "launch_at_login", on.into())?
        }
        SettingsChange::Theme(theme) => {
            set_in(&mut document, "appearance", "theme", theme.id().into())?
        }
        SettingsChange::Telemetry(false) => {
            set_in(&mut document, "telemetry", "enabled", false.into())?;
            if let Some(table) = document
                .get_mut("telemetry")
                .and_then(Item::as_table_like_mut)
            {
                table.remove("install_id");
            }
            true
        }
        SettingsChange::Telemetry(true) | SettingsChange::ResetTelemetryId => {
            let reset = matches!(change, SettingsChange::ResetTelemetryId);
            if reset && !current.telemetry.enabled {
                return Ok(());
            }
            if !reset {
                set_in(&mut document, "telemetry", "enabled", true.into())?;
            }
            if reset || current.telemetry.install_id.is_none() {
                set_in(
                    &mut document,
                    "telemetry",
                    "install_id",
                    uuid::Uuid::new_v4().to_string().into(),
                )?;
            }
            true
        }
        SettingsChange::Sounds(on) => set_in(&mut document, "general", "sounds", on.into())?,
        SettingsChange::UpdateCheck(on) => {
            set_in(&mut document, "general", "update_check", on.into())?
        }
        SettingsChange::AlwaysOn(on) => set_in(&mut document, "always_on", "enabled", on.into())?,
        SettingsChange::ClickToRevert(on) => {
            set_in(&mut document, "labs", "click_to_revert", on.into())?
        }
        SettingsChange::PreCheckedChecklist(on) => {
            set_in(&mut document, "labs", "pre_checked_checklist", on.into())?
        }
        SettingsChange::PeekBeforeFix(on) => {
            set_in(&mut document, "labs", "peek_before_fix", on.into())?
        }
        SettingsChange::InstantSpellingOnlyFix(on) => set_in(
            &mut document,
            "labs",
            "instant_spelling_only_fix",
            on.into(),
        )?,
        SettingsChange::WarmUpOnStartup(on) => {
            set_in(&mut document, "labs", "warm_up_on_startup", on.into())?
        }
        SettingsChange::SpeculativeDecoding(on) => {
            set_in(&mut document, "labs", "speculative_decoding", on.into())?
        }
        SettingsChange::LiveSpellingPractice(on) => {
            set_in(&mut document, "live_spelling", "practice", on.into())?
        }
        SettingsChange::LiveSpellingOtherApps(on) => {
            set_in(&mut document, "live_spelling", "other_apps", on.into())?
        }
        SettingsChange::Pause(pause) => set_in(
            &mut document,
            "always_on",
            "pause_ms",
            i64::from(pause.millis()).into(),
        )?,
        #[cfg(feature = "local-only")]
        SettingsChange::CorrectionEngine(CorrectionEngine::Provider) => {
            return Err(ConfigError("Choose Local AI.".into()));
        }
        SettingsChange::CorrectionEngine(engine) => {
            set_in(&mut document, "corrections", "engine", engine.id().into())?
        }
        SettingsChange::AddDictionaryWord(word) => {
            let word = dictionary_word(&word)?.to_lowercase();
            edit_list(&mut document, "dictionary", |entries| {
                add_entry(entries, word)
            })?
        }
        SettingsChange::RemoveDictionaryWord(word) => {
            let word = word.trim().to_lowercase();
            edit_list(&mut document, "dictionary", |entries| {
                remove_entries(entries, &[word])
            })?
        }
        SettingsChange::AddBlockedApp(app) => {
            let app = app_id(&app)?.to_lowercase();
            edit_blocklist(&mut document, &current, |entries| add_entry(entries, app))?
        }
        SettingsChange::RemoveBlockedApps(apps) => {
            edit_blocklist(&mut document, &current, |entries| {
                remove_entries(entries, &apps)
            })?
        }
        #[cfg(not(feature = "local-only"))]
        SettingsChange::RewriteProvider(provider) => {
            set_in(&mut document, "rewrite", "provider", provider.id().into())?
        }
        #[cfg(not(feature = "local-only"))]
        SettingsChange::RewriteEndpoint(endpoint) => {
            set_text(&mut document, "rewrite", "endpoint", &endpoint)?
        }
        #[cfg(not(feature = "local-only"))]
        SettingsChange::RewriteModel(model) => set_text(&mut document, "rewrite", "model", &model)?,
        #[cfg(feature = "local-only")]
        SettingsChange::RewriteProvider(_)
        | SettingsChange::RewriteEndpoint(_)
        | SettingsChange::RewriteModel(_)
        | SettingsChange::StoreApiKey(..)
        | SettingsChange::StoreApiKeyInFile(..) => {
            return Err(ConfigError(
                "This setting is unavailable in the local build.".into(),
            ));
        }
        SettingsChange::LocalModel(tier) => {
            set_in(&mut document, "rewrite", "local_model", tier.id().into())?
        }
        SettingsChange::IdleMinutes(minutes) => set_in(
            &mut document,
            "rewrite",
            "idle_minutes",
            i64::try_from(minutes).unwrap_or(i64::MAX).into(),
        )?,
        SettingsChange::Hotkey(trigger, chord) => {
            // A new recording must not displace another action's current shortcut.
            let policy = hotkey_policy();
            let mut keys = policy.resolve(&current.hotkeys);
            keys.set(trigger, chord.clone());
            check_hotkeys(&keys, &policy)?;
            set_in(
                &mut document,
                "hotkeys",
                hotkey_key(trigger),
                chord.to_string().into(),
            )?
        }
        SettingsChange::ResetHotkeys => document.remove("hotkeys").is_some(),
        // The key never goes into this file. The caller stores it elsewhere.
        #[cfg(not(feature = "local-only"))]
        SettingsChange::StoreApiKey(_, _) | SettingsChange::StoreApiKeyInFile(_, _) => {
            return Err(ConfigError("An API key is not saved in config.toml".into()));
        }
        SettingsChange::DownloadLocalModel(_) | SettingsChange::CancelLocalModelDownload => {
            return Err(ConfigError(
                "Downloading the model does not change config.toml".into(),
            ));
        }
        SettingsChange::DeleteLocalModel => {
            return Err(ConfigError(
                "Deleting the model does not change config.toml".into(),
            ));
        }
        SettingsChange::OpenConfigFolder => {
            return Err(ConfigError(
                "Opening the folder does not change config.toml".into(),
            ));
        }
        SettingsChange::InstallUpdate(_) => {
            return Err(ConfigError(
                "Installing an update does not change config.toml".into(),
            ));
        }
    };
    if !edited {
        return Ok(());
    }

    let folder = folder_of(path);
    let write = || -> io::Result<tempfile::NamedTempFile> {
        fs::create_dir_all(folder)?;
        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        write!(temporary, "{document}")?;
        Ok(temporary)
    };
    let write_error = || ConfigError("config.toml cannot be written".into());
    let temporary = write().map_err(|_| write_error())?;
    if read(path)? != original {
        return Err(ConfigError(
            "config.toml changed during the save. Try again.".into(),
        ));
    }
    temporary.persist(path).map_err(|_| write_error())?;
    Ok(())
}

/// Set a string key, or remove it when the text is empty, so the default applies.
#[cfg(not(feature = "local-only"))]
fn set_text(
    document: &mut DocumentMut,
    section: &str,
    key: &str,
    text: &str,
) -> Result<bool, ConfigError> {
    let text = text.trim();
    if text.is_empty() {
        let Some(table) = document.get_mut(section).and_then(Item::as_table_like_mut) else {
            return Ok(false);
        };
        return Ok(table.remove(key).is_some());
    }
    set_in(document, section, key, text.into())
}

/// Set `section.key`, keeping the comment beside an existing value. Always an edit.
fn set_in(
    document: &mut DocumentMut,
    section: &str,
    key: &str,
    mut value: Value,
) -> Result<bool, ConfigError> {
    let table = document
        .entry(section)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| ConfigError(format!("{section} in config.toml is not a table")))?;
    if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
        *value.decor_mut() = existing.decor().clone();
        *existing = value;
    } else {
        table.insert(key, Item::Value(value));
    }
    Ok(true)
}

/// A Dictionary word: one that gram can protect in full. The error never quotes the input.
fn dictionary_word(input: &str) -> Result<&str, ConfigError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ConfigError("A Dictionary word cannot be empty".into()));
    }
    if input.contains(char::is_whitespace) {
        return Err(ConfigError(
            "A Dictionary word is one word, with no spaces".into(),
        ));
    }
    if !is_protectable_word(input) {
        return Err(ConfigError(
            "A Dictionary word uses letters and digits, with ' or - between them".into(),
        ));
    }
    Ok(input)
}

/// An app ID, as the platform names it. Window classes may hold spaces. The error never quotes
/// the input.
fn app_id(input: &str) -> Result<&str, ConfigError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(ConfigError("An app ID cannot be empty".into()));
    }
    if input.contains(char::is_control) {
        return Err(ConfigError("An app ID is one line of text".into()));
    }
    Ok(input)
}

/// Write the effective list for older gram versions and record the current defaults alongside it.
/// A new entry that came from the defaults is saved only when the user makes a Blocklist change.
fn edit_blocklist(
    document: &mut DocumentMut,
    current: &Config,
    edit: impl FnOnce(&mut Array) -> bool,
) -> Result<bool, ConfigError> {
    let edited = edit_list(document, "blocklist", |entries| {
        for id in DEFAULT_BLOCKLIST {
            if current.blocks(id) {
                add_entry(entries, id.to_owned());
            }
        }
        edit(entries)
    })?;
    if edited {
        edit_list(document, "blocklist_defaults", |entries| {
            let before = entries.len();
            for id in DEFAULT_BLOCKLIST {
                add_entry(entries, id.to_owned());
            }
            before != entries.len()
        })?;
    }
    Ok(edited)
}

/// Edit a top-level list of strings. When the edit makes no change, leave the document as it is.
fn edit_list(
    document: &mut DocumentMut,
    key: &str,
    edit: impl FnOnce(&mut Array) -> bool,
) -> Result<bool, ConfigError> {
    let not_a_list = || ConfigError(format!("{key} in config.toml is not a list"));
    let mut array = match document.get(key) {
        Some(item) => item.as_array().ok_or_else(not_a_list)?.clone(),
        None => Array::new(),
    };
    if !edit(&mut array) {
        return Ok(false);
    }
    match document.get_mut(key) {
        Some(item) => *item.as_array_mut().ok_or_else(not_a_list)? = array,
        None => {
            document.insert(key, Item::Value(Value::Array(array)));
        }
    }
    Ok(true)
}

fn entry_is(value: &Value, wanted: &str) -> bool {
    value
        .as_str()
        .is_some_and(|entry| app_ids_match(entry, wanted))
}

/// Append `entry` unless the list has it already, by [`app_ids_match`]: the one rule for app
/// IDs and Dictionary words alike.
fn add_entry(entries: &mut Array, entry: String) -> bool {
    if entries.iter().any(|existing| entry_is(existing, &entry)) {
        return false;
    }
    entries.push(entry);
    true
}

/// Remove every entry equal to one of `wanted`, ignoring case.
fn remove_entries(entries: &mut Array, wanted: &[String]) -> bool {
    let before = entries.len();
    entries.retain(|entry| !wanted.iter().any(|wanted| entry_is(entry, wanted.trim())));
    // Removing the first entry leaves the next one with the space that followed a comma.
    if let Some(first) = entries.get_mut(0)
        && first.decor().prefix().and_then(|prefix| prefix.as_str()) == Some(" ")
    {
        first.decor_mut().set_prefix("");
    }
    entries.len() != before
}

/// Flip `[general] sounds` in the file, as `gram mute` does. Returns whether sounds are now on.
/// The read and the write happen under one lock, so two flips at once end where they began.
/// The daemon's watcher applies the edit like any other.
pub fn toggle_sounds(path: &Path) -> Result<bool, ConfigError> {
    toggle(path, |config| config.sounds, SettingsChange::Sounds)
}

/// Flip `[always_on] enabled` in the file, the same way. Returns whether Always-on is now on.
pub fn toggle_always_on(path: &Path) -> Result<bool, ConfigError> {
    toggle(path, |config| config.always_on, SettingsChange::AlwaysOn)
}

fn toggle(
    path: &Path,
    current: impl FnOnce(&Config) -> bool,
    change: impl FnOnce(bool) -> SettingsChange,
) -> Result<bool, ConfigError> {
    let _lock = lock_folder(path)?;
    let on = !current(&load(path)?);
    save_locked(path, change(on))?;
    Ok(on)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// The config in force changed. Sent once at the start, too.
    Changed(Box<Config>),
    /// The file is not valid; the previous config stays in force. Sent once per bad content.
    Invalid(ConfigError),
    /// The file is valid again. Settings outside the core may differ.
    Restored,
}

// The watcher returns one event directly to its caller. Keep the config inline
// instead of allocating a box on each edit to shrink the SnapshotOnly case.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchUpdate {
    /// Core settings changed, failed validation, or became valid again.
    Update(Update),
    /// Settings outside the core changed, such as a Provider or the Blocklist upgrade note.
    SnapshotOnly,
}

/// Notices edits to the file by comparing its content, so editors that replace the file work.
pub struct ConfigWatcher {
    path: PathBuf,
    seen: Option<Result<Option<String>, ConfigError>>,
    in_force: ValidatedConfig,
    invalid: bool,
    hotkey_policy: HotkeyPolicy,
}

impl ConfigWatcher {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            seen: None,
            in_force: ValidatedConfig::default(),
            invalid: false,
            hotkey_policy: hotkey_policy(),
        }
    }

    /// Check shortcuts against the running platform's rules.
    pub fn with_hotkey_policy(mut self, policy: HotkeyPolicy) -> Self {
        self.hotkey_policy = policy;
        self
    }

    pub fn current(&self) -> &ValidatedConfig {
        &self.in_force
    }

    pub fn poll(&mut self) -> Option<Update> {
        match self.poll_snapshot()? {
            WatchUpdate::Update(update) => Some(update),
            WatchUpdate::SnapshotOnly => None,
        }
    }

    pub fn poll_snapshot(&mut self) -> Option<WatchUpdate> {
        let mut content = read(&self.path);
        if self.seen.as_ref() == Some(&content) {
            return None;
        }
        let parse_current = |content: &Result<Option<String>, ConfigError>| match content {
            Ok(Some(text)) => parse_snapshot_with(text, &self.hotkey_policy),
            Ok(None) => Ok(ValidatedConfig::default()),
            Err(error) => Err(error.clone()),
        };
        let mut parsed = parse_current(&content);
        // A hand-written opt-in needs a persistent ID too. Recheck under
        // the same lock as Settings so a concurrent opt-out always wins.
        if parsed
            .as_ref()
            .is_ok_and(|s| s.core.telemetry.enabled && s.core.telemetry.install_id.is_none())
        {
            parsed = (|| {
                let _lock = lock_folder(&self.path)?;
                if read(&self.path) == content {
                    save_locked(&self.path, SettingsChange::ResetTelemetryId)?;
                }
                content = read(&self.path);
                parse_current(&content)
            })();
        }
        let first = self.seen.replace(content).is_none();
        let was_invalid = std::mem::replace(&mut self.invalid, parsed.is_err());
        match parsed {
            Ok(snapshot) if !first && self.in_force == snapshot => {
                was_invalid.then_some(WatchUpdate::Update(Update::Restored))
            }
            Ok(snapshot) => {
                let core_changed = first || self.in_force.core != snapshot.core;
                self.in_force = snapshot;
                if core_changed {
                    Some(WatchUpdate::Update(Update::Changed(Box::new(
                        self.in_force.core.clone(),
                    ))))
                } else if was_invalid {
                    Some(WatchUpdate::Update(Update::Restored))
                } else {
                    Some(WatchUpdate::SnapshotOnly)
                }
            }
            Err(error) => Some(WatchUpdate::Update(Update::Invalid(error))),
        }
    }
}

/// Wakes whenever something may have changed the file, without polling.
///
/// The folder is watched, not the file, so an editor that saves by replacing the file is seen.
/// On Linux a wake follows a finished write or rename, so half a file is never read. On macOS
/// it follows a short quiet spell, so a writer that pauses longer can be read half way; its
/// next write wakes the reader again. A wake does not say what changed: pass it to
/// [`ConfigWatcher::poll`], which compares content. One wake comes first, to read the file as
/// it is now.
pub fn file_events(path: &Path) -> mpsc::UnboundedReceiver<()> {
    let (wakes, receiver) = mpsc::unbounded();
    let _ = wakes.unbounded_send(());
    let folder = path.parent().unwrap_or(Path::new(".")).to_owned();
    let name = path.file_name().map(OsString::from);
    // If the thread cannot start, the first wake still loads the file once.
    let _ = std::thread::Builder::new()
        .name("config-watch".into())
        .spawn(move || watch_folder(&folder, name.as_deref(), &wakes));
    receiver
}
