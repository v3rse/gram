//! The local Provider: Qwen3.5-0.8B on a pinned `llama-server`, started and stopped by gram.

mod assets;
mod download;
mod process;
mod server;

use std::{path::PathBuf, sync::Arc, time::Duration};

use futures::{StreamExt, TryStreamExt, stream};
use gram_core::{
    Clock, DownloadOffer, DownloadProgress, DownloadStream, RewriteError, RewriteStream, Tone,
};
use tokio::sync::watch;

pub use assets::{Asset, LocalAssets};
pub use download::DownloadSnapshot;
#[cfg(target_os = "macos")]
pub use process::run_llama_supervisor;
pub use server::{Launch, Lease, ProcessLauncher, Running, Supervisor};

use super::openai::OpenAiCompatible;

/// How long the server may sit unused before it is stopped.
pub const DEFAULT_IDLE: Duration = Duration::from_secs(15 * 60);
/// The server serves one model, so the name only has to be present.
const MODEL: &str = "qwen3.5-0.8b";

pub struct LocalProvider<C: Clock + Clone + Send + Sync + 'static> {
    assets: LocalAssets,
    supervisor: Supervisor<C>,
    downloads: download::DownloadHub,
}

impl<C: Clock + Clone + Send + Sync + 'static> LocalProvider<C> {
    pub fn new(assets: LocalAssets, launcher: impl Launch, clock: C) -> Self {
        Self {
            assets,
            supervisor: Supervisor::new(launcher, clock),
            downloads: download::DownloadHub::default(),
        }
    }

    /// The real thing: pinned files under `data`, `llama-server` as a child process.
    pub fn installed_under(data: PathBuf, socket_parent: Option<PathBuf>, clock: C) -> Self {
        let assets = LocalAssets::pinned(&data);
        let launcher = ProcessLauncher::new(
            assets.server_binary(),
            assets.model_path().to_owned(),
            socket_parent,
            6,
        );
        Self::new(assets, launcher, clock)
    }

    /// The data directory for the local files: `$XDG_DATA_HOME/gram`, or `~/.local/share/gram`.
    pub fn default_data_dir() -> Option<PathBuf> {
        crate::host::paths::data_home().map(|base| base.join("gram"))
    }

    pub fn assets(&self) -> &LocalAssets {
        &self.assets
    }

    /// Bytes the model and runtime take on disk.
    pub fn on_disk(&self) -> u64 {
        self.assets.on_disk()
    }

    /// Stop any in-flight download, stop the server, and delete the model and runtime.
    pub fn delete(&self) -> std::io::Result<()> {
        self.downloads.cancel();
        self.supervisor.stop();
        self.assets.remove()
    }

    pub fn supervisor(&self) -> &Supervisor<C> {
        &self.supervisor
    }

    /// What the consent card offers, or `None` when the files are in place.
    pub fn download_offer(&self) -> Option<DownloadOffer> {
        self.assets.offer()
    }

    /// Attach to (or start) the daemon-owned persistent local model download. Dropping the
    /// returned stream only detaches the caller; call [`cancel_download`] to abort it.
    pub fn download(&self) -> DownloadStream<'static> {
        self.downloads.stream(&self.assets)
    }

    /// Current progress when a background download is in flight.
    pub fn download_progress(&self) -> Option<DownloadProgress> {
        self.downloads.progress()
    }

    /// Start downloading in the background (idempotent if already running or installed).
    pub fn start_download(&self) {
        let _ = self.downloads.ensure_started(&self.assets);
    }

    /// Cancel an in-flight background download and remove any partial files.
    pub fn cancel_download(&self) {
        self.downloads.cancel();
    }

    /// Latest download status snapshot for Settings.
    pub fn download_snapshot(&self) -> DownloadSnapshot {
        self.downloads.snapshot()
    }

    /// Subscribe to background download status transitions.
    pub fn subscribe_download(&self) -> watch::Receiver<DownloadSnapshot> {
        self.downloads.subscribe()
    }

    /// Load the model now, if it is downloaded, so the first Rewrite does not wait for it.
    pub async fn warm_up(&self, idle: Option<Duration>) -> Result<(), RewriteError> {
        if !self.assets.installed() {
            return Ok(());
        }
        self.start(idle).await.map(drop)
    }

    /// Check the model and runtime manifest, then get a running server. Damaged files are
    /// removed so the next Rewrite offers the download again.
    async fn start(&self, idle: Option<Duration>) -> Result<Lease<C>, RewriteError> {
        let stop_epoch = self.supervisor.stop_count();
        if !self.supervisor.is_running() {
            let assets = self.assets.clone();
            let intact = tokio::task::spawn_blocking(move || {
                assets.verify_model() && assets.verify_runtime()
            })
            .await
            .unwrap_or(false);
            if !intact {
                return Err(RewriteError::Unavailable);
            }
        }
        self.supervisor.acquire_since(idle, stop_epoch).await
    }

    pub fn rewrite(
        &self,
        idle: Option<Duration>,
        text: String,
        tone: Tone,
    ) -> RewriteStream<'static> {
        self.complete(idle, text, super::openai::instructions(tone))
    }

    /// Run a greedy completion against the local `llama-server` with custom system instructions.
    pub fn complete(
        &self,
        idle: Option<Duration>,
        text: String,
        prompt: String,
    ) -> RewriteStream<'static> {
        self.complete_with_limit(idle, text, prompt, None)
    }

    pub(super) fn complete_with_limit(
        &self,
        idle: Option<Duration>,
        text: String,
        prompt: String,
        output_limit: Option<usize>,
    ) -> RewriteStream<'static> {
        if !self.assets.installed() {
            return stream::iter([Err(RewriteError::Unavailable)]).boxed();
        }
        let provider = self.clone_handles();
        stream::once(async move {
            let lease = provider.start(idle).await?;
            let request = OpenAiCompatible::with_client(
                lease.client().clone(),
                "http://localhost/v1",
                MODEL,
                None,
            )?
            .greedy();
            let lease = Arc::new(lease);
            // A server that dies mid-answer ends the stream early. Say so, not "bad output".
            Ok(request
                .request_with_instructions(
                    text,
                    prompt,
                    output_limit.map(|limit| ("max_tokens", limit)),
                )
                .then(move |item| {
                    let lease = lease.clone();
                    async move {
                        match item {
                            Err(RewriteError::BadOutput) if lease.server_gone().await => {
                                Err(RewriteError::Unavailable)
                            }
                            item => item,
                        }
                    }
                })
                .boxed())
        })
        .try_flatten()
        .boxed()
    }

    fn clone_handles(&self) -> Self {
        Self {
            assets: self.assets.clone(),
            supervisor: self.supervisor.clone(),
            downloads: self.downloads.clone(),
        }
    }
}
