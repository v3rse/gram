//! The Rewrite settings page: which Provider is chosen, and where its key lives.
//!
//! A key from the environment wins. Otherwise the key is in the system keyring, or in
//! the file fallback when no keyring is available. `config.toml` never holds a key.

use std::{
    collections::HashMap,
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

use gram_core::{
    ApiKeys, DownloadError, KEYRING_STORED, KeyedProvider, PlatformAdapter, platform::PlatformError,
};
use gram_shell::{
    LocalDownloadState, RewriteChoice, RewriteView, SettingsChange, SettingsInfo, publish_settings,
};

use crate::{
    config::{self, RewriteFields, SharedConfig, ValidatedConfig},
    provider::{ConfiguredRewriter, local::DownloadSnapshot},
};

/// Keys already read for a Rewrite. A lookup reads the keyring or the file the first
/// time that provider is needed, and only remembers a key it found. A miss is tried
/// again on the next Rewrite, so a locked keyring at login does not stick.
#[derive(Clone, Default)]
pub struct KeyCache {
    keys: Arc<Mutex<HashMap<KeyedProvider, String>>>,
}

impl KeyCache {
    pub fn remember(&self, provider: KeyedProvider, key: String) {
        self.keys.lock().unwrap().insert(provider, key);
    }

    /// A lookup for [`ConfiguredRewriter`]. `env` returns the variable's value, if set.
    /// The keyring is not touched until a Rewrite asks for a provider that takes a key.
    pub fn lookup<P, F>(
        &self,
        platform: P,
        env: F,
    ) -> impl Fn(&str) -> Result<Option<String>, PlatformError> + Send + Sync + 'static
    where
        P: PlatformAdapter + Clone + Send + Sync + 'static,
        F: Fn(&str) -> Option<String> + Send + Sync + 'static,
    {
        let keys = Arc::clone(&self.keys);
        move |variable| {
            let Some(provider) = KeyedProvider::from_env_var(variable) else {
                return Ok(None);
            };
            if let Some(from_env) = env(variable)
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
            {
                return Ok(Some(from_env.to_owned()));
            }
            if let Some(cached) = keys.lock().unwrap().get(&provider).cloned() {
                return Ok(Some(cached));
            }
            let platform = platform.clone();
            let found =
                wait(async move { ApiKeys::new(platform).stored_for_rewrite(provider).await })?;
            if let Some(key) = found.clone() {
                keys.lock().unwrap().insert(provider, key);
            }
            Ok(found)
        }
    }
}

/// Run a key read from the synchronous Rewrite path. The daemon's runtime is
/// multi-threaded, so the read stays on that runtime. Tests without one get a
/// short-lived runtime; the fake adapter does not need the caller's reactor.
fn wait<T: Send>(future: impl Future<Output = T> + Send) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(future))
        }
        _ => std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("key lookup runtime")
                        .block_on(future)
                })
                .join()
                .expect("key lookup")
        }),
    }
}

fn keyed(choice: RewriteChoice) -> Option<KeyedProvider> {
    Some(match choice {
        RewriteChoice::OpenAi => KeyedProvider::OpenAi,
        RewriteChoice::Google => KeyedProvider::Google,
        RewriteChoice::OpenRouter => KeyedProvider::OpenRouter,
        RewriteChoice::Ollama => KeyedProvider::Ollama,
        RewriteChoice::LlamaCpp => KeyedProvider::LlamaCpp,
        RewriteChoice::Anthropic => KeyedProvider::Anthropic,
        RewriteChoice::Local | RewriteChoice::OpenCode => return None,
    })
}

/// Convert the local download hub's snapshot into the Settings UI state.
pub fn download_state(snapshot: DownloadSnapshot) -> LocalDownloadState {
    match snapshot {
        DownloadSnapshot::Idle | DownloadSnapshot::Done => LocalDownloadState::Idle,
        DownloadSnapshot::Running(progress) => LocalDownloadState::Downloading {
            done: progress.done,
            total: progress.total,
        },
        DownloadSnapshot::Failed(error) => match error {
            DownloadError::Cancelled => LocalDownloadState::Idle,
            DownloadError::Mismatch => {
                LocalDownloadState::Failed("Model download failed its SHA-256 check.".into())
            }
            DownloadError::Failed => LocalDownloadState::Failed(
                "Model download failed. Check your connection and try again.".into(),
            ),
        },
    }
}

/// What the Rewrite page shows. `env_set` reports whether that variable is set to a
/// non-empty value. It does not receive the value, and the view never contains a key.
/// A key store that cannot be read says so on the page; the Provider is still named.
pub async fn view<P: PlatformAdapter + Clone>(
    platform: &P,
    fields: &RewriteFields,
    installed: bool,
    bytes: u64,
    env_set: impl Fn(&str) -> bool,
) -> RewriteView {
    let mut shown = RewriteView {
        provider: fields.provider,
        endpoint: fields.endpoint.clone(),
        model: fields.model.clone(),
        idle_minutes: fields.idle_minutes,
        model_installed: installed,
        model_bytes: bytes,
        ..RewriteView::default()
    };
    let Some(provider) = keyed(fields.provider) else {
        return shown;
    };
    let report = match ApiKeys::new(platform.clone())
        .report(provider, env_set(provider.env_var()))
        .await
    {
        Ok(report) => report,
        // The error is a fixed line with no key or path in it.
        Err(error) => {
            shown.key_line = error.to_string();
            return shown;
        }
    };
    shown.key_read_only = report.read_only;
    shown.key_present = report.present;
    shown.keyring_available = report.read_only || report.keyring_available;
    shown.key_line = if report.read_only {
        String::new()
    } else if let Some(warning) = report.warning {
        warning.to_owned()
    } else {
        KEYRING_STORED.to_owned()
    };
    shown.key_note = report.note.unwrap_or("").to_owned();
    shown
}

/// Copy the destination in `config` into the page. Settings and the tray name the Always-on
/// destination from these fields, so they must match the config Corrections read.
pub fn disclose(info: &mut SettingsInfo, config: &ValidatedConfig) {
    info.config.correction_engine = config.core.correction_engine;
    let fields = &config.rewrite;
    let page = &mut info.rewrite;
    if page.provider != fields.provider {
        // The key lines described the previous Provider.
        page.key_present = false;
        page.key_read_only = false;
        page.key_line.clear();
        page.key_note.clear();
    }
    page.provider = fields.provider;
    page.endpoint.clone_from(&fields.endpoint);
    page.model.clone_from(&fields.model);
    page.idle_minutes = fields.idle_minutes;
}

/// Put `next` into force. This is the daemon's only write to `shared`, so the next request
/// and the name the user sees change together, without waiting for the key store.
pub fn put_in_force(view: &Mutex<SettingsInfo>, shared: &SharedConfig, next: ValidatedConfig) {
    let mut info = view.lock().unwrap();
    disclose(&mut info, &next);
    shared.set(next);
    publish_settings(info.clone());
}

/// Fill the Rewrite page from the config in force and the key store, and publish it.
/// The page never receives a key.
pub async fn refresh<P: PlatformAdapter + Clone>(
    view: &Mutex<SettingsInfo>,
    platform: &P,
    rewriter: &ConfiguredRewriter,
    shared: &SharedConfig,
    env_set: impl Fn(&str) -> bool,
) {
    let fields = shared.get().rewrite;
    let mut rewrite = self::view(platform, &fields, false, 0, env_set).await;
    let mut info = view.lock().unwrap();
    // The config moved on while the store answered. That change has its own refresh.
    if shared.get().rewrite != fields {
        return;
    }
    let (installed, bytes) = rewriter.local_status();
    rewrite.model_installed = installed;
    rewrite.model_bytes = bytes;
    rewrite.download = download_state(rewriter.local_download_snapshot());
    info.rewrite = rewrite;
    publish_settings(info.clone());
}

/// Apply one Settings change. An API key goes to the keyring or, with consent, the secrets file.
/// Everything else is one key in config.toml.
pub async fn apply<P: PlatformAdapter + Clone>(
    change: SettingsChange,
    config_path: &Path,
    platform: P,
    rewriter: &ConfiguredRewriter,
    cache: &KeyCache,
) -> Result<(), String> {
    match change {
        SettingsChange::StoreApiKey(provider, key) => {
            store_key(provider, &key, false, platform, cache).await
        }
        SettingsChange::StoreApiKeyInFile(provider, key) => {
            store_key(provider, &key, true, platform, cache).await
        }
        SettingsChange::DownloadLocalModel => rewriter.start_local_download(),
        SettingsChange::CancelLocalModelDownload => {
            rewriter.cancel_local_download();
            Ok(())
        }
        SettingsChange::DeleteLocalModel => rewriter.delete_local_model(),
        other => config::save(config_path, other).map_err(|error| error.to_string()),
    }
}

async fn store_key<P: PlatformAdapter>(
    provider: RewriteChoice,
    key: &str,
    allow_file: bool,
    platform: P,
    cache: &KeyCache,
) -> Result<(), String> {
    let Some(provider) = keyed(provider) else {
        return Err("This provider does not use an API key.".into());
    };
    let key = key.trim().to_owned();
    ApiKeys::new(platform)
        .store_with_file_consent(provider, &key, allow_file)
        .await
        .map_err(|error| error.to_string())?;
    cache.remember(provider, key);
    Ok(())
}
