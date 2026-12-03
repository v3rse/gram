//! AT-SPI events as gram's `Invalidation` stream. Events carry no text out of this module.

use std::sync::{Arc, Mutex};

use atspi_proxies::registry::RegistryProxy;
use futures::{StreamExt, stream};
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

/// The object that last gained focus, as its bus name and path. `None` until the
/// first focus event.
#[derive(Clone, PartialEq, Eq)]
struct Source {
    sender: OwnedUniqueName,
    path: String,
}

/// Ask the accessibility registry for text and focus events and turn them into
/// `Focus` and `Text` invalidations.
///
/// Text events reach the stream only from the focused object, so background text
/// changes in a page or chat window do not wake gram. The event body is never read:
/// a text-changed signal carries the typed text, and gram does not need it.
///
/// The registry keeps this watch's registrations for as long as `bus` stays open, so the
/// stream owns the connection and drops it with the watch.
pub(crate) async fn watch(bus: Connection) -> PlatformResult<EventStream<Invalidation>> {
    let registry = RegistryProxy::builder(&bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(unavailable)?;
    for event in ["object:text-changed", "object:state-changed"] {
        registry.register_event(event).await.map_err(unavailable)?;
    }
    let texts = signals(&bus, "TextChanged").await?;
    let states = signals(&bus, "StateChanged").await?;

    let focused = Arc::new(Mutex::new(None::<Source>));
    let events = stream::select(
        texts.map(|message| (Kind::Text, message)),
        states.map(|message| (Kind::State, message)),
    )
    .filter_map(move |(kind, message)| {
        let _bus = &bus;
        let focused = focused.clone();
        async move {
            let message = message.ok()?;
            let header = message.header();
            let source = Source {
                sender: header.sender()?.to_owned().into(),
                path: header.path()?.to_string(),
            };
            match kind {
                Kind::Text => {
                    let focused = focused.lock().unwrap();
                    (focused.as_ref().is_none_or(|focused| *focused == source))
                        .then_some(Invalidation::Text)
                }
                Kind::State => {
                    // Only the first two fields: the state's name and whether it is set.
                    let (state, set) = state_change(&message)?;
                    let mut focused = focused.lock().unwrap();
                    match state.as_str() {
                        "focused" if set => *focused = Some(source),
                        "focused" if focused.as_ref() == Some(&source) => *focused = None,
                        // A window losing focus moves focus away from its field, too.
                        "active" if !set => *focused = None,
                        "focused" | "active" => {}
                        _ => return None,
                    }
                    Some(Invalidation::Focus)
                }
            }
        }
    });
    Ok(events.boxed())
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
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
    async fn registrations_end_with_the_watch() {
        let Some(bus) = PrivateBus::start().await else {
            eprintln!("skipped: at-spi2-core is not installed");
            return;
        };
        let atspi = Atspi::connect(&bus.session).await.unwrap();
        assert!(bus.registrations().await.is_empty());

        for _ in 0..2 {
            let stream = atspi.watch().await.unwrap();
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
}
