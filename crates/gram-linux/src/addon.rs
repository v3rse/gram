//! Client for gram's fcitx5 add-on. The add-on catches keys; this only speaks D-Bus.
//! The interface is documented in `docs/addon-dbus.md`.

use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::{StreamExt, stream::PollNext};
use gram_core::{
    CaughtKey,
    platform::{EventStream, PlatformError, PlatformResult},
};
use rustix::time::{ClockId, clock_gettime};
use tokio::sync::oneshot;
use zbus::{Connection, proxy::CacheProperties};

use crate::{
    atspi::unavailable,
    chromium::{CommitRequest, Delivery},
};

/// How much sooner than its window the add-on lets go of Ctrl+Z, so that a key it keeps
/// from the app still reaches gram in time to undo. Later presses go to the app.
const UNDO_LEASE_MARGIN: Duration = Duration::from_millis(250);

/// The add-on version this build of gram expects. One file feeds both sides.
pub fn expected_version() -> &'static str {
    include_str!("../../../addon/VERSION").trim()
}

#[zbus::proxy(
    interface = "org.gram.Addon3",
    default_service = "org.gram.Addon",
    default_path = "/org/gram/Addon"
)]
trait AddonBus {
    fn version(&self) -> zbus::Result<String>;
    fn focused_id(&self) -> zbus::Result<String>;
    fn arm_in(
        &self,
        context: &str,
        keys: Vec<&str>,
        deadline_us: u64,
    ) -> zbus::Result<(bool, String)>;
    fn begin_write(&self) -> zbus::Result<(u64, String)>;
    fn write_revision(&self, token: u64) -> zbus::Result<(u64, String)>;
    fn disarm(&self) -> zbus::Result<()>;

    #[zbus(signal)]
    fn key_caught(&self, key: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn disarmed(&self) -> zbus::Result<()>;
}

pub(crate) struct Addon {
    proxy: AddonBusProxy<'static>,
    /// Orders arming against the disarm that follows a dropped stream.
    serial: Arc<tokio::sync::Mutex<()>>,
    generation: Arc<AtomicU64>,
    rewrite: Mutex<Weak<RewriteCapture>>,
}

// Only overlapping streams for the same Rewrite share a subscription. The
// adapter must not keep the listener or its queued keys alive after close.
struct RewriteCapture {
    context: String,
    events: Mutex<EventStream<CaughtKey>>,
    guard: Arc<Release>,
}

impl RewriteCapture {
    fn stream(self: Arc<Self>) -> EventStream<CaughtKey> {
        futures::stream::poll_fn(move |cx| self.events.lock().unwrap().poll_next_unpin(cx)).boxed()
    }
}

fn write_value(reply: zbus::Result<(u64, String)>) -> PlatformResult<u64> {
    let (value, reason) = reply.map_err(unavailable)?;
    if value == 0 {
        return Err(write_error(&reason));
    }
    Ok(value)
}

fn write_error(reason: &str) -> PlatformError {
    match reason {
        "sensitive input context" => PlatformError::AccessDenied,
        "no focused input context" | "no surrounding text" | "composing" | "write interrupted" => {
            PlatformError::Changed
        }
        "invalid edit" => PlatformError::InvalidRange,
        _ => PlatformError::Unsupported,
    }
}

fn wire_name(key: CaughtKey) -> &'static str {
    match key {
        CaughtKey::Enter => "enter",
        CaughtKey::ShiftEnter => "shift-enter",
        CaughtKey::Tab => "tab",
        CaughtKey::Escape => "escape",
        CaughtKey::Undo => "undo",
    }
}

fn parse(name: &str) -> Option<CaughtKey> {
    [
        CaughtKey::Enter,
        CaughtKey::ShiftEnter,
        CaughtKey::Tab,
        CaughtKey::Escape,
        CaughtKey::Undo,
    ]
    .into_iter()
    .find(|key| wire_name(*key) == name)
}

impl Addon {
    pub(crate) async fn connect(session: &Connection) -> PlatformResult<Self> {
        Ok(Self {
            proxy: AddonBusProxy::builder(session)
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .map_err(unavailable)?,
            serial: Arc::default(),
            generation: Arc::default(),
            rewrite: Mutex::default(),
        })
    }

    /// The add-on's version, or `None` when it is not loaded in fcitx5.
    pub(crate) async fn version(&self) -> Option<String> {
        self.proxy.version().await.ok()
    }

    /// Whether keys can be caught in the field that is focused now.
    pub(crate) async fn can_catch(&self) -> bool {
        // Older add-ons report context metadata but cannot bind capture to it.
        self.focused_id().await.is_ok()
    }

    /// The input context focused now, to arm with [`Addon::catch`] once the field in it
    /// has been checked.
    pub(crate) async fn focused_id(&self) -> PlatformResult<String> {
        match self.proxy.focused_id().await {
            Ok(context) if !context.is_empty() => Ok(context),
            _ => Err(PlatformError::Unsupported),
        }
    }

    pub(crate) async fn begin_write(&self) -> PlatformResult<u64> {
        write_value(self.proxy.begin_write().await)
    }

    pub(crate) async fn write_revision(&self, token: u64) -> PlatformResult<u64> {
        write_value(self.proxy.write_revision(token).await)
    }

    /// Returns false while the frontend has yet to confirm the selection.
    pub(crate) async fn try_commit(&self, request: &CommitRequest<'_>) -> PlatformResult<Delivery> {
        let offset = |value| u32::try_from(value).map_err(|_| PlatformError::InvalidRange);
        let reply: zbus::Result<(bool, String)> = self
            .proxy
            .inner()
            .call(
                "GuardedCommit",
                &(
                    request.token,
                    request.min_revision,
                    offset(request.count)?,
                    offset(request.start)?,
                    offset(request.range.start)?,
                    offset(request.range.end)?,
                    request.expected,
                    request.replacement,
                ),
            )
            .await;
        let (written, reason) = match reply {
            Ok(reply) => reply,
            Err(error) => return Ok(Delivery::Unknown(unavailable(error))),
        };
        match reason.as_str() {
            _ if written => Ok(Delivery::Sent),
            "surrounding text pending" => Ok(Delivery::Pending),
            reason => Err(write_error(reason)),
        }
    }

    /// Catch these keys in `context`, while it has the focus, until the stream is dropped,
    /// it loses focus, the deadline passes, or the add-on goes away. Arming is the last
    /// thing this does: once it succeeds, every key the add-on keeps comes out of the
    /// stream.
    pub(crate) async fn catch(
        &self,
        context: &str,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        // A new subscription would miss a Tab already sent to the old one.
        // Renew the key list and deadline with ArmIn even when reusing it.
        let rewrite = keys.contains(&CaughtKey::Tab);
        if rewrite {
            let active = self.rewrite.lock().unwrap().upgrade();
            if let Some(active) = active.filter(|active| active.context == context) {
                self.arm(context, keys, deadline, Some(active.guard.clone()))
                    .await?;
                return Ok(active.stream());
            }
        }
        let events = self.listen().await?;
        let guard = self.arm(context, keys, deadline, None).await?;
        if rewrite {
            let capture = Arc::new(RewriteCapture {
                context: context.to_owned(),
                events: Mutex::new(events),
                guard,
            });
            *self.rewrite.lock().unwrap() = Arc::downgrade(&capture);
            return Ok(capture.stream());
        }
        Ok(events
            .map(move |key| {
                let _armed = &guard;
                key
            })
            .boxed())
    }

    async fn arm(
        &self,
        context: &str,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
        previous: Option<Arc<Release>>,
    ) -> PlatformResult<Arc<Release>> {
        let names = keys.iter().map(|key| wire_name(*key)).collect();
        let deadline = match deadline {
            Some(deadline) if keys.contains(&CaughtKey::Undo) => {
                deadline.checked_sub(UNDO_LEASE_MARGIN)
            }
            deadline => deadline,
        };
        // A restarted add-on does not know this context and refuses it.
        let context = context.to_owned();

        let serial = self.serial.clone().lock_owned().await;
        if previous
            .as_ref()
            .is_some_and(|guard| guard.mine != self.generation.load(Ordering::SeqCst))
        {
            return Err(PlatformError::Changed);
        }
        let guard = previous.unwrap_or_else(|| {
            Arc::new(Release {
                proxy: self.proxy.clone(),
                serial: self.serial.clone(),
                generation: self.generation.clone(),
                mine: self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            })
        });
        let (ready, result) = oneshot::channel();
        // Once started, finish the call even if the caller cancels. If the
        // caller has left by then, sending the result drops the release guard.
        tokio::spawn(async move {
            let _serial = serial;
            if !ready.is_closed() {
                let result = async {
                    match guard
                        .proxy
                        .arm_in(&context, names, deadline_us(deadline)?)
                        .await
                    {
                        Ok((true, _)) => Ok(guard),
                        Ok((false, _)) | Err(_) => Err(PlatformError::Unsupported),
                    }
                }
                .await;
                let _ = ready.send(result);
            }
        });
        result.await.map_err(|_| PlatformError::Unavailable)?
    }

    async fn listen(&self) -> PlatformResult<EventStream<CaughtKey>> {
        // Listen first so no key falls between arming and the first poll.
        let caught = self.proxy.receive_key_caught().await.map_err(unavailable)?;
        let disarmed = self.proxy.receive_disarmed().await.map_err(unavailable)?;
        let dbus = zbus::fdo::DBusProxy::new(self.proxy.inner().connection())
            .await
            .map_err(unavailable)?;
        let addon_name: zbus::names::BusName<'_> = "org.gram.Addon".try_into().unwrap();
        let owner_changed = dbus
            .receive_name_owner_changed_with_args(&[(0, "org.gram.Addon")])
            .await
            .map_err(unavailable)?;
        let owner = dbus
            .get_name_owner(addon_name)
            .await
            .map_err(|_| PlatformError::Unsupported)?;
        let lost_owner = owner_changed
            .filter_map(move |signal| {
                let owner = owner.clone();
                async move {
                    signal
                        .args()
                        .ok()
                        .filter(|args| args.old_owner().as_deref() == Some(owner.as_str()))
                        .map(|_| ())
                }
            })
            .boxed();
        let caught = caught.filter_map(|signal| async move {
            let args = signal.args().ok()?;
            parse(args.key()).map(Some)
        });
        let ended = futures::stream::select(disarmed.map(|_| ()), lost_owner).map(|()| None);
        // A key the add-on kept before it let go comes out first, never lost to the end.
        Ok(
            futures::stream::select_with_strategy(caught, ended, |_: &mut ()| PollNext::Left)
                .take_while(|key| futures::future::ready(key.is_some()))
                .filter_map(futures::future::ready)
                .boxed(),
        )
    }
}

fn deadline_us(deadline: Option<Instant>) -> PlatformResult<u64> {
    let Some(deadline) = deadline else {
        return Ok(0);
    };
    // Both clocks use CLOCK_MONOTONIC on Linux. Sample the wire clock first so
    // any time between the samples shortens the lease instead of extending it.
    let now = clock_gettime(ClockId::Monotonic);
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or(PlatformError::Unsupported)?;
    let uptime = Duration::new(now.tv_sec as u64, now.tv_nsec as u32);
    Ok(u64::try_from(uptime.saturating_add(remaining).as_micros()).unwrap_or(u64::MAX))
}

/// Disarms the add-on when its stream is dropped, unless a newer arming replaced it.
struct Release {
    proxy: AddonBusProxy<'static>,
    serial: Arc<tokio::sync::Mutex<()>>,
    generation: Arc<AtomicU64>,
    mine: u64,
}

impl Drop for Release {
    fn drop(&mut self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let proxy = self.proxy.clone();
        let serial = self.serial.clone();
        let generation = self.generation.clone();
        let mine = self.mine;
        runtime.spawn(async move {
            let _serial = serial.lock().await;
            if generation.load(Ordering::SeqCst) == mine {
                let _ = proxy.disarm().await;
            }
        });
    }
}

#[cfg(test)]
mod fcitx;

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        sync::Mutex,
        time::Duration,
    };

    use zbus::{connection::Builder, interface, object_server::SignalEmitter};

    use super::*;

    /// A private session bus, so tests never touch the user's.
    pub(crate) struct PrivateBus {
        daemon: Child,
        pub(super) address: String,
    }

    impl PrivateBus {
        pub(crate) fn start() -> Option<Self> {
            // No service directories: nothing on this bus can be started by activation,
            // so a client asking for a portal or a keyring starts nothing in your session.
            static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let config = std::env::temp_dir().join(format!(
                "g.bus.{}.{}.conf",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::write(
                &config,
                "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            )
            .ok()?;
            let daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn();
            let mut daemon = daemon.ok();
            let mut address = String::new();
            let read = daemon
                .as_mut()
                .and_then(|daemon| daemon.stdout.take())
                .and_then(|stdout| BufReader::new(stdout).read_line(&mut address).ok());
            let _ = std::fs::remove_file(&config);
            let daemon = daemon.filter(|_| read.is_some())?;
            Some(Self {
                daemon,
                address: address.trim().to_owned(),
            })
        }

        pub(crate) async fn connection(&self) -> Connection {
            self.connect_with_timeout(Duration::from_secs(2)).await
        }

        /// For the real fcitx5 tests only. The timeout is only a failure detector: a
        /// loaded machine can take seconds to start fcitx5's Pinyin engine. The fake
        /// add-on tests keep the short one so a hang fails quickly.
        pub(super) async fn slow_connection(&self) -> Connection {
            self.connect_with_timeout(Duration::from_secs(15)).await
        }

        async fn connect_with_timeout(&self, timeout: Duration) -> Connection {
            Builder::address(self.address.as_str())
                .unwrap()
                .method_timeout(timeout)
                .build()
                .await
                .unwrap()
        }
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    #[derive(Default)]
    struct FakeState {
        armed: Option<Vec<String>>,
        arms: usize,
        disarms: usize,
        refuse: bool,
        arm_reply: Option<tokio::sync::oneshot::Receiver<()>>,
        context: String,
        lease_us: u64,
    }

    struct FakeAddon(Arc<Mutex<FakeState>>);

    #[interface(name = "org.gram.Addon3")]
    impl FakeAddon {
        fn version(&self) -> String {
            "9.9.9".into()
        }

        fn focused_id(&self) -> String {
            let state = self.0.lock().unwrap();
            match state.refuse {
                true => String::new(),
                false => format!("context{}", state.context),
            }
        }

        async fn arm_in(
            &self,
            context: String,
            keys: Vec<String>,
            deadline_us: u64,
        ) -> (bool, String) {
            let reply = {
                let mut state = self.0.lock().unwrap();
                if state.refuse {
                    return (false, "no focused input context".into());
                }
                if context != format!("context{}", state.context) {
                    return (false, "focus changed".into());
                }
                state.lease_us = deadline_us;
                state.arms += 1;
                state.armed = Some(keys);
                state.arm_reply.take()
            };
            if let Some(reply) = reply {
                let _ = reply.await;
            }
            (true, "fake".into())
        }

        fn disarm(&self) {
            let mut state = self.0.lock().unwrap();
            state.disarms += 1;
            state.armed = None;
        }

        #[zbus(signal)]
        async fn key_caught(emitter: &SignalEmitter<'_>, key: String) -> zbus::Result<()>;
        #[zbus(signal)]
        async fn disarmed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    }

    async fn serve(bus: &PrivateBus) -> (Connection, Arc<Mutex<FakeState>>) {
        let state = Arc::default();
        let server = bus.connection().await;
        server
            .object_server()
            .at("/org/gram/Addon", FakeAddon(Arc::clone(&state)))
            .await
            .unwrap();
        server.request_name("org.gram.Addon").await.unwrap();
        (server, state)
    }

    async fn emit_key(server: &Connection, key: &str) {
        let emitter = SignalEmitter::new(server, "/org/gram/Addon").unwrap();
        FakeAddon::key_caught(&emitter, key.into()).await.unwrap();
    }

    async fn until(mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("condition not reached");
    }

    #[tokio::test]
    async fn arms_the_keys_and_reports_only_those_the_add_on_sends() {
        let Some(bus) = PrivateBus::start() else {
            eprintln!("dbus-daemon is missing: skipped");
            return;
        };
        let (server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        assert_eq!(addon.version().await.as_deref(), Some("9.9.9"));
        assert!(addon.can_catch().await);

        let mut keys = addon
            .catch("context", &[CaughtKey::Undo, CaughtKey::Escape], None)
            .await
            .unwrap();
        assert_eq!(
            state.lock().unwrap().armed.as_deref(),
            Some(&["undo".to_owned(), "escape".to_owned()][..])
        );

        emit_key(&server, "bogus").await;
        emit_key(&server, "undo").await;
        assert_eq!(keys.next().await, Some(CaughtKey::Undo));
        emit_key(&server, "escape").await;
        assert_eq!(keys.next().await, Some(CaughtKey::Escape));
    }

    #[tokio::test]
    async fn dropping_the_stream_disarms_the_add_on() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        let keys = addon
            .catch("context", &[CaughtKey::Undo], None)
            .await
            .unwrap();
        drop(keys);
        until(|| state.lock().unwrap().armed.is_none()).await;
        assert_eq!(state.lock().unwrap().disarms, 1);
    }

    #[tokio::test]
    async fn cancelling_before_the_arm_reply_disarms_the_add_on() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();
        let (reply, held) = tokio::sync::oneshot::channel();
        state.lock().unwrap().arm_reply = Some(held);
        let catching =
            tokio::spawn(async move { addon.catch("context", &[CaughtKey::Undo], None).await });
        until(|| state.lock().unwrap().armed.is_some()).await;

        catching.abort();
        assert!(catching.await.err().unwrap().is_cancelled());
        reply.send(()).unwrap();
        until(|| state.lock().unwrap().armed.is_none()).await;
    }

    #[tokio::test]
    async fn a_newer_arming_survives_the_drop_of_an_older_stream() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        let old = addon
            .catch("context", &[CaughtKey::Escape], None)
            .await
            .unwrap();
        let _new = addon
            .catch("context", &[CaughtKey::Undo], None)
            .await
            .unwrap();
        drop(old);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let state = state.lock().unwrap();
        assert_eq!(state.armed.as_deref(), Some(&["undo".to_owned()][..]));
        assert_eq!(state.disarms, 0);
    }

    #[tokio::test]
    async fn the_stream_ends_when_the_add_on_disarms_itself() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (server, _state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        let mut keys = addon
            .catch("context", &[CaughtKey::Undo], None)
            .await
            .unwrap();
        let emitter = SignalEmitter::new(&server, "/org/gram/Addon").unwrap();
        FakeAddon::disarmed(&emitter).await.unwrap();
        assert_eq!(keys.next().await, None);
    }

    #[tokio::test]
    async fn the_stream_ends_when_the_add_on_leaves_or_restarts_on_the_bus() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (server, _state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        let mut keys = addon
            .catch("context", &[CaughtKey::Enter], None)
            .await
            .unwrap();
        drop(server);
        let (_server2, _state2) = serve(&bus).await;
        let ended = tokio::time::timeout(Duration::from_secs(2), keys.next())
            .await
            .expect("stream must end when org.gram.Addon changes owner");
        assert_eq!(ended, None);
    }

    #[tokio::test]
    async fn an_older_add_on_cannot_report_safe_key_capture() {
        struct LegacyAddon;

        #[interface(name = "org.gram.Addon3")]
        impl LegacyAddon {
            fn version(&self) -> String {
                "0.4.4".into()
            }

            fn focused_context(&self) -> (bool, String, bool, bool, u32, u32) {
                (true, "fake".into(), true, false, 0, 0)
            }
        }

        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let server = bus.connection().await;
        server
            .object_server()
            .at("/org/gram/Addon", LegacyAddon)
            .await
            .unwrap();
        server.request_name("org.gram.Addon").await.unwrap();
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        assert_eq!(addon.version().await.as_deref(), Some("0.4.4"));
        assert!(!addon.can_catch().await);
    }

    #[tokio::test]
    async fn refuses_when_the_add_on_has_no_safe_focused_context() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        state.lock().unwrap().refuse = true;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        assert!(!addon.can_catch().await);
        assert!(matches!(
            addon.catch("context", &[CaughtKey::Undo], None).await,
            Err(PlatformError::Unsupported)
        ));
    }

    #[tokio::test]
    async fn reports_nothing_when_the_add_on_is_not_loaded() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let addon = Addon::connect(&bus.connection().await).await.unwrap();

        assert_eq!(addon.version().await, None);
        assert!(!addon.can_catch().await);
        assert!(matches!(
            addon.catch("context", &[CaughtKey::Undo], None).await,
            Err(PlatformError::Unsupported)
        ));
    }

    #[tokio::test]
    async fn a_context_that_lost_the_focus_is_not_armed() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();
        let checked = addon.focused_id().await.unwrap();

        state.lock().unwrap().context = "moved".into();

        assert!(matches!(
            addon.catch(&checked, &[CaughtKey::Undo], None).await,
            Err(PlatformError::Unsupported)
        ));
        assert_eq!(state.lock().unwrap().arms, 0);
    }

    #[tokio::test]
    async fn a_key_kept_while_the_arm_reply_is_late_still_comes_out_before_the_end() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();
        let (reply, held) = tokio::sync::oneshot::channel();
        state.lock().unwrap().arm_reply = Some(held);
        let catching =
            tokio::spawn(async move { addon.catch("context", &[CaughtKey::Undo], None).await });
        until(|| state.lock().unwrap().armed.is_some()).await;

        // The add-on intercepts already: it keeps a key and lets go, then answers.
        emit_key(&server, "undo").await;
        let emitter = SignalEmitter::new(&server, "/org/gram/Addon").unwrap();
        FakeAddon::disarmed(&emitter).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        reply.send(()).unwrap();

        let mut keys = catching.await.unwrap().unwrap();
        assert_eq!(keys.next().await, Some(CaughtKey::Undo));
        assert_eq!(keys.next().await, None);
    }

    #[tokio::test]
    async fn the_add_on_lets_go_of_undo_before_its_window_closes() {
        let Some(bus) = PrivateBus::start() else {
            return;
        };
        let (_server, state) = serve(&bus).await;
        let addon = Addon::connect(&bus.connection().await).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);

        let mut leases = Vec::new();
        for keys in [CaughtKey::Escape, CaughtKey::Undo] {
            let _held = addon
                .catch("context", &[keys], Some(deadline))
                .await
                .unwrap();
            leases.push(state.lock().unwrap().lease_us);
        }

        // The two arm calls sample the clocks at different times, so allow some drift.
        let earlier = Duration::from_micros(leases[0] - leases[1]);
        assert!(
            earlier > UNDO_LEASE_MARGIN - Duration::from_millis(50),
            "{earlier:?}"
        );
        assert!(
            earlier < UNDO_LEASE_MARGIN + Duration::from_millis(50),
            "{earlier:?}"
        );
    }

    #[test]
    fn key_names_round_trip() {
        for key in [
            CaughtKey::Enter,
            CaughtKey::ShiftEnter,
            CaughtKey::Tab,
            CaughtKey::Escape,
            CaughtKey::Undo,
        ] {
            assert_eq!(parse(wire_name(key)), Some(key));
        }
        assert_eq!(parse("ctrl-z"), None);
    }

    #[test]
    fn the_expected_version_is_a_plain_version_number() {
        let version = expected_version();
        assert!(!version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.'));
    }
}
