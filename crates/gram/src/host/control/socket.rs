//! Control requests over a private Unix socket: the macOS transport. Linux uses D-Bus and
//! builds this module only to run its tests.
//!
//! A request is one command word and a newline. The reply is the JSON pair `[done, message]`,
//! and then the daemon closes the connection.

use std::{
    fs::{self, DirBuilder, File, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};

use super::{ControlError, ControlHandler, FIX_REPLY_TIMEOUT, REPLY_TIMEOUT};

// Keep the socket and lock shared across upgrades, but an older daemon must
// reject tester requests before it reads any text or opens Settings.
const PREFIX: &str = if cfg!(feature = "local-only") {
    "local:"
} else {
    ""
};
const SOCKET_NAME: &str = "control.sock";
const LOCK_NAME: &str = "control.lock";
/// The size of `sun_path` on macOS, with the final NUL byte.
const SOCKET_PATH_LIMIT: usize = 104;
const MAX_REQUEST: u64 = 64;
const MAX_REPLY: u64 = 64 * 1024;

/// The daemon's end of the socket. Dropping it stops listening and removes the socket.
pub struct Server {
    accept: JoinHandle<()>,
    socket: PathBuf,
    /// Held while the daemon listens, so a second daemon cannot take the socket over.
    _lock: File,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accept.abort();
        let _ = fs::remove_file(&self.socket);
    }
}

/// `None` when the path does not fit in a Unix socket address.
fn socket_path(directory: &Path) -> Option<PathBuf> {
    let path = directory.join(SOCKET_NAME);
    (path.as_os_str().len() < SOCKET_PATH_LIMIT).then_some(path)
}

/// Listens in `directory`, which gets mode `0700`; the socket gets mode `0600`.
pub fn serve(directory: &Path, handler: impl ControlHandler) -> Result<Server, &'static str> {
    let socket = socket_path(directory).ok_or("The control socket path is too long")?;
    private_directory(directory)
        .map_err(|_| "Cannot make a private folder for the control socket")?;
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join(LOCK_NAME))
        .map_err(|_| "Cannot open the control socket lock")?;
    lock.try_lock().map_err(|_| "gram is already running")?;
    // With the lock held, a socket still here was left by a daemon that did not shut down.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err("Cannot remove the old control socket");
        }
        _ => {}
    }
    let listener = UnixListener::bind(&socket).map_err(|_| "Cannot open the control socket")?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))
        .map_err(|_| "Cannot protect the control socket")?;
    Ok(Server {
        accept: tokio::spawn(accept(listener, Arc::new(handler))),
        socket,
        _lock: lock,
    })
}

/// Makes `directory` a folder that only this user can enter. A symlink or another user's
/// folder is refused.
fn private_directory(directory: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let found = fs::symlink_metadata(directory)?;
    if !found.is_dir() || found.uid() != rustix::process::getuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    fs::set_permissions(directory, Permissions::from_mode(0o700))
}

async fn accept(listener: UnixListener, handler: Arc<impl ControlHandler>) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(answer(stream, Arc::clone(&handler)));
            }
            // Out of file descriptors, for example. Do not spin on it.
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

async fn answer(mut stream: UnixStream, handler: Arc<impl ControlHandler>) {
    let mut request = String::new();
    let mut lines = BufReader::new((&mut stream).take(MAX_REQUEST));
    let read = tokio::time::timeout(REPLY_TIMEOUT, lines.read_line(&mut request)).await;
    if !matches!(read, Ok(Ok(_))) {
        return;
    }
    let done = |done| (done, String::new());
    let reply = match request
        .strip_suffix('\n')
        .and_then(|line| line.strip_prefix(PREFIX))
    {
        Some("fix") => handler.fix().await,
        Some("review") => done(handler.review().await),
        Some("rewrite") => done(handler.rewrite().await),
        Some("settings") => done(handler.open_settings().await),
        Some("setup") => done(handler.open_setup().await),
        Some("doctor") => handler.doctor().await,
        Some("quit") => done(handler.quit().await),
        Some("mute") => handler.mute().await,
        // No reply: the caller cannot know what a newer or older daemon did.
        _ => return,
    };
    if let Ok(reply) = serde_json::to_vec(&reply) {
        let _ = stream.write_all(&reply).await;
    }
}

/// The CLI's end of the socket in one folder.
pub struct Client {
    socket: Option<PathBuf>,
}

impl Client {
    pub fn new(directory: Option<&Path>) -> Self {
        Self {
            socket: directory.and_then(socket_path),
        }
    }

    /// No socket, or one that nothing listens on, means there is no daemon.
    async fn connect(&self) -> Result<UnixStream, ControlError> {
        let socket = self.socket.as_ref().ok_or(ControlError::NoDaemon)?;
        UnixStream::connect(socket)
            .await
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                    ControlError::NoDaemon
                }
                _ => ControlError::NoReply,
            })
    }

    async fn call(&self, command: &str) -> Result<(bool, String), ControlError> {
        let mut stream = self.connect().await?;
        let exchange = async {
            stream
                .write_all(format!("{PREFIX}{command}\n").as_bytes())
                .await?;
            let mut reply = Vec::new();
            stream.take(MAX_REPLY).read_to_end(&mut reply).await?;
            io::Result::Ok(reply)
        };
        let timeout = if command == "fix" {
            FIX_REPLY_TIMEOUT
        } else {
            REPLY_TIMEOUT
        };
        tokio::time::timeout(timeout, exchange)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|reply| serde_json::from_slice(&reply).ok())
            .ok_or(ControlError::NoReply)
    }

    /// Wait until a daemon listens, or until `timeout` expires.
    pub async fn wait_for_daemon(&self, timeout: Duration) -> Result<(), ControlError> {
        let deadline = tokio::time::Instant::now() + timeout;
        while self.connect().await.is_err() {
            if tokio::time::Instant::now() >= deadline {
                return Err(ControlError::NoDaemon);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    }

    pub async fn fix(&self) -> Result<(bool, String), ControlError> {
        self.call("fix").await
    }

    pub async fn review(&self) -> Result<bool, ControlError> {
        self.call("review").await.map(|(done, _)| done)
    }

    pub async fn rewrite(&self) -> Result<bool, ControlError> {
        self.call("rewrite").await.map(|(done, _)| done)
    }

    pub async fn open_settings(&self) -> Result<bool, ControlError> {
        self.call("settings").await.map(|(done, _)| done)
    }

    #[cfg(target_os = "macos")]
    pub async fn open_setup(&self) -> Result<bool, ControlError> {
        self.call("setup").await.map(|(done, _)| done)
    }

    #[cfg(target_os = "macos")]
    pub async fn doctor(&self) -> Result<(bool, String), ControlError> {
        self.call("doctor").await
    }

    #[cfg(target_os = "macos")]
    pub async fn quit(&self) -> Result<bool, ControlError> {
        self.call("quit").await.map(|(done, _)| done)
    }

    pub async fn mute(&self) -> Result<(bool, String), ControlError> {
        self.call("mute").await
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener as StdListener;

    use super::*;

    struct Daemon;

    impl ControlHandler for Daemon {
        async fn fix(&self) -> (bool, String) {
            (true, "Fixed\n\"2\"".into())
        }
        async fn review(&self) -> bool {
            true
        }
        async fn rewrite(&self) -> bool {
            false
        }
        async fn open_settings(&self) -> bool {
            true
        }
        async fn mute(&self) -> (bool, String) {
            (false, "Cannot find config.toml".into())
        }
        async fn toggle_always_on(&self) -> (bool, String) {
            unreachable!("only the tray asks")
        }
        async fn quit(&self) -> bool {
            true
        }
    }

    /// Under `/tmp`, because macOS's own temporary folder leaves little of the 104 bytes.
    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir_in("/tmp").unwrap()
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    #[tokio::test]
    async fn each_request_gets_the_daemons_answer() {
        let scratch = scratch();
        let directory = scratch.path().join("run");
        let _server = serve(&directory, Daemon).unwrap();
        let client = Client::new(Some(&directory));

        assert_eq!(client.fix().await, Ok((true, "Fixed\n\"2\"".into())));
        assert_eq!(client.review().await, Ok(true));
        assert_eq!(client.rewrite().await, Ok(false));
        assert_eq!(client.open_settings().await, Ok(true));
        assert_eq!(client.call("setup").await, Ok((true, String::new())));
        assert_eq!(client.call("quit").await, Ok((true, String::new())));
        assert_eq!(
            client.mute().await,
            Ok((false, "Cannot find config.toml".into()))
        );
    }

    #[tokio::test]
    async fn only_this_user_can_reach_the_socket() {
        let scratch = scratch();
        let directory = scratch.path().join("run");
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, Permissions::from_mode(0o755)).unwrap();

        let _server = serve(&directory, Daemon).unwrap();

        assert_eq!(mode(&directory), 0o700);
        assert_eq!(mode(&directory.join(SOCKET_NAME)), 0o600);
        assert_eq!(mode(&directory.join(LOCK_NAME)), 0o600);
    }

    #[tokio::test]
    async fn a_linked_folder_is_refused() {
        let scratch = scratch();
        fs::create_dir(scratch.path().join("elsewhere")).unwrap();
        let directory = scratch.path().join("run");
        std::os::unix::fs::symlink(scratch.path().join("elsewhere"), &directory).unwrap();

        assert!(serve(&directory, Daemon).is_err());
        assert!(!scratch.path().join("elsewhere").join(SOCKET_NAME).exists());
    }

    #[tokio::test]
    async fn a_missing_or_dead_socket_means_no_daemon() {
        let scratch = scratch();
        let client = Client::new(Some(scratch.path()));
        assert_eq!(client.mute().await, Err(ControlError::NoDaemon));

        // A listener that goes away leaves its file behind, and connecting is refused.
        drop(StdListener::bind(scratch.path().join(SOCKET_NAME)).unwrap());
        assert_eq!(client.mute().await, Err(ControlError::NoDaemon));
        assert_eq!(Client::new(None).fix().await, Err(ControlError::NoDaemon));
    }

    #[tokio::test]
    async fn fix_waits_for_a_slow_correction_run() {
        let scratch = scratch();
        let listener = UnixListener::bind(scratch.path().join(SOCKET_NAME)).unwrap();
        let client = Client::new(Some(scratch.path()));
        let daemon = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            BufReader::new(&mut socket)
                .read_line(&mut request)
                .await
                .unwrap();
            assert_eq!(
                request,
                if cfg!(feature = "local-only") {
                    "local:fix\n"
                } else {
                    "fix\n"
                }
            );
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(7)).await;
            tokio::time::resume();
            let _ = socket.write_all(br#"[true,"2 fixed"]"#).await;
        };
        let (result, ()) = tokio::join!(biased; client.fix(), daemon);
        assert_eq!(result, Ok((true, "2 fixed".into())));
    }

    #[tokio::test]
    async fn a_connection_closed_without_a_reply_is_not_a_missing_daemon() {
        let scratch = scratch();
        let listener = UnixListener::bind(scratch.path().join(SOCKET_NAME)).unwrap();
        tokio::spawn(async move {
            loop {
                drop(listener.accept().await.unwrap());
            }
        });

        let client = Client::new(Some(scratch.path()));

        assert_eq!(client.mute().await, Err(ControlError::NoReply));
    }

    #[tokio::test]
    async fn an_unknown_request_gets_no_reply() {
        let scratch = scratch();
        let _server = serve(scratch.path(), Daemon).unwrap();
        let client = Client::new(Some(scratch.path()));

        assert_eq!(client.call("unknown").await, Err(ControlError::NoReply));
        assert_eq!(
            client.call(&"x".repeat(100)).await,
            Err(ControlError::NoReply)
        );
        assert_eq!(client.review().await, Ok(true));
    }

    #[tokio::test]
    async fn one_daemon_owns_the_socket_until_it_stops() {
        let scratch = scratch();
        let first = serve(scratch.path(), Daemon).unwrap();
        assert_eq!(
            serve(scratch.path(), Daemon).err(),
            Some("gram is already running")
        );
        let client = Client::new(Some(scratch.path()));
        assert_eq!(client.review().await, Ok(true));

        drop(first);

        assert!(!scratch.path().join(SOCKET_NAME).exists());
        assert_eq!(client.review().await, Err(ControlError::NoDaemon));
        let _second = serve(scratch.path(), Daemon).unwrap();
        assert_eq!(client.review().await, Ok(true));
    }

    #[tokio::test]
    async fn a_socket_left_by_a_crash_is_replaced() {
        let scratch = scratch();
        drop(StdListener::bind(scratch.path().join(SOCKET_NAME)).unwrap());

        let _server = serve(scratch.path(), Daemon).unwrap();

        assert_eq!(Client::new(Some(scratch.path())).review().await, Ok(true));
    }

    #[tokio::test]
    async fn a_path_too_long_for_macos_is_refused() {
        let scratch = scratch();
        let used = scratch.path().join(SOCKET_NAME).as_os_str().len();
        // One more `/name` brings the path to 103 bytes, the longest that fits.
        let longest = scratch.path().join("d".repeat(103 - used - 1));
        assert_eq!(socket_path(&longest).unwrap().as_os_str().len(), 103);
        let _server = serve(&longest, Daemon).unwrap();

        let too_long = scratch.path().join("d".repeat(104 - used - 1));
        assert_eq!(
            serve(&too_long, Daemon).err(),
            Some("The control socket path is too long")
        );
        assert!(!too_long.exists());
        assert_eq!(
            Client::new(Some(&too_long)).review().await,
            Err(ControlError::NoDaemon)
        );
    }

    #[tokio::test]
    async fn waiting_ends_when_a_daemon_listens_or_the_time_is_up() {
        let scratch = scratch();
        let client = Client::new(Some(scratch.path()));
        assert_eq!(
            client.wait_for_daemon(Duration::from_millis(80)).await,
            Err(ControlError::NoDaemon)
        );

        let (waited, _server) = tokio::join!(client.wait_for_daemon(REPLY_TIMEOUT), async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            serve(scratch.path(), Daemon).unwrap()
        });

        assert_eq!(waited, Ok(()));
    }
}
