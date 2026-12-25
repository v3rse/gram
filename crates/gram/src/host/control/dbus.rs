use std::time::Duration;

use futures::StreamExt;
use zbus::{Connection, Error, connection::Builder, fdo::DBusProxy, proxy::CacheProperties};

use super::{ControlError, ControlHandler, FIX_REPLY_TIMEOUT, REPLY_TIMEOUT};

const BUS_NAME: &str = "org.gram.Gram";
// An older daemon can still own the bus name after an upgrade. Never hand a
// tester command to one that can send the focused text to another provider.
const OBJECT_PATH: &str = if cfg!(feature = "local-only") {
    "/org/gram/Gram/Local"
} else {
    "/org/gram/Gram"
};

struct Service<H>(H);

#[zbus::interface(name = "org.gram.Gram")]
impl<H: ControlHandler> Service<H> {
    async fn fix(&self) -> (bool, String) {
        self.0.fix().await
    }

    async fn review(&self) -> bool {
        self.0.review().await
    }

    async fn rewrite(&self) -> bool {
        self.0.rewrite().await
    }

    async fn open_settings(&self) -> bool {
        self.0.open_settings().await
    }

    async fn mute(&self) -> (bool, String) {
        self.0.mute().await
    }
}

#[zbus::proxy(interface = "org.gram.Gram", default_service = "org.gram.Gram")]
trait GramControl {
    fn fix(&self) -> zbus::Result<(bool, String)>;
    fn review(&self) -> zbus::Result<bool>;
    fn rewrite(&self) -> zbus::Result<bool>;
    fn open_settings(&self) -> zbus::Result<bool>;
    fn mute(&self) -> zbus::Result<(bool, String)>;
}

pub async fn open_session() -> Result<Connection, &'static str> {
    Builder::session()
        .map_err(|_| "Cannot connect to the session bus")?
        .method_timeout(Duration::from_secs(2))
        .build()
        .await
        .map_err(|_| "Cannot connect to the session bus")
}

pub async fn register(
    session: &Connection,
    handler: impl ControlHandler,
) -> Result<(), &'static str> {
    session
        .object_server()
        .at(OBJECT_PATH, Service(handler))
        .await
        .map_err(|_| "Cannot register gram's D-Bus interface")?;
    session
        .request_name(BUS_NAME)
        .await
        .map_err(|_| "Cannot claim gram's D-Bus name")
}

async fn client_session(timeout: Duration) -> Result<Connection, ControlError> {
    Builder::session()
        .map_err(|_| ControlError::NoDaemon)?
        .method_timeout(timeout)
        .build()
        .await
        .map_err(|_| ControlError::NoDaemon)
}

async fn client(timeout: Duration) -> Result<GramControlProxy<'static>, ControlError> {
    let session = client_session(timeout).await?;
    GramControlProxy::builder(&session)
        .path(OBJECT_PATH)
        .map_err(classify)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(classify)
}

/// Wait until a daemon claims `org.gram.Gram` on the session bus, or until `timeout` expires.
pub async fn wait_for_daemon(timeout: Duration) -> Result<(), ControlError> {
    let session = client_session(REPLY_TIMEOUT).await?;
    let dbus = DBusProxy::new(&session)
        .await
        .map_err(|_| ControlError::NoDaemon)?;
    let mut changes = dbus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await
        .map_err(|_| ControlError::NoDaemon)?;
    let bus_name: zbus::names::BusName<'_> = BUS_NAME.try_into().unwrap();
    if dbus.name_has_owner(bus_name).await.unwrap_or(false) {
        return Ok(());
    }
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, changes.next()).await {
            Ok(Some(signal)) => {
                if signal.args().is_ok_and(|args| args.new_owner().is_some()) {
                    return Ok(());
                }
            }
            Ok(None) | Err(_) => return Err(ControlError::NoDaemon),
        }
    }
}

pub async fn fix() -> Result<(bool, String), ControlError> {
    client(FIX_REPLY_TIMEOUT)
        .await?
        .fix()
        .await
        .map_err(classify)
}

pub async fn review() -> Result<bool, ControlError> {
    client(REPLY_TIMEOUT)
        .await?
        .review()
        .await
        .map_err(classify)
}

pub async fn rewrite() -> Result<bool, ControlError> {
    client(REPLY_TIMEOUT)
        .await?
        .rewrite()
        .await
        .map_err(classify)
}

pub async fn open_settings() -> Result<bool, ControlError> {
    client(REPLY_TIMEOUT)
        .await?
        .open_settings()
        .await
        .map_err(classify)
}

pub async fn mute() -> Result<(bool, String), ControlError> {
    client(REPLY_TIMEOUT).await?.mute().await.map_err(classify)
}

fn classify(error: Error) -> ControlError {
    use zbus::fdo::Error as Fdo;
    let no_daemon = match error {
        Error::Unsupported => true,
        Error::FDO(error) => {
            matches!(*error, Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_))
        }
        Error::MethodError(name, ..) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
        ),
        _ => false,
    };
    if no_daemon {
        ControlError::NoDaemon
    } else {
        ControlError::NoReply
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_daemon_falls_back_to_editing_the_file() {
        let missing = Error::MethodError(
            "org.freedesktop.DBus.Error.ServiceUnknown"
                .try_into()
                .unwrap(),
            None,
            zbus::message::Message::method_call("/", "Ping")
                .unwrap()
                .build(&())
                .unwrap(),
        );
        assert_eq!(classify(missing), ControlError::NoDaemon);
        assert_eq!(classify(Error::Unsupported), ControlError::NoDaemon);
        assert_eq!(classify(Error::InvalidReply), ControlError::NoReply);
        assert_eq!(
            classify(Error::InputOutput(std::io::Error::other("lost").into())),
            ControlError::NoReply
        );
    }
}
