use std::{path::PathBuf, sync::Arc, time::Duration};

use futures::{StreamExt, stream};
use gram_core::{
    CorrectionEngine, DownloadOffer, DownloadProgress, DownloadStream, RewriteError, RewriteStream,
    Rewriter, Tone,
    logline::{DiagnosticLog, Flow, ProviderId},
};
#[cfg(not(feature = "local-only"))]
use gram_shell::RewriteChoice;
#[cfg(not(feature = "local-only"))]
use reqwest::Client;
use tokio::sync::watch;

use super::{
    ProviderStart,
    local::{DownloadSnapshot, LocalProvider},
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
    local: Option<LocalProvider<SystemClock>>,
}

enum Chosen {
    /// `idle` is how long the local model may sit unused before it unloads.
    Local { idle: Option<Duration> },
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
        Self::with_source(ConfigSource::Shared(snapshot), local)
    }

    fn with_source(source: ConfigSource, local: Option<LocalProvider<SystemClock>>) -> Self {
        Self {
            inner: Arc::new(Inner {
                source,
                #[cfg(not(feature = "local-only"))]
                client: client(DEADLINE),
                local,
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
            idle: Self::idle_duration(rewrite.idle_minutes),
        }
    }

    fn request(&self, text: String, tone: Tone) -> Result<RewriteStream<'_>, RewriteError> {
        let rewrite = self.snapshot()?.rewrite;
        let prompt = super::completion::instructions(tone);
        self.request_with(rewrite, text, prompt, Flow::Rewrite, None)
    }

    fn request_with(
        &self,
        rewrite: RewriteFields,
        text: String,
        prompt: String,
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
            Chosen::Local { idle } => {
                let local = self
                    .inner
                    .local
                    .as_ref()
                    .filter(|local| local.assets().installed())
                    .ok_or(RewriteError::Unavailable)?;
                local.complete_with_limit(idle, text, prompt, output_limit, start)
            }
            #[cfg(not(feature = "local-only"))]
            Chosen::Remote(provider, rewrite) => {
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
        let idle = self
            .snapshot()
            .map(|snap| Self::idle_duration(snap.rewrite.idle_minutes))
            .unwrap_or(Some(super::local::DEFAULT_IDLE));
        self.local_correction(idle, Flow::Fix, text, prompt)
    }

    /// Run a completion against whichever Provider is chosen in Settings → Advanced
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
        let request = match engine {
            CorrectionEngine::LocalLlm => {
                let idle = Self::idle_duration(rewrite.idle_minutes);
                return self.local_correction(idle, flow, text, prompt);
            }
            #[cfg(feature = "local-only")]
            CorrectionEngine::Provider => {
                let idle = Self::idle_duration(rewrite.idle_minutes);
                return self.local_correction(idle, flow, text, prompt);
            }
            #[cfg(not(feature = "local-only"))]
            CorrectionEngine::Provider => {
                self.request_with(rewrite, text, prompt, flow, Some(engine))
            }
            // The fast engine is not a model gram can send a prompt to.
            CorrectionEngine::Fast => Err(RewriteError::Unavailable),
            #[cfg(feature = "hex-spike")]
            CorrectionEngine::Hex => Err(RewriteError::Unavailable),
        };
        request.unwrap_or_else(|error| stream::iter([Err(error)]).boxed())
    }

    fn local_correction(
        &self,
        idle: Option<Duration>,
        flow: Flow,
        text: String,
        prompt: String,
    ) -> RewriteStream<'_> {
        let Some(local) = self
            .inner
            .local
            .as_ref()
            .filter(|local| local.assets().installed())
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
        local.complete_with_limit(idle, text, prompt, Some(limit), start)
    }

    /// The local provider, when the settings choose it.
    fn local(&self) -> Option<(&LocalProvider<SystemClock>, Option<Duration>)> {
        match (self.chosen(), &self.inner.local) {
            (Ok(Chosen::Local { idle }), Some(local)) => Some((local, idle)),
            _ => None,
        }
    }

    /// The file the local model runs from. Its folder names the pinned revision.
    pub fn local_model(&self) -> Option<PathBuf> {
        let local = self.inner.local.as_ref()?;
        Some(local.assets().model_path().to_owned())
    }

    /// Whether the local files are ready, and how many bytes they take.
    pub fn local_status(&self) -> (bool, u64) {
        match &self.inner.local {
            Some(local) => (local.assets().installed(), local.on_disk()),
            None => (false, 0),
        }
    }

    /// Stop the local server and delete its files.
    pub fn delete_local_model(&self) -> Result<(), String> {
        match &self.inner.local {
            Some(local) => local
                .delete()
                .map_err(|_| "The local model could not be deleted".into()),
            None => Ok(()),
        }
    }

    /// Start downloading the local model in the background (works regardless of which Rewrite
    /// provider is currently selected, so `Local LLM` Corrections can download it directly).
    pub fn start_local_download(&self) -> Result<(), String> {
        let Some(local) = &self.inner.local else {
            return Err("The local model directory is unavailable.".into());
        };
        local.start_download();
        Ok(())
    }

    /// Cancel any in-flight local model download.
    pub fn cancel_local_download(&self) {
        if let Some(local) = &self.inner.local {
            local.cancel_download();
        }
    }

    /// Stop any running local `llama-server` and cancel any download in flight.
    pub fn stop_local(&self) {
        if let Some(local) = &self.inner.local {
            local.cancel_download();
            local.supervisor().stop();
        }
    }

    /// Latest local model download snapshot for Settings.
    pub fn local_download_snapshot(&self) -> DownloadSnapshot {
        self.inner
            .local
            .as_ref()
            .map_or(DownloadSnapshot::Idle, LocalProvider::download_snapshot)
    }

    /// Subscribe to local model download progress and completion events.
    pub fn subscribe_local_download(&self) -> Option<watch::Receiver<DownloadSnapshot>> {
        self.inner
            .local
            .as_ref()
            .map(LocalProvider::subscribe_download)
    }

    /// Load the local model now, as gram starts at login, when it is downloaded and chosen
    /// for either Rewrite or Corrections. A failure shows up as `Unavailable` on the next
    /// request, so it is not reported here.
    pub async fn warm_up(&self) {
        let wants_local = self.snapshot().ok().is_some_and(|snap| {
            matches!(Self::choose(snap.rewrite), Chosen::Local { .. })
                || snap.core.correction_engine == CorrectionEngine::LocalLlm
        });
        if wants_local && let Some(local) = &self.inner.local {
            let idle = self
                .snapshot()
                .ok()
                .map(|snap| Self::idle_duration(snap.rewrite.idle_minutes))
                .unwrap_or(Some(super::local::DEFAULT_IDLE));
            let _ = local.warm_up(idle).await;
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
    fn download_offer(&self) -> Option<DownloadOffer> {
        self.local()?.0.download_offer()
    }

    fn download(&self) -> DownloadStream<'_> {
        match self.local() {
            Some((local, _)) => local.download(),
            None => stream::empty().boxed(),
        }
    }

    fn download_progress(&self) -> Option<DownloadProgress> {
        self.local()?.0.download_progress()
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
            Ok(Chosen::Local { idle }) => idle,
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
