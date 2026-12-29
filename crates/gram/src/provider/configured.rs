use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use futures::{StreamExt, stream};
use gram_core::{
    CorrectionEngine, DownloadOffer, DownloadProgress, DownloadStream, LocalModelTier,
    RewriteError, RewriteStream, Rewriter, Tone, Trigger,
    logline::{DiagnosticLog, Flow, ProviderId},
};
#[cfg(not(feature = "local-only"))]
use gram_shell::RewriteChoice;
#[cfg(not(feature = "local-only"))]
use reqwest::Client;
use tokio::sync::watch;

use super::{
    ProviderStart,
    completion::Prompt,
    local::{DownloadSnapshot, LocalAssets, LocalProvider},
};
use crate::{
    SystemClock,
    config::{self, RewriteFields, SharedConfig},
};
#[cfg(not(feature = "local-only"))]
use {
    super::{OpenAiCompatible, anthropic::Anthropic, completion::client, opencode::OpenCode},
    futures::TryStreamExt,
    gram_core::platform::PlatformError,
    std::env,
};

#[cfg(not(feature = "local-only"))]
const DEADLINE: Duration = Duration::from_secs(30);

/// Allow roughly twice the expected English output, with room for short passages. A model
/// can spend a whole token on one digit, so a digit counts as two bytes.
fn correction_token_limit(text: &str) -> usize {
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    64 + (text.len() + digits).div_ceil(2)
}

/// Room for a remote model to think before it answers. Anthropic and OpenAI count thinking
/// against the request's token cap, and some models cannot turn it off.
#[cfg(not(feature = "local-only"))]
const REASONING_HEADROOM: usize = 8_192;

#[cfg(not(feature = "local-only"))]
type Keys = Arc<dyn Fn(&str) -> Result<Option<String>, PlatformError> + Send + Sync>;

/// Reads the chosen Provider and model from the validated config snapshot for each new request.
/// With no `[rewrite]` settings, the local Provider is the choice.
#[derive(Clone)]
pub struct ConfiguredRewriter {
    inner: Arc<Inner>,
    /// Looks up an API key by environment variable name.
    #[cfg(not(feature = "local-only"))]
    keys: Keys,
    #[cfg(not(feature = "local-only"))]
    opencode_service: Option<PathBuf>,
    log: DiagnosticLog,
}

enum ConfigSource {
    File(Option<PathBuf>),
    Shared(SharedConfig),
}

struct Inner {
    source: ConfigSource,
    #[cfg(not(feature = "local-only"))]
    client: Result<Client, RewriteError>,
    local: Option<Mutex<LocalProvider<SystemClock>>>,
}

enum Chosen {
    /// `idle` is how long the local model may sit unused before it unloads.
    Local {
        tier: LocalModelTier,
        idle: Option<Duration>,
    },
    #[cfg(not(feature = "local-only"))]
    Remote(RewriteChoice, RewriteFields),
}

impl ConfiguredRewriter {
    pub fn new(path: Option<PathBuf>, local: Option<LocalProvider<SystemClock>>) -> Self {
        Self::with_source(ConfigSource::File(path), local)
    }

    pub fn from_snapshot(
        snapshot: SharedConfig,
        local: Option<LocalProvider<SystemClock>>,
    ) -> Self {
        let rewriter = Self::with_source(ConfigSource::Shared(snapshot.clone()), local);
        // Stop the previous model immediately on publication, even if the new one is missing
        // or a remote provider delays the next Settings refresh.
        let weak = Arc::downgrade(&rewriter.inner);
        snapshot.on_change(move || {
            if let Some(inner) = weak.upgrade()
                && let Some(local) = &inner.local
                && let ConfigSource::Shared(shared) = &inner.source
            {
                let mut local = local.lock().unwrap();
                let snap = shared.get();
                local.select(snap.rewrite.local_model, snap.core.speculative_decoding);
                local
                    .supervisor()
                    .set_idle(Self::idle_duration(snap.rewrite.idle_minutes));
            }
        });
        rewriter
    }

    fn with_source(source: ConfigSource, local: Option<LocalProvider<SystemClock>>) -> Self {
        Self {
            inner: Arc::new(Inner {
                source,
                #[cfg(not(feature = "local-only"))]
                client: client(DEADLINE),
                local: local.map(Mutex::new),
            }),
            #[cfg(not(feature = "local-only"))]
            keys: Arc::new(|variable| Ok(env::var(variable).ok())),
            #[cfg(not(feature = "local-only"))]
            opencode_service: OpenCode::default_service_path(),
            log: DiagnosticLog::default(),
        }
    }

    pub fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }

    /// Reads API keys from `keys` instead of the environment.
    #[cfg(not(feature = "local-only"))]
    pub fn with_keys(
        mut self,
        keys: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.keys = Arc::new(move |variable| Ok(keys(variable)));
        self
    }

    /// Reads keys through a fallible storage lookup.
    #[cfg(not(feature = "local-only"))]
    pub fn with_key_lookup(
        mut self,
        keys: impl Fn(&str) -> Result<Option<String>, PlatformError> + Send + Sync + 'static,
    ) -> Self {
        self.keys = Arc::new(keys);
        self
    }

    /// Finds OpenCode through this file instead of its default place.
    #[cfg(not(feature = "local-only"))]
    pub fn with_opencode_service(mut self, path: PathBuf) -> Self {
        self.opencode_service = Some(path);
        self
    }

    /// Return the key and whether a locked keyring prevented an optional lookup.
    #[cfg(not(feature = "local-only"))]
    fn key(&self, variable: &str, required: bool) -> Result<(Option<String>, bool), RewriteError> {
        match (self.keys)(variable) {
            Ok(Some(key)) if !key.trim().is_empty() => Ok((Some(key), false)),
            Ok(_) if !required => Ok((None, false)),
            Ok(_) => Err(RewriteError::Auth),
            Err(PlatformError::KeyringLocked) if !required => Ok((None, true)),
            Err(PlatformError::KeyringUnavailable | PlatformError::Unavailable) if !required => {
                Ok((None, false))
            }
            Err(error) => Err(RewriteError::KeyStore(error)),
        }
    }

    fn idle_duration(minutes: u64) -> Option<Duration> {
        match minutes {
            0 => None,
            minutes => Some(Duration::from_secs(minutes.saturating_mul(60))),
        }
    }

    fn snapshot(&self) -> Result<config::ValidatedConfig, RewriteError> {
        match &self.inner.source {
            ConfigSource::Shared(shared) => Ok(shared.get()),
            ConfigSource::File(path) => {
                let path = path.as_ref().ok_or(RewriteError::Unavailable)?;
                config::load_snapshot(path).map_err(|_| RewriteError::Unavailable)
            }
        }
    }

    fn chosen(&self) -> Result<Chosen, RewriteError> {
        Ok(Self::choose(self.snapshot()?.rewrite))
    }

    fn choose(rewrite: RewriteFields) -> Chosen {
        #[cfg(not(feature = "local-only"))]
        if rewrite.provider != RewriteChoice::Local {
            return Chosen::Remote(rewrite.provider, rewrite);
        }
        Chosen::Local {
            tier: rewrite.local_model,
            idle: Self::idle_duration(rewrite.idle_minutes),
        }
    }

    fn request(&self, text: String, tone: Tone) -> Result<RewriteStream<'_>, RewriteError> {
        let rewrite = self.snapshot()?.rewrite;
        let prompt = Prompt::Rewrite(tone);
        self.request_with(rewrite, text, prompt, Flow::Rewrite, None)
    }

    fn request_with(
        &self,
        rewrite: RewriteFields,
        text: String,
        prompt: Prompt,
        flow: Flow,
        engine: Option<CorrectionEngine>,
    ) -> Result<RewriteStream<'_>, RewriteError> {
        let chosen = Self::choose(rewrite);
        let start = Some(ProviderStart {
            log: self.log.clone(),
            flow,
            engine,
            provider: match &chosen {
                Chosen::Local { .. } => ProviderId::Local,
                #[cfg(not(feature = "local-only"))]
                Chosen::Remote(provider, _) => log_id(*provider),
            },
        });
        let output_limit = engine.map(|_| correction_token_limit(&text));
        let stream = match chosen {
            Chosen::Local { tier, idle } => {
                let local = self
                    .selected_local()
                    .filter(|local| local.assets().tier() == tier)
                    .ok_or(RewriteError::Unavailable)?;
                local.complete_with_limit(idle, text, prompt, output_limit, start)
            }
            #[cfg(not(feature = "local-only"))]
            Chosen::Remote(provider, rewrite) => {
                let prompt = match prompt {
                    Prompt::Rewrite(tone) => super::completion::instructions(tone),
                    Prompt::Custom(prompt) => prompt,
                };
                let output_limit = output_limit.map(|limit| limit + REASONING_HEADROOM);
                let client = self.inner.client.clone()?;
                // OpenCode may leave the model out to use its own default.
                let model = rewrite.model;
                if let Some((default_endpoint, variable, key_required)) = defaults(provider) {
                    let (key, keyring_locked) = self.key(variable, key_required)?;
                    let endpoint = if rewrite.endpoint.is_empty() {
                        default_endpoint
                    } else {
                        &rewrite.endpoint
                    };
                    if provider == RewriteChoice::Anthropic {
                        let key = key.ok_or(RewriteError::Auth)?;
                        Anthropic::with_client(client, endpoint, &model, &key)?
                            .request_with_instructions(text, prompt, output_limit, start)
                    } else {
                        let mut openai = OpenAiCompatible::with_client(
                            client,
                            endpoint,
                            &model,
                            key.as_deref(),
                        )?;
                        if engine.is_some()
                            && matches!(provider, RewriteChoice::Ollama | RewriteChoice::LlamaCpp)
                        {
                            openai = openai.greedy();
                        }
                        let limit_field = if provider == RewriteChoice::OpenAi {
                            "max_completion_tokens"
                        } else {
                            "max_tokens"
                        };
                        let completion = openai.request_with_instructions(
                            text,
                            prompt,
                            output_limit.map(|limit| (limit_field, limit)),
                            start,
                        );
                        // The server might accept the request without a key. Give an unlock
                        // hint only if it actually rejects authentication.
                        if keyring_locked {
                            completion
                                .map_err(|error| match error {
                                    RewriteError::Auth => {
                                        RewriteError::KeyStore(PlatformError::KeyringLocked)
                                    }
                                    error => error,
                                })
                                .boxed()
                        } else {
                            completion
                        }
                    }
                } else {
                    // The stateless OpenCode API accepts a prompt and a model, with no token cap.
                    let service = self
                        .opencode_service
                        .as_deref()
                        .ok_or(RewriteError::Unavailable)?;
                    OpenCode::with_client(client, service, &model)?
                        .request_with_instructions(text, prompt, start)
                }
            }
        };
        Ok(stream)
    }

    /// Run a greedy completion against the local `llama-server` regardless of the chosen Rewrite
    /// provider (used by the `Local LLM` Correction tier).
    pub fn complete_local(&self, text: String, prompt: String) -> RewriteStream<'_> {
        match self.snapshot() {
            Ok(snap) => self.local_correction(&snap.rewrite, Flow::Fix, text, prompt),
            Err(error) => stream::iter([Err(error)]).boxed(),
        }
    }

    /// Run a completion against whichever Provider is chosen in Settings → Models
    /// (used by the `Rewrite provider` Correction tier). Sets greedy decoding (`temperature: 0.0`)
    /// on local servers (`Local`, `Ollama`, `llama.cpp`) and omits `temperature` on remote APIs
    /// so models that reject `temperature: 0` (such as OpenAI reasoning models) keep working.
    pub fn complete_configured(&self, text: String, prompt: String) -> RewriteStream<'_> {
        match self.snapshot() {
            Ok(snap) => self.correction(
                CorrectionEngine::Provider,
                snap.rewrite,
                Flow::Fix,
                text,
                prompt,
            ),
            Err(error) => stream::iter([Err(error)]).boxed(),
        }
    }

    /// A Correction on an LLM `engine`, answered by the Rewrite settings the caller read, so
    /// that a settings change cannot move the request to another Provider.
    pub fn correction(
        &self,
        engine: CorrectionEngine,
        rewrite: RewriteFields,
        flow: Flow,
        text: String,
        prompt: String,
    ) -> RewriteStream<'_> {
        match engine {
            CorrectionEngine::LocalLlm => self.local_correction(&rewrite, flow, text, prompt),
            #[cfg(feature = "local-only")]
            CorrectionEngine::Provider => self.local_correction(&rewrite, flow, text, prompt),
            #[cfg(not(feature = "local-only"))]
            CorrectionEngine::Provider => self
                .request_with(rewrite, text, Prompt::Custom(prompt), flow, Some(engine))
                .unwrap_or_else(|error| stream::iter([Err(error)]).boxed()),
        }
    }

    fn local_correction(
        &self,
        rewrite: &RewriteFields,
        flow: Flow,
        text: String,
        prompt: String,
    ) -> RewriteStream<'_> {
        let Some(local) = self
            .selected_local()
            .filter(|local| local.assets().tier() == rewrite.local_model)
        else {
            return stream::iter([Err(RewriteError::Unavailable)]).boxed();
        };
        let start = Some(ProviderStart {
            log: self.log.clone(),
            flow,
            engine: Some(CorrectionEngine::LocalLlm),
            provider: ProviderId::Local,
        });
        let limit = correction_token_limit(&text);
        local.complete_with_limit(
            Self::idle_duration(rewrite.idle_minutes),
            text,
            Prompt::Custom(prompt),
            Some(limit),
            start,
        )
    }

    /// Serialize tier selection with capturing a server epoch or starting a download.
    /// Never keep the lock across verification, launch or network I/O.
    fn selected_local(&self) -> Option<MutexGuard<'_, LocalProvider<SystemClock>>> {
        let mut local = self.inner.local.as_ref()?.lock().unwrap();
        let snap = self.snapshot().ok()?;
        local
            .select(snap.rewrite.local_model, snap.core.speculative_decoding)
            .then_some(local)
    }

    fn local(&self, trigger: Trigger) -> Option<MutexGuard<'_, LocalProvider<SystemClock>>> {
        if trigger != Trigger::Rewrite
            && self.snapshot().ok()?.core.correction_engine == CorrectionEngine::LocalLlm
        {
            return self.selected_local();
        }
        match self.chosen().ok()? {
            Chosen::Local { tier, .. } => self
                .selected_local()
                .filter(|local| local.assets().tier() == tier),
            #[cfg(not(feature = "local-only"))]
            Chosen::Remote(..) => None,
        }
    }

    /// The file the local model runs from. Its folder names the pinned revision.
    pub fn local_model(&self) -> Option<PathBuf> {
        Some(self.selected_local()?.assets().model_path().to_owned())
    }

    /// Whether the selected tier is ready, and bytes used by the entire catalog.
    pub fn local_status(&self) -> (bool, u64) {
        self.selected_local().map_or((false, 0), |local| {
            (local.assets().installed(), local.on_disk())
        })
    }

    /// Capture the files and transfer together so a late progress notification cannot
    /// label the newly selected tier with the previous tier's download.
    pub(crate) fn local_files(&self) -> Option<(LocalAssets, DownloadSnapshot)> {
        let local = self.selected_local()?;
        Some((local.assets().clone(), local.download_snapshot()))
    }

    /// Stop the local server and delete all catalog files and the shared runtime.
    pub fn delete_local_model(&self) -> Result<(), String> {
        if let Some(local) = &self.inner.local {
            local
                .lock()
                .unwrap()
                .delete()
                .map_err(|_| "The local models could not be deleted".to_owned())?;
        }
        Ok(())
    }

    /// Consent applies only to the tier shown in Settings, including for Local LLM Corrections
    /// with a remote Rewrite provider.
    pub fn start_local_download(&self, tier: LocalModelTier) -> Result<(), String> {
        let local = self
            .selected_local()
            .ok_or("The local model directory is unavailable.")?;
        if local.assets().tier() != tier {
            return Err("The selected model changed. Choose Download model again.".into());
        }
        local.start_download();
        Ok(())
    }

    pub fn cancel_local_download(&self) {
        if let Some(local) = &self.inner.local {
            local.lock().unwrap().cancel_download();
        }
    }

    /// Stop any running local `llama-server` and cancel any download in flight.
    pub fn stop_local(&self) {
        if let Some(local) = &self.inner.local {
            let local = local.lock().unwrap();
            local.cancel_download();
            local.supervisor().stop();
        }
    }

    pub fn local_download_snapshot(&self) -> DownloadSnapshot {
        self.selected_local()
            .map_or(DownloadSnapshot::Idle, |local| local.download_snapshot())
    }

    pub fn subscribe_local_download(&self) -> Option<watch::Receiver<DownloadSnapshot>> {
        Some(
            self.inner
                .local
                .as_ref()?
                .lock()
                .unwrap()
                .subscribe_download(),
        )
    }

    /// Background load on startup or when the user turns on the experiment.
    pub async fn warm_up(&self) {
        if let Ok(snap) = self.snapshot()
            && snap.core.warm_up_on_startup
        {
            self.load_installed_model(snap).await;
        }
    }

    /// A completed, user-approved download can still load the model immediately.
    pub async fn warm_up_after_download(&self) {
        if let Ok(snap) = self.snapshot() {
            self.load_installed_model(snap).await;
        }
    }

    async fn load_installed_model(&self, snap: config::ValidatedConfig) {
        let tier = snap.rewrite.local_model;
        let idle = Self::idle_duration(snap.rewrite.idle_minutes);
        if matches!(Self::choose(snap.rewrite), Chosen::Local { .. })
            || snap.core.correction_engine == CorrectionEngine::LocalLlm
        {
            let warm = self
                .selected_local()
                .filter(|local| local.assets().tier() == tier)
                .map(|local| local.warm_up(idle));
            if let Some(warm) = warm {
                let _ = warm.await;
            }
        }
    }
}

impl Rewriter for ConfiguredRewriter {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        match self.request(text, tone) {
            Ok(stream) => stream,
            Err(error) => stream::iter([Err(error)]).boxed(),
        }
    }

    /// Only the local Provider downloads anything, and only when the settings choose it.
    fn download_offer(&self, trigger: Trigger) -> Option<DownloadOffer> {
        self.local(trigger)?.download_offer()
    }

    fn download(&self, trigger: Trigger, offer: &DownloadOffer) -> DownloadStream<'_> {
        match self.local(trigger) {
            Some(local) if local.download_offer().as_ref() == Some(offer) => local.download(),
            _ => stream::iter([Err(gram_core::DownloadError::Cancelled)]).boxed(),
        }
    }

    fn download_progress(&self) -> Option<DownloadProgress> {
        self.selected_local()?.download_progress()
    }

    fn cancel_download(&self) {
        self.cancel_local_download();
    }
}

#[cfg(not(feature = "local-only"))]
fn log_id(provider: RewriteChoice) -> ProviderId {
    match provider {
        RewriteChoice::Local => ProviderId::Local,
        RewriteChoice::OpenAi => ProviderId::OpenAi,
        RewriteChoice::Google => ProviderId::Google,
        RewriteChoice::OpenRouter => ProviderId::OpenRouter,
        RewriteChoice::Ollama => ProviderId::Ollama,
        RewriteChoice::LlamaCpp => ProviderId::LlamaCpp,
        RewriteChoice::Anthropic => ProviderId::Anthropic,
        RewriteChoice::OpenCode => ProviderId::OpenCode,
    }
}

/// The default endpoint, the key's variable, and whether a key is needed.
/// `None` for a Provider found on this machine rather than by endpoint.
#[cfg(not(feature = "local-only"))]
fn defaults(provider: RewriteChoice) -> Option<(&'static str, &'static str, bool)> {
    Some(match provider {
        // Never used: the local Provider has no endpoint or key.
        RewriteChoice::Local => ("", "", false),
        RewriteChoice::OpenAi => ("https://api.openai.com/v1", "GRAM_OPENAI_API_KEY", true),
        RewriteChoice::Google => (
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "GRAM_GOOGLE_API_KEY",
            true,
        ),
        RewriteChoice::OpenRouter => (
            "https://openrouter.ai/api/v1",
            "GRAM_OPENROUTER_API_KEY",
            true,
        ),
        RewriteChoice::Ollama => ("http://127.0.0.1:11434/v1", "GRAM_OLLAMA_API_KEY", false),
        RewriteChoice::LlamaCpp => ("http://127.0.0.1:8080/v1", "GRAM_LLAMA_CPP_API_KEY", false),
        RewriteChoice::Anthropic => (
            "https://api.anthropic.com/v1",
            "GRAM_ANTHROPIC_API_KEY",
            true,
        ),
        RewriteChoice::OpenCode => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn idle(config: &str) -> Option<Duration> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, config).unwrap();
        match ConfiguredRewriter::new(Some(path), None).chosen() {
            Ok(Chosen::Local { idle, .. }) => idle,
            _ => panic!("expected the local Provider"),
        }
    }

    #[test]
    fn the_local_model_unloads_after_fifteen_minutes_unless_configured() {
        assert_eq!(idle(""), Some(Duration::from_secs(15 * 60)));
        assert_eq!(
            idle("[rewrite]\nidle_minutes = 2\n"),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            idle("[rewrite]\nprovider = \"local\"\nidle_minutes = 0\n"),
            None
        );
    }
}
