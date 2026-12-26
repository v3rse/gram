//! AT-SPI events as gram's `Invalidation` stream. Events carry no text out of this module.

use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};

use atspi_proxies::{
    accessible::AccessibleProxy,
    common::{State, object_ref::ObjectRefOwned},
    registry::RegistryProxy,
};
use futures::{Stream, StreamExt, stream};
use gram_core::{
    Invalidation,
    platform::{EventStream, PlatformError, PlatformResult},
};
use zbus::{
    Connection, MatchRule, MessageStream, message::Type, names::OwnedUniqueName,
    proxy::CacheProperties,
};

use crate::atspi::unavailable;

const OBJECT_EVENTS: &str = "org.a11y.atspi.Event.Object";
/// Maximum parent hops when verifying that a rich-text child (`<p>` / `<div>`) belongs
/// to the currently focused editable container.
const MAX_DESCENDANT_DEPTH: usize = 8;

/// An AT-SPI object as its bus name and object path.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Source {
    sender: OwnedUniqueName,
    path: String,
}

#[derive(Default)]
struct FocusState {
    /// The object that last gained `State::Focused`. `None` until the first focus event.
    focused: Option<Source>,
    /// The last verified editable descendant of `focused` (such as an active `<p>` inside
    /// a `contenteditable` editor), cached so typing there avoids repeated parent lookups.
    active_descendant: Option<Source>,
    /// Incremented on every focus/active transition so a slower `focus()` lookup cannot
    /// overwrite a newer AT-SPI event.
    epoch: u64,
    active_watches: usize,
    release_settings: Option<tokio::sync::oneshot::Sender<()>>,
}

#[derive(Debug, PartialEq, Eq)]
enum TextAction {
    Emit,
    CheckDescendant(Source),
    Ignore,
}

impl FocusState {
    fn on_state_change(&mut self, source: Source, name: &str, set: bool) -> bool {
        match name {
            "focused" if set => {
                self.focused = Some(source);
                self.active_descendant = None;
                self.epoch += 1;
                true
            }
            "focused" if self.focused.as_ref() == Some(&source) => {
                self.focused = None;
                self.active_descendant = None;
                self.epoch += 1;
                true
            }
            // A window losing focus moves focus away from its field only when the
            // tracked field belongs to that same bus connection.
            "active" if !set => {
                if self
                    .focused
                    .as_ref()
                    .is_some_and(|focused| focused.sender == source.sender)
                {
                    self.focused = None;
                    self.active_descendant = None;
                    self.epoch += 1;
                }
                true
            }
            "focused" | "active" => true,
            _ => false,
        }
    }

    fn text_action(&self, source: &Source) -> TextAction {
        match &self.focused {
            None => TextAction::Emit,
            Some(focused) if focused == source => TextAction::Emit,
            Some(_) if self.active_descendant.as_ref() == Some(source) => TextAction::Emit,
            Some(focused) if focused.sender == source.sender => {
                TextAction::CheckDescendant(focused.clone())
            }
            Some(_) => TextAction::Ignore,
        }
    }
}

/// Shared focus tracking between the active AT-SPI event watch and `LinuxPlatform::focus`.
#[derive(Clone, Default)]
pub(crate) struct FocusTracker(Arc<Mutex<FocusState>>);

impl FocusTracker {
    /// Dropping the last registration destroys the AccessKit objects we just
    /// identified. Keep them alive through placement until the regular watch
    /// takes over. Bound the wait in case the command is cancelled first.
    pub(crate) fn keep_settings_until_watch(&self, registration: Connection) {
        let (send, ready) = tokio::sync::oneshot::channel();
        let mut state = self.0.lock().unwrap();
        if state.active_watches > 0 {
            return;
        }
        state.release_settings = Some(send);
        tokio::spawn(async move {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), ready).await;
            drop(registration);
        });
    }

    pub(crate) fn watching(&self) -> bool {
        self.0.lock().unwrap().active_watches > 0
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.0.lock().unwrap().epoch
    }

    /// Resync the tracked focus owner when `focus()` confirms a readable field and no
    /// newer AT-SPI focus/active signal arrived while `focus()` ran.
    pub(crate) fn sync_focused(
        &self,
        epoch: u64,
        focus_owner: &ObjectRefOwned,
        active_descendant: Option<&ObjectRefOwned>,
    ) {
        let Some(owner) = Source::from_object_ref(focus_owner) else {
            return;
        };
        let descendant = active_descendant
            .and_then(Source::from_object_ref)
            .filter(|child| child.sender == owner.sender);
        self.sync_focused_source(epoch, owner, descendant);
    }

    fn sync_focused_source(&self, epoch: u64, owner: Source, descendant: Option<Source>) {
        let mut guard = self.0.lock().unwrap();
        if guard.active_watches == 0 || guard.epoch != epoch {
            return;
        }
        if guard.focused.as_ref() != Some(&owner) {
            guard.focused = Some(owner);
            guard.active_descendant = descendant;
        } else if guard.active_descendant.is_none() {
            guard.active_descendant = descendant;
        }
    }

    fn acquire(&self) -> WatchGuard {
        let mut guard = self.0.lock().unwrap();
        if guard.active_watches == 0 {
            guard.focused = None;
            guard.active_descendant = None;
        }
        guard.active_watches += 1;
        if let Some(release) = guard.release_settings.take() {
            let _ = release.send(());
        }
        WatchGuard(self.clone())
    }
}

impl Source {
    fn from_object_ref(object: &ObjectRefOwned) -> Option<Self> {
        let sender = OwnedUniqueName::try_from(object.name_as_str()?.to_owned()).ok()?;
        Some(Self {
            sender,
            path: object.path_as_str().to_owned(),
        })
    }
}

struct WatchGuard(FocusTracker);

impl Drop for WatchGuard {
    fn drop(&mut self) {
        let mut guard = self.0.0.lock().unwrap();
        guard.active_watches = guard.active_watches.saturating_sub(1);
        if guard.active_watches == 0 {
            guard.focused = None;
            guard.active_descendant = None;
        }
    }
}

struct TrackedStream {
    stream: EventStream<Invalidation>,
    _guard: WatchGuard,
}

impl Stream for TrackedStream {
    type Item = Invalidation;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.stream).poll_next(cx)
    }
}

/// Ask the accessibility registry for text, caret and focus events and turn them into
/// `Focus` and `Text` invalidations.
///
/// Text events reach the stream only from the focused object or an editable descendant
/// of it (such as a `<p>` inside a rich `contenteditable` editor), so background text
/// changes in a page or chat window do not wake gram. Caret moves between editable
/// descendants of the focused container emit `Invalidation::Focus`. No event body is
/// read for text or caret signals, so typed text never enters this module.
///
/// The registry keeps this watch's registrations for as long as `bus` stays open, so the
/// stream owns the connection and drops it with the watch.
pub(crate) async fn watch(
    bus: Connection,
    tracker: FocusTracker,
) -> PlatformResult<EventStream<Invalidation>> {
    let registry = RegistryProxy::builder(&bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(unavailable)?;
    for event in [
        "object:text-changed",
        "object:text-caret-moved",
        "object:state-changed",
    ] {
        registry.register_event(event).await.map_err(unavailable)?;
    }
    let texts = signals(&bus, "TextChanged").await?;
    let carets = signals(&bus, "TextCaretMoved").await?;
    let states = signals(&bus, "StateChanged").await?;

    let watch_guard = tracker.acquire();
    let state = tracker.0.clone();
    let events = stream::select(
        stream::select(
            texts.map(|message| (Kind::Text, message)),
            carets.map(|message| (Kind::Caret, message)),
        ),
        states.map(|message| (Kind::State, message)),
    )
    .filter_map(move |(kind, message)| {
        let bus = bus.clone();
        let state = state.clone();
        async move {
            let message = message.ok()?;
            let header = message.header();
            let source = Source {
                sender: header.sender()?.to_owned().into(),
                path: header.path()?.to_string(),
            };
            match kind {
                Kind::Text => {
                    let candidate_parent = {
                        let guard = state.lock().unwrap();
                        match guard.text_action(&source) {
                            TextAction::Emit => return Some(Invalidation::Text),
                            TextAction::CheckDescendant(parent) => parent,
                            TextAction::Ignore => return None,
                        }
                    };
                    if is_editable_descendant(&bus, &source, &candidate_parent).await {
                        let mut guard = state.lock().unwrap();
                        if guard.focused.as_ref() == Some(&candidate_parent) {
                            guard.active_descendant = Some(source);
                            return Some(Invalidation::Text);
                        }
                    }
                    None
                }
                Kind::Caret => {
                    let candidate_parent = {
                        let guard = state.lock().unwrap();
                        match &guard.focused {
                            Some(focused)
                                if focused.sender == source.sender
                                    && *focused != source
                                    && guard.active_descendant.as_ref() != Some(&source) =>
                            {
                                focused.clone()
                            }
                            _ => return None,
                        }
                    };
                    if is_editable_descendant(&bus, &source, &candidate_parent).await {
                        let mut guard = state.lock().unwrap();
                        if guard.focused.as_ref() == Some(&candidate_parent)
                            && guard.active_descendant.as_ref() != Some(&source)
                        {
                            guard.active_descendant = Some(source);
                            return Some(Invalidation::Focus);
                        }
                    }
                    None
                }
                Kind::State => {
                    // Only the first two fields: the state's name and whether it is set.
                    let (name, set) = state_change(&message)?;
                    state
                        .lock()
                        .unwrap()
                        .on_state_change(source, &name, set)
                        .then_some(Invalidation::Focus)
                }
            }
        }
    });
    Ok(TrackedStream {
        stream: events.boxed(),
        _guard: watch_guard,
    }
    .boxed())
}

async fn is_editable_descendant(bus: &Connection, child: &Source, ancestor: &Source) -> bool {
    if child.sender != ancestor.sender {
        return false;
    }
    let Ok(proxy) = AccessibleProxy::builder(bus)
        .destination(child.sender.clone())
        .and_then(|builder| builder.path(child.path.clone()))
    else {
        return false;
    };
    let Ok(proxy) = proxy.cache_properties(CacheProperties::No).build().await else {
        return false;
    };
    let Ok(states) = proxy.get_state().await else {
        return false;
    };
    if !states.contains(State::Editable) || states.contains(State::ReadOnly) {
        return false;
    }
    let mut current_path = child.path.clone();
    for _ in 0..MAX_DESCENDANT_DEPTH {
        let Ok(node) = AccessibleProxy::builder(bus)
            .destination(child.sender.clone())
            .and_then(|builder| builder.path(current_path.clone()))
        else {
            return false;
        };
        let Ok(node) = node.cache_properties(CacheProperties::No).build().await else {
            return false;
        };
        let Ok(parent) = node.parent().await else {
            return false;
        };
        if parent.is_null() {
            return false;
        }
        let parent_path = parent.path_as_str();
        if parent_path == ancestor.path {
            return true;
        }
        if parent_path == current_path {
            return false;
        }
        current_path = parent_path.to_owned();
    }
    false
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Caret,
    State,
}

async fn signals(bus: &Connection, member: &str) -> PlatformResult<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(OBJECT_EVENTS)
        .map_err(unavailable)?
        .member(member)
        .map_err(unavailable)?
        .build();
    MessageStream::for_match_rule(rule, bus, Some(256))
        .await
        .map_err(|_| PlatformError::Unavailable)
}

fn state_change(message: &zbus::Message) -> Option<(String, bool)> {
    let body = message.body();
    // `siiva{sv}` for most toolkits, `siiv(so)` for older Qt. Both start the same way.
    let (state, set, _detail2): (String, i32, i32) = body.deserialize_unchecked().ok()?;
    Some((state, set != 0))
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        path::{Path, PathBuf},
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    use atspi_proxies::bus::BusProxy;
    use zbus::{connection::Builder, fdo::DBusProxy};

    use super::*;
    use crate::atspi::Atspi;

    const LAUNCHER: &str = "/usr/lib/at-spi-bus-launcher";
    const REGISTRYD: &str = "/usr/lib/at-spi2-registryd";
    const DBUS_DAEMON: &str = "/usr/bin/dbus-daemon";

    /// A private session bus with its own accessibility bus and registry, so the test
    /// never touches the user's desktop. Everything it starts is stopped on drop.
    struct PrivateBus {
        children: Vec<Child>,
        dir: PathBuf,
        session: Connection,
        a11y: Connection,
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl PrivateBus {
        /// `None` when the system has no at-spi2-core to run.
        async fn start() -> Option<Self> {
            if ![LAUNCHER, REGISTRYD, DBUS_DAEMON]
                .iter()
                .all(|path| Path::new(path).exists())
            {
                return None;
            }
            let dir = std::env::temp_dir().join(format!("gram-linux-bus-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let config = dir.join("session.conf");
            std::fs::write(
                &config,
                "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            )
            .unwrap();
            let mut guard = Cleanup(Vec::new(), dir.clone());

            let mut daemon = Command::new(DBUS_DAEMON)
                .arg(format!("--config-file={}", config.display()))
                .args(["--print-address", "--nofork"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let address = address.trim().to_owned();
            guard.0.push(daemon);

            let isolated = |program: &str| {
                let mut command = Command::new(program);
                command
                    .env("GSETTINGS_BACKEND", "memory")
                    .env_remove("DISPLAY")
                    .env_remove("WAYLAND_DISPLAY")
                    .env_remove("AT_SPI_BUS_ADDRESS")
                    .env("DBUS_SESSION_BUS_ADDRESS", &address)
                    .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                command
            };
            guard.0.push(isolated(LAUNCHER).spawn().unwrap());

            let session = Builder::address(address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let a11y_address =
                wait_for(|| async { BusProxy::new(&session).await.ok()?.get_address().await.ok() })
                    .await?;
            guard.0.push(
                isolated(REGISTRYD)
                    .env("AT_SPI_BUS_ADDRESS", &a11y_address)
                    .spawn()
                    .unwrap(),
            );
            let a11y = Builder::address(a11y_address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            let registry = DBusProxy::new(&a11y).await.unwrap();
            wait_for(|| async {
                registry
                    .name_has_owner("org.a11y.atspi.Registry".try_into().unwrap())
                    .await
                    .ok()
                    .filter(|owned| *owned)
            })
            .await?;

            let children = std::mem::take(&mut guard.0);
            let dir = std::mem::take(&mut guard.1);
            Some(Self {
                children,
                dir,
                session,
                a11y,
            })
        }

        /// Event registrations the registry holds, as `(client, event)`.
        async fn registrations(&self) -> Vec<(String, String)> {
            RegistryProxy::builder(&self.a11y)
                .cache_properties(CacheProperties::No)
                .build()
                .await
                .unwrap()
                .registered_events()
                .await
                .unwrap()
                .into_iter()
                .map(|(client, event)| (client.to_string(), event))
                .collect()
        }

        /// Wait for the registry to hold no registrations at all.
        async fn wait_until_clean(&self) -> Vec<(String, String)> {
            let started = Instant::now();
            loop {
                let held = self.registrations().await;
                if held.is_empty() || started.elapsed() > Duration::from_secs(3) {
                    return held;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }

    /// Stops what it holds if setup fails part way.
    struct Cleanup(Vec<Child>, PathBuf);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            for child in &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    async fn wait_for<T, F: Future<Output = Option<T>>>(mut probe: impl FnMut() -> F) -> Option<T> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Some(found) = probe().await {
                return Some(found);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        None
    }

    #[tokio::test]
    async fn registrations_end_with_discovery_or_the_watch() {
        let Some(bus) = PrivateBus::start().await else {
            eprintln!("skipped: at-spi2-core is not installed");
            return;
        };
        let atspi = Atspi::connect(&bus.session).await.unwrap();
        assert!(bus.registrations().await.is_empty());
        for setting in [None, Some(false)] {
            assert!(atspi.request_active_state(setting).await.unwrap().is_none());
            assert!(bus.registrations().await.is_empty());
        }
        let registration = atspi
            .request_active_state(Some(true))
            .await
            .unwrap()
            .unwrap();
        let held = bus.registrations().await;
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].0, registration.unique_name().unwrap().as_str());
        assert_eq!(held[0].1, "Object:StateChanged:Active");
        drop(registration);
        assert!(bus.wait_until_clean().await.is_empty());

        for _ in 0..2 {
            let stream = atspi.watch(FocusTracker::default()).await.unwrap();
            assert!(
                !bus.registrations().await.is_empty(),
                "a live watch must be registered"
            );
            drop(stream);
            let left = bus.wait_until_clean().await;
            assert!(
                left.is_empty(),
                "registrations left after the watch: {left:?}"
            );
        }
    }

    #[tokio::test]
    async fn settings_registration_ends_on_watch_handoff_or_cancelled_discovery() {
        let Some(bus) = PrivateBus::start().await else {
            eprintln!("skipped: at-spi2-core is not installed");
            return;
        };
        let atspi = Atspi::connect(&bus.session).await.unwrap();
        let tracker = FocusTracker::default();
        for start_watch in [true, false] {
            let registration = atspi
                .request_active_state(Some(true))
                .await
                .unwrap()
                .unwrap();
            tracker.keep_settings_until_watch(registration);
            assert_eq!(bus.registrations().await.len(), 1);
            if start_watch {
                let stream = atspi.watch(tracker.clone()).await.unwrap();
                wait_for(|| async { (bus.registrations().await.len() == 3).then_some(()) })
                    .await
                    .expect("only the watch registrations remain");
                drop(stream);
            }
            assert!(bus.wait_until_clean().await.is_empty());
        }
    }

    fn source(sender: &str, path: &str) -> Source {
        Source {
            sender: OwnedUniqueName::try_from(sender).unwrap(),
            path: path.to_owned(),
        }
    }

    #[test]
    fn inactive_window_from_another_sender_keeps_current_focus() {
        let mut state = FocusState::default();
        let composer = source(":1.6", "/org/a11y/atspi/accessible/4");
        let stream_msg = source(":1.6", "/org/a11y/atspi/accessible/15");
        let other_win = source(":1.7", "/org/a11y/atspi/accessible/3");

        assert!(state.on_state_change(composer.clone(), "focused", true));
        // Another window becoming inactive moments later must not wipe :1.6's focus.
        assert!(state.on_state_change(other_win, "active", false));
        assert_eq!(state.focused.as_ref(), Some(&composer));
        assert_eq!(state.text_action(&composer), TextAction::Emit);
        assert_eq!(
            state.text_action(&stream_msg),
            TextAction::CheckDescendant(composer.clone())
        );

        // The same sender becoming inactive still clears its own focus.
        assert!(state.on_state_change(
            source(":1.6", "/org/a11y/atspi/accessible/2"),
            "active",
            false
        ));
        assert_eq!(state.focused, None);
    }

    #[test]
    fn focus_tracker_heals_stale_focus_without_clobbering_newer_events() {
        let tracker = FocusTracker::default();
        let _guard = tracker.acquire();
        let composer = source(":1.6", "/org/a11y/atspi/accessible/4");
        let para = source(":1.6", "/org/a11y/atspi/accessible/14");
        let transient = source(":1.6", "/org/a11y/atspi/accessible/16");

        let before = tracker.epoch();
        // A transient focus event advanced the epoch while focus() was running: do not clobber.
        assert!(
            tracker
                .0
                .lock()
                .unwrap()
                .on_state_change(transient.clone(), "focused", true)
        );
        tracker.sync_focused_source(before, composer.clone(), Some(para.clone()));
        assert_eq!(tracker.0.lock().unwrap().focused.as_ref(), Some(&transient));

        // When no newer state event arrived, sync_focused_source heals back to the true focus owner.
        let current = tracker.epoch();
        tracker.sync_focused_source(current, composer.clone(), Some(para.clone()));
        let guard = tracker.0.lock().unwrap();
        assert_eq!(guard.focused.as_ref(), Some(&composer));
        assert_eq!(guard.active_descendant.as_ref(), Some(&para));
    }
}
