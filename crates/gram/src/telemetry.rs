//! One bounded worker per consent session. Only a typed Event can enter it.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use gram_core::{
    CorrectionEngine, LocalModelTier,
    telemetry::{Event, Flow, ModelTier, Recorder},
};
use gram_shell::{RewriteChoice, SettingsInfo};
use reqwest::{Client, Url};
use serde::Serialize;
use tokio::{sync::mpsc, task::JoinHandle};
use uuid::{Uuid, Variant, Version};

use crate::config::ValidatedConfig;

const ENDPOINT: &str = "https://gram.nanaadane.dev/api/telemetry";
const MAX_EVENTS: usize = 50;
const MAX_BYTES: usize = 16 * 1024;
const CAPACITY: usize = 100;
const FLUSH: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) fn install_id(raw: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(raw).ok()?;
    (id.get_version() == Some(Version::Random) && id.get_variant() == Variant::RFC4122)
        .then_some(id)
}

fn endpoint(override_url: Option<&str>) -> Option<Url> {
    let url = Url::parse(override_url.unwrap_or(ENDPOINT)).ok()?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
    if (cfg!(test) || gram_core::telemetry::TESTING) && !local {
        return None;
    }
    (url.scheme() == "https" || (local && url.scheme() == "http")).then_some(url)
}

#[derive(Serialize)]
struct Batch<'a> {
    schema_version: u8,
    install_id: Uuid,
    app_version: &'static str,
    os: &'static str,
    os_version: &'a str,
    arch: &'static str,
    events: &'a [Event],
}

fn encode(id: Uuid, version: &str, events: &[Event]) -> Option<Vec<u8>> {
    if events.is_empty() || events.len() > MAX_EVENTS {
        return None;
    }
    let body = serde_json::to_vec(&Batch {
        schema_version: 1,
        install_id: id,
        app_version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        os_version: version,
        arch: std::env::consts::ARCH,
        events,
    })
    .ok()?;
    (body.len() <= MAX_BYTES).then_some(body)
}

#[derive(Clone, Copy)]
struct Models {
    local: ModelTier,
    external: bool,
    provider: bool,
    spelling: bool,
}

impl Models {
    fn tier(self, flow: Flow) -> ModelTier {
        match flow {
            Flow::Undo => ModelTier::Unknown,
            Flow::ModelDownload => self.local,
            Flow::Fix if self.spelling => ModelTier::Unknown,
            Flow::Rewrite if self.external => ModelTier::External,
            Flow::Fix | Flow::Review | Flow::AlwaysOnHint if self.provider && self.external => {
                ModelTier::External
            }
            _ => self.local,
        }
    }
}

struct Session {
    id: Uuid,
    models: Models,
    queue: mpsc::Sender<Event>,
    worker: JoinHandle<()>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

#[derive(Default)]
pub struct Telemetry {
    url: Option<Url>,
    session: Arc<Mutex<Option<Session>>>,
}

impl Telemetry {
    pub fn new(override_url: Option<&str>) -> Self {
        Self {
            url: endpoint(override_url),
            ..Self::default()
        }
    }

    pub fn recorder(&self) -> Recorder {
        let session = self.session.clone();
        Recorder::new(move |flow| {
            let guard = session.try_lock().ok()?;
            let current = guard.as_ref()?;
            let queue = current.queue.clone();
            Some((
                current.models.tier(flow),
                Box::new(move |event| {
                    let _ = queue.try_send(event);
                }),
            ))
        })
    }

    pub fn configure(&self, snapshot: Option<&ValidatedConfig>, view: &Arc<Mutex<SettingsInfo>>) {
        let enabled = snapshot.and_then(|config| {
            let settings = &config.core.telemetry;
            if !settings.enabled {
                return None;
            }
            let id = install_id(settings.install_id.as_deref()?)?;
            let models = Models {
                local: match config.rewrite.local_model {
                    LocalModelTier::Fast => ModelTier::Fast,
                    LocalModelTier::Balanced => ModelTier::Balanced,
                    LocalModelTier::Accurate => ModelTier::Accurate,
                },
                external: config.rewrite.provider != RewriteChoice::Local,
                provider: config.core.correction_engine == CorrectionEngine::Provider,
                spelling: config.core.instant_spelling_only_fix,
            };
            Some((id, models))
        });
        let mut session = self.session.lock().unwrap();
        if let (Some(current), Some((id, models))) = (session.as_mut(), enabled)
            && current.id == id
        {
            current.models = models;
            return;
        }
        if session.take().is_some() {
            let mut info = view.lock().unwrap();
            info.last_telemetry_event = None;
            gram_shell::publish_settings(info.clone());
        }
        if let Some((id, models)) = enabled {
            let (queue, rx) = mpsc::channel(CAPACITY);
            // The sender receives only a write-only preview callback. It
            // cannot inspect the user's other settings or open apps.
            let view = Arc::clone(view);
            let preview = move |event: &Event| {
                let mut info = view.lock().unwrap();
                let settings = &info.config.telemetry;
                if info.config_error.is_some()
                    || !settings.enabled
                    || settings.install_id.as_deref().and_then(install_id) != Some(id)
                {
                    return false;
                }
                info.last_telemetry_event = serde_json::to_string_pretty(event).ok();
                gram_shell::publish_settings(info.clone());
                true
            };
            let worker = tokio::spawn(flush(id, rx, preview, self.url.clone()));
            *session = Some(Session {
                id,
                models,
                queue,
                worker,
            });
        }
    }
}

async fn flush(
    id: Uuid,
    mut rx: mpsc::Receiver<Event>,
    preview: impl Fn(&Event) -> bool,
    url: Option<Url>,
) {
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent(concat!("gram/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok();
    let version = tokio::task::spawn_blocking(crate::host::os_version)
        .await
        .unwrap_or_else(|_| "unknown".into());
    let mut batch = Vec::with_capacity(MAX_EVENTS);
    while let Some(first) = rx.recv().await {
        batch.clear();
        batch.push(first);
        let deadline = tokio::time::Instant::now() + FLUSH;
        loop {
            if !preview(batch.last().unwrap()) {
                return;
            }
            if batch.len() == MAX_EVENTS {
                break;
            }
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(event)) => batch.push(event),
                Ok(None) => return,
                Err(_) => break,
            }
        }
        if let (Some(client), Some(url), Some(body)) = (&client, &url, encode(id, &version, &batch))
        {
            let _ = client
                .post(url.clone())
                .header("X-Gram-Schema", "1")
                .header("Content-Type", "application/json")
                .body(body)
                .send()
                .await;
        }
    }
}

#[cfg(test)]
mod tests;
