use std::{env, path::PathBuf, sync::Arc, time::Duration};

use futures::{StreamExt, stream};
use gram_core::{
    DownloadOffer, DownloadStream, RewriteError, RewriteStream, Rewriter, Tone,
    logline::{DiagnosticLog, EventCode, Field, Flow, Level, Outcome, ProviderId},
};
use gram_shell::RewriteChoice;
use reqwest::Client;

use super::{
    anthropic::Anthropic,
    local::LocalProvider,
    openai::{OpenAiCompatible, client},
    opencode::OpenCode,
};
use crate::{
    SystemClock,
    config::{self, RewriteFields, SharedConfig},
};

const DEADLINE: Duration = Duration::from_secs(30);

type Keys = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Reads the chosen Provider and model from the validated config snapshot for each new request.
/// With no `[rewrite]` settings, the local Provider is the choice.
#[derive(Clone)]
pub struct ConfiguredRewriter {
    inner: Arc<Inner>,
    /// Looks up an API key by environment variable name.
    keys: Keys,
    opencode_service: Option<PathBuf>,
    log: DiagnosticLog,
}

enum ConfigSource {
    File(Option<PathBuf>),
    Shared(SharedConfig),
}

struct Inner {
    source: ConfigSource,
    client: Result<Client, RewriteError>,
    local: Option<LocalProvider<SystemClock>>,
}

enum Chosen {
    /// `idle` is how long the local model may sit unused before it unloads.
    Local {
        idle: Option<Duration>,
    },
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
                client: client(DEADLINE),
                local,
            }),
            keys: Arc::new(|variable| env::var(variable).ok()),
            opencode_service: OpenCode::default_service_path(),
            log: DiagnosticLog::default(),
        }
    }

    pub fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }

    /// Reads API keys from `keys` instead of the environment.
    pub fn with_keys(
        mut self,
        keys: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.keys = Arc::new(keys);
        self
    }

    /// Finds OpenCode through this file instead of its default place.
    pub fn with_opencode_service(mut self, path: PathBuf) -> Self {
        self.opencode_service = Some(path);
        self
    }

    fn key(&self, variable: &str, required: bool) -> Result<Option<String>, RewriteError> {
        match (self.keys)(variable) {
            Some(key) if !key.trim().is_empty() => Ok(Some(key)),
            _ if !required => Ok(None),
            _ => Err(RewriteError::Auth),
        }
    }

    fn chosen(&self) -> Result<Chosen, RewriteError> {
        let rewrite = match &self.inner.source {
            ConfigSource::Shared(shared) => shared.get().rewrite,
            ConfigSource::File(path) => {
                let path = path.as_ref().ok_or(RewriteError::Unavailable)?;
                config::load_snapshot(path)
                    .map_err(|_| RewriteError::Unavailable)?
                    .rewrite
            }
        };
        match rewrite.provider {
            RewriteChoice::Local => {
                // 0 means never unload.
                let idle = match rewrite.idle_minutes {
                    0 => None,
                    minutes => Some(Duration::from_secs(minutes.saturating_mul(60))),
                };
                Ok(Chosen::Local { idle })
            }
            provider => Ok(Chosen::Remote(provider, rewrite)),
        }
    }

    fn request(&self, text: String, tone: Tone) -> Result<RewriteStream<'_>, RewriteError> {
        let chosen = self.chosen()?;
        let provider_id = match &chosen {
            Chosen::Local { .. } => ProviderId::Local,
            Chosen::Remote(provider, _) => log_id(*provider),
        };
        let stream = match chosen {
            Chosen::Local { idle } => {
                let local = self
                    .inner
                    .local
                    .as_ref()
                    .filter(|local| local.assets().installed())
                    .ok_or(RewriteError::Unavailable)?;
                local.rewrite(idle, text, tone)
            }
            Chosen::Remote(provider, rewrite) => {
                let client = self.inner.client.clone()?;
                // OpenCode may leave the model out to use its own default.
                let model = rewrite.model;
                if let Some((default_endpoint, variable, key_required)) = defaults(provider) {
                    let key = self.key(variable, key_required)?;
                    let endpoint = if rewrite.endpoint.is_empty() {
                        default_endpoint
                    } else {
                        &rewrite.endpoint
                    };
                    if provider == RewriteChoice::Anthropic {
                        let key = key.ok_or(RewriteError::Auth)?;
                        Anthropic::with_client(client, endpoint, &model, &key)?.request(text, tone)
                    } else {
                        OpenAiCompatible::with_client(client, endpoint, &model, key.as_deref())?
                            .request(text, tone)
                    }
                } else {
                    // OpenCode: found through its own service file; no key from gram.
                    let service = self
                        .opencode_service
                        .as_deref()
                        .ok_or(RewriteError::Unavailable)?;
                    OpenCode::with_client(client, service, &model)?.request(text, tone)
                }
            }
        };
        self.log.record(
            Level::Debug,
            EventCode::Provider,
            &[
                Field::flow(Flow::Rewrite),
                Field::provider(provider_id),
                Field::result(Outcome::Started),
            ],
        );
        Ok(stream)
    }

    /// The local provider, when the settings choose it.
    fn local(&self) -> Option<(&LocalProvider<SystemClock>, Option<Duration>)> {
        match (self.chosen(), &self.inner.local) {
            (Ok(Chosen::Local { idle }), Some(local)) => Some((local, idle)),
            _ => None,
        }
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

    /// Load the local model now, as gram starts at login, when it is downloaded and chosen.
    /// A failure shows up as `Unavailable` on the next Rewrite, so it is not reported here.
    pub async fn warm_up(&self) {
        if let Some((local, idle)) = self.local() {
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
}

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
