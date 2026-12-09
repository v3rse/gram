//! Keeps one `llama-server` running while the local Provider is in use.
//!
//! The supervisor starts the server on the first request (or at login, see
//! [`Supervisor::warm_up`]), shares it between requests and stops it once it has been idle for
//! the configured time. A request that finds the server gone starts a new one. A crash never
//! reaches the daemon: the request in flight ends with `Unavailable`.

use std::{
    io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, Weak, mpsc},
    thread,
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use futures_timer::Delay;
use gram_core::{Clock, RewriteError};
use reqwest::Client;
use rustix::process::{Signal, getpid, getppid, kill_process, set_parent_process_death_signal};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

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
    fn launch(&self) -> BoxFuture<'_, io::Result<Box<dyn Running>>>;
}

struct Slot {
    server: Box<dyn Running>,
    client: Client,
}

struct State {
    slot: Option<Slot>,
    /// Requests using the server right now. The idle timer never stops a busy server.
    active: usize,
    last_used: Instant,
    idle: Option<Duration>,
    watching: bool,
    /// Counts starts, so an old idle timer never stops a newer server.
    generation: u64,
    /// Counts explicit `stop()` calls so an in-flight start is cancelled if deleted/stopped.
    stops: u64,
}

struct Inner<C> {
    launcher: Box<dyn Launch>,
    clock: C,
    state: Mutex<State>,
    /// Only one request starts the server; the others wait for it.
    starting: AsyncMutex<()>,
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
    client: Client,
    inner: Arc<Inner<C>>,
}

impl<C: Clock + Clone + Send + Sync + 'static> Lease<C> {
    /// A client that talks to the server's socket.
    pub fn client(&self) -> &Client {
        &self.client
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
        state.active = state.active.saturating_sub(1);
        state.last_used = self.inner.clock.now();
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
                    active: 0,
                    last_used: now,
                    idle: None,
                    watching: false,
                    generation: 0,
                    stops: 0,
                }),
                starting: AsyncMutex::new(()),
                stop_tx,
                stop_rx,
            }),
        }
    }

    pub fn stop_count(&self) -> u64 {
        self.inner.state.lock().unwrap().stops
    }

    /// Stop the server now, so deleting the model frees its memory as well as its files.
    pub fn stop(&self) {
        let mut state = self.inner.state.lock().unwrap();
        state.slot = None;
        state.watching = false;
        state.generation += 1;
        state.stops += 1;
        let _ = self.inner.stop_tx.send(state.stops);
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

    /// Start the server if it is not up, so the first Rewrite finds it loaded.
    pub async fn warm_up(&self, idle: Option<Duration>) -> Result<(), RewriteError> {
        self.acquire(idle).await.map(drop)
    }

    /// Get the running server, starting it when needed. `idle` is how long the server may
    /// sit unused before it is stopped; `None` keeps it until gram exits.
    pub async fn acquire(&self, idle: Option<Duration>) -> Result<Lease<C>, RewriteError> {
        self.acquire_since(idle, self.stop_count()).await
    }

    /// Same as [`acquire`], failing immediately if [`stop`] was called after `stop_epoch`.
    pub async fn acquire_since(
        &self,
        idle: Option<Duration>,
        stop_epoch: u64,
    ) -> Result<Lease<C>, RewriteError> {
        let inner = &self.inner;
        let _start = inner.starting.lock().await;
        if self.stop_count() != stop_epoch {
            return Err(RewriteError::Unavailable);
        }
        if let Some(lease) = self.lease_running(idle) {
            return Ok(lease);
        }
        let mut stop_rx = inner.stop_rx.clone();
        if *stop_rx.borrow_and_update() != stop_epoch {
            return Err(RewriteError::Unavailable);
        }
        // A launch that is stopped or does not finish in time is dropped, stopping the child.
        let server = tokio::select! {
            biased;
            _ = stop_rx.changed() => return Err(RewriteError::Unavailable),
            _ = Delay::new(START_DEADLINE) => return Err(RewriteError::Unavailable),
            launched = inner.launcher.launch() => match launched {
                Ok(server) => server,
                Err(_) => return Err(RewriteError::Unavailable),
            },
        };
        let client = Client::builder()
            .unix_socket(server.socket())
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
            state.slot = Some(Slot { server, client });
            state.generation += 1;
        }
        self.lease_running(idle).ok_or(RewriteError::Unavailable)
    }

    fn lease_running(&self, idle: Option<Duration>) -> Option<Lease<C>> {
        let inner = &self.inner;
        let mut state = inner.state.lock().unwrap();
        if state
            .slot
            .as_mut()
            .is_some_and(|slot| slot.server.has_exited())
        {
            // It crashed while nobody was asking. Drop it so a new one starts. Its idle
            // watcher belongs to the dead server and quits on the next start, so the
            // replacement must arm its own.
            state.slot = None;
            state.watching = false;
        }
        let client = state.slot.as_ref()?.client.clone();
        state.active += 1;
        state.last_used = inner.clock.now();
        state.idle = idle;
        let watch = idle.is_some() && !state.watching;
        if watch {
            state.watching = true;
        }
        let generation = state.generation;
        drop(state);
        if watch {
            tokio::spawn(stop_when_idle(Arc::downgrade(inner), generation));
        }
        Some(Lease {
            client,
            inner: inner.clone(),
        })
    }
}

/// Wait until the server has been idle for the configured time, then stop it.
async fn stop_when_idle<C: Clock + Clone + Send + Sync + 'static>(
    inner: Weak<Inner<C>>,
    generation: u64,
) {
    loop {
        let (deadline, clock) = {
            let Some(inner) = inner.upgrade() else { return };
            let mut state = inner.state.lock().unwrap();
            if state.generation != generation {
                // A newer server has its own watcher; leave its flag alone.
                return;
            }
            let Some(idle) = state.idle.filter(|_| state.slot.is_some()) else {
                state.watching = false;
                return;
            };
            // A busy server is checked again after another idle time, not in a tight loop.
            let from = if state.active > 0 {
                inner.clock.now()
            } else {
                state.last_used
            };
            (from + idle, inner.clock.clone())
        };
        clock.sleep_until(deadline).await;
        let Some(inner) = inner.upgrade() else { return };
        let mut state = inner.state.lock().unwrap();
        if state.generation != generation {
            return;
        }
        let expired = state
            .idle
            .is_some_and(|idle| state.active == 0 && inner.clock.now() >= state.last_used + idle);
        if expired {
            // Dropping the slot stops the server and frees the model's memory.
            state.slot = None;
            state.watching = false;
            return;
        }
    }
}

/// `llama-server` as a child process. Dropping it stops the process and removes the socket.
struct Process {
    child: Child,
    socket: PathBuf,
    _folder: tempfile::TempDir,
}

impl Running for Process {
    fn socket(&self) -> &Path {
        &self.socket
    }

    fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct SpawnRequest {
    command: Command,
    socket: PathBuf,
    folder: tempfile::TempDir,
    reply: oneshot::Sender<io::Result<Process>>,
}

// Linux sends the parent-death signal when the thread that called spawn exits.
// Keep that thread alive for the process lifetime, independent of Tokio workers.
static SPAWNER: Mutex<Option<mpsc::Sender<SpawnRequest>>> = Mutex::new(None);

fn spawn_server(
    command: Command,
    socket: PathBuf,
    folder: tempfile::TempDir,
) -> io::Result<oneshot::Receiver<io::Result<Process>>> {
    let mut spawner = SPAWNER.lock().unwrap();
    if spawner.is_none() {
        let (sender, receiver) = mpsc::channel::<SpawnRequest>();
        thread::Builder::new()
            .name("gram-llama-spawn".into())
            .spawn(move || {
                for SpawnRequest {
                    mut command,
                    socket,
                    folder,
                    reply,
                } in receiver
                {
                    if reply.is_closed() {
                        continue;
                    }
                    // If the request was canceled during spawn, sending fails
                    // and dropping the returned Process stops the child.
                    let result = command.spawn().map(|child| Process {
                        child,
                        socket,
                        _folder: folder,
                    });
                    let _ = reply.send(result);
                }
            })?;
        *spawner = Some(sender);
    }
    let (reply, result) = oneshot::channel();
    spawner
        .as_ref()
        .unwrap()
        .send(SpawnRequest {
            command,
            socket,
            folder,
            reply,
        })
        .map_err(|_| io::Error::other("llama-server spawn thread exited"))?;
    Ok(result)
}

/// Starts the pinned `llama-server` with the model, no web interface, thinking off and n-gram
/// speculative decoding.
pub struct ProcessLauncher {
    pub binary: PathBuf,
    pub model: PathBuf,
    /// Where the socket's private folder goes: `$XDG_RUNTIME_DIR`, or the temp dir.
    pub socket_parent: Option<PathBuf>,
    /// CPU threads. With a Vulkan device the model runs on the GPU and these only feed it.
    pub threads: usize,
}

impl Launch for ProcessLauncher {
    fn launch(&self) -> BoxFuture<'_, io::Result<Box<dyn Running>>> {
        Box::pin(async move {
            let folder = match &self.socket_parent {
                Some(parent) => tempfile::Builder::new()
                    .prefix("gram-llama-")
                    .tempdir_in(parent)?,
                None => tempfile::Builder::new().prefix("gram-llama-").tempdir()?,
            };
            let socket = folder.path().join("llama.sock");
            let threads = self.threads.to_string();
            let parent = getpid();
            let mut command = Command::new(&self.binary);
            command
                .arg("--model")
                .arg(&self.model)
                .arg("--host")
                .arg(&socket)
                .args(["--no-webui", "--no-mmproj"])
                // Holds the system prompt, up to 4,000-byte input, and up to 16,000-byte reply.
                .args(["--ctx-size", "16384", "--parallel", "1"])
                .args(["--threads", &threads, "--threads-batch", &threads])
                // Every layer goes to a Vulkan device when there is one; without it, the CPU.
                .args(["--gpu-layers", "999"])
                .args(["--reasoning", "off"])
                .args(["--cache-prompt", "--cache-ram", "0"])
                // Corrected text mostly copies the input, so n-gram lookup drafts most tokens.
                // Lossless: the model still checks every drafted token. Supported by the pinned
                // llama.cpp b12867; n=3 and m=16 were the fastest of the sizes tried.
                .args(["--spec-type", "ngram-simple"])
                .args(["--spec-ngram-simple-size-n", "3"])
                .args(["--spec-ngram-simple-size-m", "16"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // SAFETY: only calls async-signal-safe `prctl` / `getppid` / `kill` wrappers in pre_exec.
            unsafe {
                command.pre_exec(move || {
                    set_parent_process_death_signal(Some(Signal::KILL)).map_err(io::Error::from)?;
                    if getppid() != Some(parent) {
                        let _ = kill_process(getpid(), Signal::KILL);
                    }
                    Ok(())
                });
            }
            let mut process = spawn_server(command, socket, folder)?
                .await
                .map_err(io::Error::other)??;
            let client = Client::builder()
                .unix_socket(process.socket.clone())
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
