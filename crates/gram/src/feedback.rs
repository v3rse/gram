//! A single, user-initiated report. No queue, retries or saved drafts.
use std::sync::{Arc, Mutex, mpsc::Sender};

use gram_core::feedback::{Category, Diagnostics, Draft};
use gram_shell::{Feedback, RewriteChoice, SettingsInfo};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use uuid::Uuid;

use crate::{daemon_log, host, intake, telemetry};

const ENDPOINT: &str = "https://gram.nanaadane.dev/api/feedback";
const MAX_BYTES: usize = 64 * 1024;

pub fn register(shell: &gram_shell::Shell, view: Arc<Mutex<SettingsInfo>>) {
    let runtime = Handle::current();
    let url = intake::endpoint(
        &std::env::var("GRAM_FEEDBACK_ENDPOINT").unwrap_or_else(|_| ENDPOINT.into()),
    );
    shell.on_feedback(Arc::new(move |ready| {
        let view = view.clone();
        let url = url.clone();
        let handle = runtime.clone();
        runtime.spawn_blocking(move || {
            let log = daemon_log::log_path()
                .filter(|path| path.is_file())
                .and_then(|path| daemon_log::read_tail(&path).ok())
                .unwrap_or_default();
            let version = host::os_version();
            let snapshot = Snapshot::new(&view.lock().unwrap(), version, &log);
            let _ = ready.send(Box::new(Session {
                snapshot,
                url,
                handle,
            }));
        });
    }));
}

struct Snapshot {
    id: Uuid,
    version: String,
    tier: &'static str,
    diagnostics: Diagnostics,
}

impl Snapshot {
    fn new(info: &SettingsInfo, version: String, log: &str) -> Self {
        let stats = &info.config.telemetry;
        let id = stats
            .install_id
            .as_deref()
            .filter(|_| stats.enabled && info.config_error.is_none())
            .and_then(telemetry::install_id)
            .unwrap_or_else(Uuid::new_v4);
        let tier = if info.rewrite.provider == RewriteChoice::Local {
            info.rewrite.local_model.id()
        } else {
            "external"
        };
        let accessibility = info
            .setup
            .steps
            .iter()
            .find(|step| matches!(step.id.as_str(), "mac-accessibility" | "accessibility"))
            .map(|step| &step.state);
        Self {
            id,
            version,
            tier,
            diagnostics: Diagnostics::new(accessibility, log),
        }
    }

    fn render(&self, draft: &Draft<'_>) -> String {
        #[derive(Serialize)]
        struct Report<'a> {
            #[serde(flatten)]
            metadata: intake::Metadata<'a>,
            model_tier: &'static str,
            category: Category,
            message: &'a str,
            contact_email: Option<&'a str>,
            diagnostics: Option<&'a Diagnostics>,
        }

        serde_json::to_string_pretty(&Report {
            metadata: intake::metadata(self.id, &self.version),
            model_tier: self.tier,
            category: draft.category,
            message: draft.message.trim(),
            contact_email: draft.email(),
            diagnostics: draft.attach.then_some(&self.diagnostics),
        })
        .expect("feedback contains only serializable fields")
    }
}

struct Session {
    snapshot: Snapshot,
    url: Option<Url>,
    handle: Handle,
}

impl Feedback for Session {
    fn render(&self, draft: &Draft<'_>) -> String {
        self.snapshot.render(draft)
    }

    fn send(&self, body: String, reply: Sender<u64>) {
        let url = self.url.clone();
        self.handle.spawn(async move {
            if let Some(id) = submit(url, body).await {
                let _ = reply.send(id);
            }
        });
    }
}

async fn submit(url: Option<Url>, body: String) -> Option<u64> {
    #[derive(Deserialize)]
    struct Receipt {
        id: u64,
    }
    if body.len() > MAX_BYTES {
        return None;
    }
    let url = url?;
    let mut response = intake::post(&intake::client()?, url, body.into_bytes())
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let receipt: Receipt = serde_json::from_slice(&bytes).ok()?;
    Some(receipt.id)
}

#[cfg(test)]
mod tests;
