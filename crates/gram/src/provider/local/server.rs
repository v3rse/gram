//! Keeps one `llama-server` running while the local Provider is in use.
//!
//! The supervisor starts the server on the first request (or at login, see
//! [`super::LocalProvider::warm_up`]), shares it between requests and stops it once it has been idle for
//! the configured time. A request that finds the server gone starts a new one. A crash never
//! reaches the daemon: the request in flight ends with `Unavailable`.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use futures_timer::Delay;
use gram_core::{Clock, RewriteError};
use reqwest::Client;
use tokio::sync::{Mutex as AsyncMutex, Notify, watch};

use crate::host::process;

/// How long a new server may take to load the model and answer.
const START_DEADLINE: Duration = Duration::from_secs(60);
const REQUEST_DEADLINE: Duration = Duration::from_secs(30);

/// A server that is up and answering on a Unix socket. Dropping it stops the server.
pub trait Running: Send {
    fn socket(&self) -> &Path;
    /// True once the process is gone, however it ended.
    fn has_exited(&mut self) -> bool;
}

/// Starts servers. A launch that returns has a server that answers requests.
pub trait Launch: Send + Sync + 'static {
    fn launch(
        &self,
        model: PathBuf,
        speculative: bool,
    ) -> BoxFuture<'_, io::Result<Box<dyn Running>>>;
}

struct Slot {
    /// Wake this server's timer on the last release or an idle setting change.
    idle_changed: watch::Sender<()>,
    speculative: bool,
    server: Box<dyn Running>,
    client: Client,
}

struct State {
    slot: Option<Slot>,
    /// Requested mode. A busy server can finish its outstanding answers in the old mode.
    speculative: bool,
    /// Requests using the server right now. The idle timer never stops a busy server.
    active: usize,
    last_used: Instant,
    idle: Option<Duration>,
    /// Counts starts, so an old idle timer never stops a newer server.
    generation: u64,
    /// Counts explicit `stop()` calls so an in-flight start is cancelled if deleted/stopped.
    stops: u64,
}

impl State {
    fn set_idle(&mut self, idle: Option<Duration>) {
        if self.idle != idle {
            self.idle = idle;
            self.wake_idle_timer();
        }
    }

    fn wake_idle_timer(&self) {
        if let Some(slot) = &self.slot {
            slot.idle_changed.send_replace(());
        }
    }

    fn needs_restart(&self) -> bool {
        self.slot
            .as_ref()
            .is_some_and(|slot| slot.speculative != self.speculative)
    }

    fn retire_if_unused(&mut self) -> bool {
        if self.active != 0 || !self.needs_restart() {
            return false;
        }
        self.slot = None;
        self.generation += 1;
        true
    }
}

struct Inner<C> {
    launcher: Box<dyn Launch>,
    clock: C,
    state: Mutex<State>,
    /// Only one request starts the server; the others wait for it.
    starting: AsyncMutex<()>,
    /// At most one waiter, the holder of `starting`, waits for the old server to drain.
    drained: Notify,
    stop_tx: watch::Sender<u64>,
    stop_rx: watch::Receiver<u64>,
}

pub struct Supervisor<C: Clock + Clone + Send + Sync + 'static> {
    inner: Arc<Inner<C>>,
}

impl<C: Clock + Clone + Send + Sync + 'static> Clone for Supervisor<C> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

/// Use of the server by one request. Hold it until the request ends; dropping it starts the
/// idle time.
pub struct Lease<C: Clock + Clone + Send + Sync + 'static> {
    generation: u64,
    client: Client,
    inner: Arc<Inner<C>>,
}

impl<C: Clock + Clone + Send + Sync + 'static> Lease<C> {
    /// A client that talks to the server's socket.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// A stopped or replaced server cannot deliver buffered text to a later request.
    pub(super) fn current(&self) -> bool {
        self.inner.state.lock().unwrap().generation == self.generation
    }

    /// Whether the server's process has ended. The process can take a moment to show as gone
    /// after it closes its connections, so this waits a little before it says no.
    pub async fn server_gone(&self) -> bool {
        for _ in 0..10 {
            let gone = {
                let mut state = self.inner.state.lock().unwrap();
                state
                    .slot
                    .as_mut()
                    .is_none_or(|slot| slot.server.has_exited())
            };
            if gone {
                return true;
            }
            Delay::new(Duration::from_millis(20)).await;
        }
        false
    }
}

impl<C: Clock + Clone + Send + Sync + 'static> Drop for Lease<C> {
    fn drop(&mut self) {
        let mut state = self.inner.state.lock().unwrap();
        if state.generation != self.generation {
            return;
        }
        state.active = state.active.saturating_sub(1);
        state.last_used = self.inner.clock.now();
        if state.retire_if_unused() {
            self.inner.drained.notify_one();
        } else if state.active == 0 {
            state.wake_idle_timer();
        }
    }
}

impl<C: Clock + Clone + Send + Sync + 'static> Supervisor<C> {
    pub fn new(launcher: impl Launch, clock: C) -> Self {
        let now = clock.now();
        let (stop_tx, stop_rx) = watch::channel(0);
        Self {
            inner: Arc::new(Inner {
                launcher: Box::new(launcher),
                clock,
                state: Mutex::new(State {
                    slot: None,
                    speculative: false,
                    active: 0,
                    last_used: now,
                    idle: None,
                    generation: 0,
                    stops: 0,
                }),
                starting: AsyncMutex::new(()),
                drained: Notify::new(),
                stop_tx,
                stop_rx,
            }),
        }
    }

    pub fn stop_count(&self) -> u64 {
        self.inner.state.lock().unwrap().stops
    }

    /// Change the unload time without starting a server or resetting its last use.
    pub fn set_idle(&self, idle: Option<Duration>) {
        self.inner.state.lock().unwrap().set_idle(idle);
    }

    pub(super) fn set_speculative(&self, enabled: bool) {
        let mut state = self.inner.state.lock().unwrap();
        if state.speculative != enabled {
            state.speculative = enabled;
            state.retire_if_unused();
            // Switching back can make a busy server usable again.
            self.inner.drained.notify_one();
        }
    }

    /// Stop the server now, so deleting the model frees its memory as well as its files.
    pub fn stop(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.slot = None;
        state.generation += 1;
        state.stops += 1;
        let _ = self.inner.stop_tx.send(state.stops);
        self.inner.drained.notify_one();
    }

    /// Whether a server is up right now.
    pub fn is_running(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap()
            .slot
            .as_mut()
            .is_some_and(|slot| !slot.server.has_exited())
    }

    /// The caller captures the stop count before verification. A tier change or delete
    /// invalidates the launch even when it happens before the first poll.
    pub(super) async fn acquire_since(
        &self,
        model: &Path,
        idle: Option<Duration>,
        stop_epoch: u64,
        verify: impl Future<Output = Result<(), RewriteError>>,
    ) -> Result<Lease<C>, RewriteError> {
        let inner = &self.inner;
        let _start = inner.starting.lock().await;
        loop {
            {
                let mut state = inner.state.lock().unwrap();
                if state.stops != stop_epoch {
                    return Err(RewriteError::Unavailable);
                }
                if !state.needs_restart() {
                    state.set_idle(idle);
                    if let Some(lease) = self.lease_running(&mut state) {
                        return Ok(lease);
                    }
                    break;
                }
            }
            inner.drained.notified().await;
        }
        // Verify only after any previous server has drained. Every launch needs its own check.
        verify.await?;
        let speculative = inner.state.lock().unwrap().speculative;
        let mut stop_rx = inner.stop_rx.clone();
        if *stop_rx.borrow_and_update() != stop_epoch {
            return Err(RewriteError::Unavailable);
        }
        // A launch that is stopped or does not finish in time is dropped, stopping the child.
        let server = tokio::select! {
            biased;
            _ = stop_rx.changed() => return Err(RewriteError::Unavailable),
            _ = Delay::new(START_DEADLINE) => return Err(RewriteError::Unavailable),
            launched = inner.launcher.launch(model.to_owned(), speculative) => match launched {
                Ok(server) => server,
                Err(_) => return Err(RewriteError::Unavailable),
            },
        };
        let client = Client::builder()
            .unix_socket(server.socket())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_DEADLINE)
            .no_proxy()
            .build()
            .map_err(|_| RewriteError::Unavailable)?;
        {
            let mut state = inner.state.lock().unwrap();
            if state.stops != stop_epoch {
                drop(server);
                return Err(RewriteError::Unavailable);
            }
            state.active = 0;
            let (idle_changed, wake) = watch::channel(());
            state.slot = Some(Slot {
                idle_changed,
                server,
                client,
                speculative,
            });
            state.generation += 1;
            tokio::spawn(stop_when_idle(
                Arc::downgrade(inner),
                state.generation,
                wake,
            ));
            // The request that started this process owns its first lease even if the mode
            // changed during launch. Its last lease then retires the obsolete process.
            self.lease_running(&mut state)
                .ok_or(RewriteError::Unavailable)
        }
    }

    fn lease_running(&self, state: &mut State) -> Option<Lease<C>> {
        let inner = &self.inner;
        if state
            .slot
            .as_mut()
            .is_some_and(|slot| slot.server.has_exited())
        {
            state.slot = None;
        }
        let client = state.slot.as_ref()?.client.clone();
        state.active += 1;
        let generation = state.generation;
        Some(Lease {
            generation,
            client,
            inner: inner.clone(),
        })
    }
}

/// Wait until the server has been idle for the configured time, then stop it.
async fn stop_when_idle<C: Clock + Clone + Send + Sync + 'static>(
    inner: Weak<Inner<C>>,
    generation: u64,
    mut wake: watch::Receiver<()>,
) {
    loop {
        let timer = {
            let Some(inner) = inner.upgrade() else { return };
            let mut state = inner.state.lock().unwrap();
            if state.generation != generation || state.slot.is_none() {
                return;
            }
            wake.borrow_and_update();
            let deadline = state
                .idle
                .filter(|_| state.active == 0)
                .and_then(|idle| state.last_used.checked_add(idle));
            if deadline.is_some_and(|at| inner.clock.now() >= at) {
                state.slot = None;
                return;
            }
            deadline.map(|at| (inner.clock.clone(), at))
        };
        if let Some((clock, deadline)) = timer {
            tokio::select! {
                _ = clock.sleep_until(deadline) => {}
                _ = wake.changed() => {}
            }
        } else if wake.changed().await.is_err() {
            return;
        }
    }
}

/// `llama-server` as a supervised child process. Dropping it stops the process and removes the
/// socket.
struct Process {
    child: process::Child,
    socket: PathBuf,
    _folder: tempfile::TempDir,
}

impl Running for Process {
    fn socket(&self) -> &Path {
        &self.socket
    }

    fn has_exited(&mut self) -> bool {
        self.child.has_exited()
    }
}

/// Starts the pinned `llama-server` with the model, no web interface, thinking off and optional n-gram
/// speculative decoding.
pub struct ProcessLauncher {
    pub binary: PathBuf,
    /// Where the socket's private folder goes: `$XDG_RUNTIME_DIR`, or the temp dir.
    pub socket_parent: Option<PathBuf>,
    /// CPU threads. When the runtime finds a GPU, these threads feed it.
    pub threads: usize,
    /// Optional supervisor executable override (used by integration tests on macOS).
    supervisor: Option<PathBuf>,
}

impl ProcessLauncher {
    pub fn new(binary: PathBuf, socket_parent: Option<PathBuf>, threads: usize) -> Self {
        Self {
            binary,
            socket_parent,
            threads,
            supervisor: None,
        }
    }

    /// Override the supervisor executable path (used by integration tests on macOS where
    /// `current_exe()` is the test runner rather than the `gram` binary).
    pub fn with_supervisor(mut self, supervisor: PathBuf) -> Self {
        self.supervisor = Some(supervisor);
        self
    }
}

impl Launch for ProcessLauncher {
    fn launch(
        &self,
        model: PathBuf,
        speculative: bool,
    ) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
        Box::pin(async move {
            let folder = match &self.socket_parent {
                Some(parent) => tempfile::Builder::new()
                    .prefix("gram-llama-")
                    .tempdir_in(parent)?,
                None => tempfile::Builder::new().prefix("gram-llama-").tempdir()?,
            };
            let socket = folder.path().join("llama.sock");
            let threads = self.threads.to_string();
            let mut command = Command::new(&self.binary);
            // llama.cpp accepts model sources and server options through the
            // environment. The tester uses only the pinned file and private socket.
            if cfg!(feature = "local-only") {
                for (key, _) in std::env::vars_os() {
                    if key.as_encoded_bytes().starts_with(b"LLAMA_")
                        || key.as_encoded_bytes().starts_with(b"HF_")
                        || key.as_encoded_bytes().starts_with(b"GRAM_")
                    {
                        command.env_remove(key);
                    }
                }
            }
            command
                .arg("--model")
                .arg(model)
                .arg("--host")
                .arg(&socket)
                .args(["--no-webui", "--no-mmproj"])
                // Holds the system prompt, up to 4,000-byte input, and up to 16,000-byte reply.
                .args(["--ctx-size", "16384", "--parallel", "1"])
                .args(["--threads", &threads, "--threads-batch", &threads])
                // Offload every layer to the GPU when available.
                .args(["--gpu-layers", "999"])
                .args(["--reasoning", "off"])
                .args(["--cache-prompt", "--cache-ram", "0"]);
            if speculative {
                // b12867 verifies each draft against the model. Corrections often copy the input.
                command
                    .args(["--spec-type", "ngram-simple"])
                    .args(["--spec-ngram-simple-size-n", "3"])
                    .args(["--spec-ngram-simple-size-m", "16"]);
            }
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = process::spawn_end_with_parent(command, self.supervisor.clone()).await?;
            let mut process = Process {
                child,
                socket,
                _folder: folder,
            };
            let client = Client::builder()
                .unix_socket(process.socket())
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .map_err(io::Error::other)?;
            // The server answers `/health` with 200 once the model is loaded.
            loop {
                if process.has_exited() {
                    return Err(io::Error::other("llama-server exited while starting"));
                }
                let health = client
                    .get("http://localhost/health")
                    .timeout(Duration::from_secs(2))
                    .send()
                    .await;
                if health.is_ok_and(|response| response.status().is_success()) {
                    return Ok(Box::new(process) as Box<dyn Running>);
                }
                Delay::new(Duration::from_millis(50)).await;
            }
        })
    }
}
