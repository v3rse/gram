//! API keys on Linux: the Secret Service when it answers, otherwise a `0600` file.
//!
//! Tests talk to a fake Secret Service on a private bus, or write the file in a
//! temporary directory. They never open the user's keyring.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use futures::StreamExt;
use gram_core::platform::{KeyringStatus, PlatformError, PlatformResult, SecretStore};
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    zvariant::{OwnedObjectPath, OwnedValue, Str},
};

const SERVICE: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE_IFACE: &str = "org.freedesktop.Secret.Service";
const COLLECTION_IFACE: &str = "org.freedesktop.Secret.Collection";
const PROMPT_IFACE: &str = "org.freedesktop.Secret.Prompt";
const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
/// gnome-keyring's binary keyring. Anything else that starts as a key file has no password.
const BINARY_HEADER: &[u8] = b"GnomeKeyring\n\r\0\n";

type DbusSecret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

/// The session bus plus the two places a key can live.
pub(crate) struct HostSecrets {
    connection: Connection,
    file: Option<PathBuf>,
    keyrings_dir: Option<PathBuf>,
}

impl HostSecrets {
    /// The real session. The secrets file is `…/gram/secrets`. To see whether
    /// gnome-keyring's default keyring has a password, this reads the whole `default`
    /// name file (at most 128 bytes) and then 16 bytes of that keyring's header.
    /// It never reads a stored key.
    pub(crate) fn for_session(connection: Connection) -> Self {
        Self {
            connection,
            file: secrets_file(),
            keyrings_dir: keyrings_dir(),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(connection: Connection, file: PathBuf, keyrings_dir: PathBuf) -> Self {
        Self {
            connection,
            file: Some(file),
            keyrings_dir: Some(keyrings_dir),
        }
    }

    pub(crate) async fn status(&self) -> PlatformResult<KeyringStatus> {
        match default_collection(&self.connection).await {
            Ok(_) => {
                let owner = secret_service_owner(&self.connection).await;
                Ok(KeyringStatus {
                    available: true,
                    no_password: self
                        .keyrings_dir
                        .as_deref()
                        .and_then(|dir| keyring_has_no_password(dir, owner.as_deref())),
                })
            }
            Err(_) => Ok(KeyringStatus {
                available: false,
                no_password: None,
            }),
        }
    }

    pub(crate) async fn store(
        &self,
        store: SecretStore,
        id: &str,
        value: &str,
    ) -> PlatformResult<()> {
        match store {
            SecretStore::Keyring => store_keyring(&self.connection, id, value).await,
            SecretStore::File => store_file(
                self.file.as_deref().ok_or(PlatformError::Unavailable)?,
                id,
                value,
            ),
        }
    }

    pub(crate) async fn read(
        &self,
        store: SecretStore,
        id: &str,
    ) -> PlatformResult<Option<String>> {
        match store {
            SecretStore::Keyring => read_keyring(&self.connection, id).await,
            SecretStore::File => {
                read_file(self.file.as_deref().ok_or(PlatformError::Unavailable)?, id)
            }
        }
    }
}

fn secrets_file() -> Option<PathBuf> {
    crate::xdg_dir("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("gram").join("secrets"))
}

fn keyrings_dir() -> Option<PathBuf> {
    crate::xdg_dir("XDG_DATA_HOME", ".local/share").map(|dir| dir.join("keyrings"))
}

/// `Some(true)` when gnome-keyring owns `org.freedesktop.secrets` and its default
/// keyring file is the plain-text format written for a keyring with no password.
/// KeePassXC and KWallet are not asked. The whole `default` name file is read, at
/// most 128 bytes, then 16 bytes of the keyring header. A stored key is never read.
pub(crate) fn keyring_has_no_password(keyrings_dir: &Path, owner: Option<&str>) -> Option<bool> {
    if !owner.is_some_and(is_gnome_keyring) {
        return None;
    }
    let name = read_prefix(&keyrings_dir.join("default"), 129)?;
    if name.len() > 128 {
        return None;
    }
    let name = std::str::from_utf8(&name).ok()?.trim();
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name.contains("..") {
        return None;
    }
    let mut file = fs::File::open(keyrings_dir.join(format!("{name}.keyring"))).ok()?;
    let mut header = [0u8; 16];
    let read = file.read(&mut header).ok()?;
    if header[..read].starts_with(BINARY_HEADER) {
        Some(false)
    } else if header[..read].starts_with(b"[keyring]") {
        Some(true)
    } else {
        None
    }
}

/// At most `max` bytes. A longer file is still reported by length, so the caller
/// can refuse it without reading the rest.
fn read_prefix(path: &Path, max: usize) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    let mut buf = vec![0; max];
    let read = file.read(&mut buf).ok()?;
    buf.truncate(read);
    Some(buf)
}

fn is_gnome_keyring(owner: &str) -> bool {
    let base = owner.split('\0').next().unwrap_or(owner).trim();
    let base = base.rsplit(['/', '\\']).next().unwrap_or(base);
    base.starts_with("gnome-keyring")
}

/// The process that owns `org.freedesktop.secrets`, as its executable name.
/// Nothing here reads a secret.
async fn secret_service_owner(connection: &Connection) -> Option<String> {
    let proxy = DBusProxy::new(connection).await.ok()?;
    let owner = proxy.get_name_owner(SERVICE.try_into().ok()?).await.ok()?;
    let pid = proxy
        .get_connection_unix_process_id(zbus::names::BusName::from(owner))
        .await
        .ok()?;
    process_name(pid)
}

fn process_name(pid: u32) -> Option<String> {
    let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let first = cmdline.split(|byte| *byte == 0).next().unwrap_or(&[]);
    if !first.is_empty() {
        let text = String::from_utf8_lossy(first);
        return Some(text.rsplit('/').next().unwrap_or(&text).to_owned());
    }
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let comm = comm.trim();
    (!comm.is_empty()).then(|| comm.to_owned())
}

fn store_file(path: &Path, id: &str, value: &str) -> PlatformResult<()> {
    let _lock = gram_core::lock_parent(path).map_err(|_| PlatformError::Unavailable)?;
    let mut map = load_map(path)?;
    map.insert(id.to_owned(), value.to_owned());
    write_map(path, &map)
}

fn read_file(path: &Path, id: &str) -> PlatformResult<Option<String>> {
    Ok(load_map(path)?.remove(id))
}

fn load_map(path: &Path) -> PlatformResult<BTreeMap<String, String>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| PlatformError::Unavailable),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(_) => Err(PlatformError::Unavailable),
    }
}

fn write_map(path: &Path, map: &BTreeMap<String, String>) -> PlatformResult<()> {
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|_| PlatformError::Unavailable)?;
    for _ in 0..8 {
        let tmp = unique_temp(dir, path);
        match write_temp(&tmp, path, map) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                let _ = fs::remove_file(&tmp);
                return Err(PlatformError::Unavailable);
            }
        }
    }
    Err(PlatformError::Unavailable)
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_temp(dir: &Path, path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("secrets");
    let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

fn write_temp(tmp: &Path, path: &Path, map: &BTreeMap<String, String>) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(tmp)?;
    let bytes = serde_json::to_vec(map).map_err(io::Error::other)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(path, permissions)
}

fn attributes(id: &str) -> HashMap<String, String> {
    HashMap::from([
        ("application".into(), "gram".into()),
        ("provider".into(), id.into()),
    ])
}

fn properties(id: &str) -> HashMap<String, OwnedValue> {
    let mut properties = HashMap::new();
    properties.insert(
        "org.freedesktop.Secret.Item.Label".into(),
        OwnedValue::from(Str::from(format!("gram {id}"))),
    );
    properties.insert(
        "org.freedesktop.Secret.Item.Attributes".into(),
        OwnedValue::from(attributes(id)),
    );
    properties
}

async fn dbus_call<B, T>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> PlatformResult<T>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    T: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let reply = connection
        .call_method(Some(SERVICE), path, Some(interface), method, body)
        .await
        .map_err(|error| {
            if keyring_missing(&error) {
                PlatformError::KeyringUnavailable
            } else if matches!(
                &error,
                zbus::Error::MethodError(name, ..)
                    if name.as_str() == "org.freedesktop.Secret.Error.IsLocked"
            ) {
                PlatformError::KeyringLocked
            } else {
                PlatformError::Unavailable
            }
        })?;
    reply
        .body()
        .deserialize()
        .map_err(|_| PlatformError::Unavailable)
}

async fn complete_prompt(connection: &Connection, prompt: &OwnedObjectPath) -> PlatformResult<()> {
    let proxy = Proxy::new(connection, SERVICE, prompt.as_str(), PROMPT_IFACE)
        .await
        .map_err(|_| PlatformError::KeyringLocked)?;
    let mut completed = proxy
        .receive_signal("Completed")
        .await
        .map_err(|_| PlatformError::KeyringLocked)?;
    proxy
        .call_method("Prompt", &("",))
        .await
        .map_err(|_| PlatformError::KeyringLocked)?;
    let signal = tokio::time::timeout(PROMPT_TIMEOUT, completed.next())
        .await
        .ok()
        .flatten()
        .ok_or(PlatformError::KeyringLocked)?;
    let (dismissed, _result): (bool, OwnedValue) = signal
        .body()
        .deserialize()
        .map_err(|_| PlatformError::KeyringLocked)?;
    if dismissed {
        Err(PlatformError::KeyringLocked)
    } else {
        Ok(())
    }
}

async fn unlock_objects(
    connection: &Connection,
    objects: &[OwnedObjectPath],
    interface: &str,
) -> PlatformResult<()> {
    let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = dbus_call(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "Unlock",
        &(objects,),
    )
    .await
    .map_err(|_| PlatformError::KeyringLocked)?;
    if prompt.as_str() != "/" {
        complete_prompt(connection, &prompt).await?;
    }
    for object in objects {
        let proxy = Proxy::new(connection, SERVICE, object.as_str(), interface)
            .await
            .map_err(|_| PlatformError::KeyringLocked)?;
        if !matches!(proxy.get_property::<bool>("Locked").await, Ok(false)) {
            return Err(PlatformError::KeyringLocked);
        }
    }
    Ok(())
}

async fn dbus_call_retry_locked<B, T>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
    objects: &[OwnedObjectPath],
    object_interface: &str,
) -> PlatformResult<T>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
    T: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    match dbus_call(connection, path, interface, method, body).await {
        Err(PlatformError::KeyringLocked) => {
            unlock_objects(connection, objects, object_interface).await?;
            dbus_call(connection, path, interface, method, body).await
        }
        result => result,
    }
}

async fn open_session(connection: &Connection) -> PlatformResult<OwnedObjectPath> {
    let input = OwnedValue::from(Str::from(""));
    let (_output, session): (OwnedValue, OwnedObjectPath) = dbus_call(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "OpenSession",
        &("plain", &input),
    )
    .await?;
    if session.as_str() == "/" {
        return Err(PlatformError::KeyringUnavailable);
    }
    Ok(session)
}

async fn default_collection(connection: &Connection) -> PlatformResult<OwnedObjectPath> {
    let collection: OwnedObjectPath = dbus_call(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "ReadAlias",
        &("default",),
    )
    .await?;
    if collection.as_str() == "/" {
        return Err(PlatformError::KeyringUnavailable);
    }
    Ok(collection)
}

async fn store_keyring(connection: &Connection, id: &str, value: &str) -> PlatformResult<()> {
    let session = open_session(connection).await?;
    let collection = default_collection(connection).await?;
    let secret: DbusSecret = (
        session,
        Vec::new(),
        value.as_bytes().to_vec(),
        "text/plain".into(),
    );
    let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = dbus_call_retry_locked(
        connection,
        collection.as_str(),
        COLLECTION_IFACE,
        "CreateItem",
        &(properties(id), secret, true),
        std::slice::from_ref(&collection),
        COLLECTION_IFACE,
    )
    .await?;
    if prompt.as_str() != "/" {
        complete_prompt(connection, &prompt).await?;
    }
    Ok(())
}

async fn read_keyring(connection: &Connection, id: &str) -> PlatformResult<Option<String>> {
    let session = open_session(connection).await?;
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = dbus_call(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "SearchItems",
        &(attributes(id),),
    )
    .await?;
    if unlocked.is_empty() {
        return if locked.is_empty() {
            Ok(None)
        } else {
            Err(PlatformError::KeyringLocked)
        };
    }
    let secrets: HashMap<OwnedObjectPath, DbusSecret> = dbus_call_retry_locked(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "GetSecrets",
        &(&unlocked, &session),
        &unlocked,
        ITEM_IFACE,
    )
    .await?;
    let Some((_, _, bytes, _)) = secrets.into_values().next() else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| PlatformError::Unavailable)
}

const ITEM_IFACE: &str = "org.freedesktop.Secret.Item";

/// Whether the bus has gram items. A missing service is [`GramKeyring::Absent`].
pub(crate) enum GramKeyring {
    Absent,
    Empty,
    Present,
}

/// Delete gram's keyring items. No keyring or service on this bus is success.
/// A locked item is reported and left in place. Other D-Bus errors are reported.
pub(crate) async fn clear_keyring_on(connection: &Connection) -> Result<(), String> {
    if keyring_collection(connection).await?.is_none() {
        return Ok(());
    }
    delete_keyring_items(connection)
        .await
        .map_err(|error| match error {
            PlatformError::KeyringLocked | PlatformError::KeyringUnavailable => {
                "The keyring is locked, so gram's keys were not removed.".to_owned()
            }
            other => format!("Cannot remove gram's keys from the keyring: {other}"),
        })
}

pub(crate) async fn gram_keyring(connection: &Connection) -> Result<GramKeyring, String> {
    if keyring_collection(connection).await?.is_none() {
        return Ok(GramKeyring::Absent);
    }
    let (unlocked, locked) = search_gram(connection).await?;
    if unlocked.is_empty() && locked.is_empty() {
        Ok(GramKeyring::Empty)
    } else {
        Ok(GramKeyring::Present)
    }
}

async fn keyring_collection(connection: &Connection) -> Result<Option<OwnedObjectPath>, String> {
    match connection
        .call_method(
            Some(SERVICE),
            SERVICE_PATH,
            Some(SERVICE_IFACE),
            "ReadAlias",
            &("default",),
        )
        .await
    {
        Ok(reply) => {
            let collection: OwnedObjectPath = reply
                .body()
                .deserialize()
                .map_err(|error| format!("Cannot read the keyring alias: {error}"))?;
            if collection.as_str() == "/" {
                Ok(None)
            } else {
                Ok(Some(collection))
            }
        }
        Err(error) if keyring_missing(&error) => Ok(None),
        Err(error) => Err(format!("Cannot reach the keyring: {error}")),
    }
}

async fn search_gram(
    connection: &Connection,
) -> Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>), String> {
    let attributes = HashMap::from([("application".to_owned(), "gram".to_owned())]);
    match connection
        .call_method(
            Some(SERVICE),
            SERVICE_PATH,
            Some(SERVICE_IFACE),
            "SearchItems",
            &(attributes,),
        )
        .await
    {
        Ok(reply) => reply
            .body()
            .deserialize()
            .map_err(|error| format!("Cannot search the keyring: {error}")),
        Err(error) if keyring_missing(&error) => Ok((Vec::new(), Vec::new())),
        Err(error) => Err(format!("Cannot reach the keyring: {error}")),
    }
}

fn keyring_missing(error: &zbus::Error) -> bool {
    use zbus::fdo::Error as Fdo;
    match error {
        zbus::Error::FDO(error) => matches!(
            error.as_ref(),
            Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) | Fdo::UnknownObject(_)
        ),
        zbus::Error::MethodError(name, ..) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.UnknownObject"
        ),
        _ => false,
    }
}

async fn delete_keyring_items(connection: &Connection) -> PlatformResult<()> {
    let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = dbus_call(
        connection,
        SERVICE_PATH,
        SERVICE_IFACE,
        "SearchItems",
        &(HashMap::from([(
            "application".to_owned(),
            "gram".to_owned(),
        )]),),
    )
    .await?;
    if !locked.is_empty() {
        return Err(PlatformError::KeyringLocked);
    }
    for item in unlocked {
        let prompt: OwnedObjectPath = dbus_call_retry_locked(
            connection,
            item.as_str(),
            ITEM_IFACE,
            "Delete",
            &(),
            std::slice::from_ref(&item),
            ITEM_IFACE,
        )
        .await?;
        if prompt.as_str() != "/" {
            complete_prompt(connection, &prompt).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        sync::{Arc, Mutex},
        time::Duration,
    };

    use super::*;
    use zbus::{connection::Builder, interface, zvariant::ObjectPath};

    const KEY: &str = "sk-private-bus-key";

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "g.sec.{}.{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct PrivateBus {
        daemon: Child,
        address: String,
    }

    impl PrivateBus {
        fn start() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let config = std::env::temp_dir().join(format!(
                "g.sec.{}.{}.conf",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::write(
                &config,
                "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
            )
            .unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let _ = std::fs::remove_file(&config);
            Self {
                daemon,
                address: address.trim().to_owned(),
            }
        }

        async fn connection(&self) -> Connection {
            Builder::address(self.address.as_str())
                .unwrap()
                .method_timeout(Duration::from_secs(2))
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

    struct Item {
        attributes: HashMap<String, String>,
        secret: Vec<u8>,
    }

    struct State {
        items: Vec<(String, Item)>,
        next: u64,
    }

    struct FakeService(Arc<Mutex<State>>);

    #[interface(name = "org.freedesktop.Secret.Service")]
    impl FakeService {
        fn open_session(
            &self,
            algorithm: &str,
            _input: OwnedValue,
        ) -> zbus::fdo::Result<(OwnedValue, OwnedObjectPath)> {
            if algorithm != "plain" {
                return Err(zbus::fdo::Error::NotSupported("plain only".into()));
            }
            Ok((
                OwnedValue::from(Str::from("")),
                OwnedObjectPath::try_from("/org/freedesktop/secrets/session/1").unwrap(),
            ))
        }

        fn read_alias(&self, name: &str) -> OwnedObjectPath {
            let path = if name == "default" {
                "/org/freedesktop/secrets/collection/default"
            } else {
                "/"
            };
            OwnedObjectPath::try_from(path).unwrap()
        }

        fn search_items(
            &self,
            attributes: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            let state = self.0.lock().unwrap();
            let found = state
                .items
                .iter()
                .filter(|(_, item)| {
                    attributes
                        .iter()
                        .all(|(key, value)| item.attributes.get(key) == Some(value))
                })
                .map(|(path, _)| OwnedObjectPath::try_from(path.as_str()).unwrap())
                .collect();
            (found, Vec::new())
        }

        fn get_secrets(
            &self,
            items: Vec<OwnedObjectPath>,
            session: ObjectPath<'_>,
        ) -> HashMap<OwnedObjectPath, DbusSecret> {
            let state = self.0.lock().unwrap();
            items
                .into_iter()
                .filter_map(|path| {
                    let item = state
                        .items
                        .iter()
                        .find(|(stored, _)| stored == path.as_str())?;
                    Some((
                        path.clone(),
                        (
                            OwnedObjectPath::try_from(session.as_str()).unwrap(),
                            Vec::new(),
                            item.1.secret.clone(),
                            "text/plain".into(),
                        ),
                    ))
                })
                .collect()
        }
    }

    struct FakeItem {
        path: String,
        state: Arc<Mutex<State>>,
    }

    #[interface(name = "org.freedesktop.Secret.Item")]
    impl FakeItem {
        fn delete(&self) -> OwnedObjectPath {
            self.state
                .lock()
                .unwrap()
                .items
                .retain(|(stored, _)| stored != &self.path);
            OwnedObjectPath::try_from("/").unwrap()
        }
    }

    struct FakeCollection(Arc<Mutex<State>>);

    #[interface(name = "org.freedesktop.Secret.Collection")]
    impl FakeCollection {
        fn create_item(
            &self,
            properties: HashMap<String, OwnedValue>,
            secret: DbusSecret,
            replace: bool,
        ) -> (OwnedObjectPath, OwnedObjectPath) {
            let attributes = properties
                .get("org.freedesktop.Secret.Item.Attributes")
                .and_then(|value| HashMap::<String, String>::try_from(value.clone()).ok())
                .unwrap_or_default();
            let mut state = self.0.lock().unwrap();
            if replace {
                state.items.retain(|(_, item)| {
                    !attributes
                        .iter()
                        .all(|(key, value)| item.attributes.get(key) == Some(value))
                });
            }
            state.next += 1;
            let path = format!("/org/freedesktop/secrets/collection/default/{}", state.next);
            state.items.push((
                path.clone(),
                Item {
                    attributes,
                    secret: secret.2,
                },
            ));
            (
                OwnedObjectPath::try_from(path).unwrap(),
                OwnedObjectPath::try_from("/").unwrap(),
            )
        }
    }

    async fn create_item(
        connection: &Connection,
        attributes: &[(&str, &str)],
        secret: &[u8],
    ) -> String {
        let attributes: HashMap<String, String> = attributes
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let mut properties = HashMap::new();
        properties.insert(
            "org.freedesktop.Secret.Item.Attributes".to_owned(),
            OwnedValue::from(attributes),
        );
        let session = OwnedObjectPath::try_from("/org/freedesktop/secrets/session/1").unwrap();
        let secret: super::DbusSecret = (session, Vec::new(), secret.to_vec(), "text/plain".into());
        let (item, _prompt): (OwnedObjectPath, OwnedObjectPath) = super::dbus_call(
            connection,
            "/org/freedesktop/secrets/collection/default",
            super::COLLECTION_IFACE,
            "CreateItem",
            &(properties, secret, false),
        )
        .await
        .unwrap();
        item.as_str().to_owned()
    }

    async fn search_items(connection: &Connection, attributes: &[(&str, &str)]) -> Vec<String> {
        let attributes: HashMap<String, String> = attributes
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        let (unlocked, _locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = super::dbus_call(
            connection,
            super::SERVICE_PATH,
            super::SERVICE_IFACE,
            "SearchItems",
            &(attributes,),
        )
        .await
        .unwrap();
        unlocked
            .into_iter()
            .map(|path| path.as_str().to_owned())
            .collect()
    }

    async fn serve(bus: &PrivateBus) -> Connection {
        let state = Arc::new(Mutex::new(State {
            items: Vec::new(),
            next: 0,
        }));
        let server = bus.connection().await;
        server
            .object_server()
            .at(SERVICE_PATH, FakeService(Arc::clone(&state)))
            .await
            .unwrap();
        server
            .object_server()
            .at(
                "/org/freedesktop/secrets/collection/default",
                FakeCollection(Arc::clone(&state)),
            )
            .await
            .unwrap();
        for n in 1..=32 {
            let path = format!("/org/freedesktop/secrets/collection/default/{n}");
            server
                .object_server()
                .at(
                    path.as_str(),
                    FakeItem {
                        path: path.clone(),
                        state: Arc::clone(&state),
                    },
                )
                .await
                .unwrap();
        }
        server.request_name(SERVICE).await.unwrap();
        server
    }

    #[test]
    fn the_fallback_file_is_mode_0600_and_round_trips() {
        let dir = Scratch::new();
        let path = dir.path().join("secrets");
        store_file(&path, "openai", KEY).unwrap();
        store_file(&path, "anthropic", "second-key").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(read_file(&path, "openai").unwrap().as_deref(), Some(KEY));
        assert_eq!(
            read_file(&path, "anthropic").unwrap().as_deref(),
            Some("second-key")
        );
        let raw = fs::read(&path).unwrap();
        assert!(
            raw.windows(KEY.len())
                .any(|window| window == KEY.as_bytes())
        );
    }

    #[test]
    fn a_plain_keyring_header_means_no_password_only_for_gnome_keyring() {
        let dir = Scratch::new();
        assert_eq!(
            keyring_has_no_password(dir.path(), Some("gnome-keyring-daemon")),
            None
        );
        fs::write(dir.path().join("default"), "login\n").unwrap();
        fs::write(
            dir.path().join("login.keyring"),
            b"[keyring]\ndisplay-name=Login\n",
        )
        .unwrap();
        assert_eq!(
            keyring_has_no_password(dir.path(), Some("gnome-keyring-daemon")),
            Some(true)
        );
        assert_eq!(
            keyring_has_no_password(dir.path(), Some("gnome-keyring-d")),
            Some(true)
        );
        assert_eq!(keyring_has_no_password(dir.path(), Some("keepassxc")), None);
        assert_eq!(keyring_has_no_password(dir.path(), Some("kwalletd6")), None);
        assert_eq!(keyring_has_no_password(dir.path(), None), None);
        let mut binary = BINARY_HEADER.to_vec();
        binary.extend_from_slice(&[0, 1, 2, 3]);
        fs::write(dir.path().join("login.keyring"), binary).unwrap();
        assert_eq!(
            keyring_has_no_password(dir.path(), Some("gnome-keyring-daemon")),
            Some(false)
        );
    }

    #[tokio::test]
    async fn a_secret_service_owned_by_another_process_is_not_a_passwordless_gnome_keyring() {
        let bus = PrivateBus::start();
        let _server = serve(&bus).await;
        let dir = Scratch::new();
        fs::write(dir.path().join("default"), "login\n").unwrap();
        fs::write(dir.path().join("login.keyring"), b"[keyring]\n").unwrap();
        let host = HostSecrets::new(
            bus.connection().await,
            dir.path().join("secrets"),
            dir.path().to_path_buf(),
        );
        let status = host.status().await.unwrap();
        assert!(status.available);
        assert_eq!(status.no_password, None);
    }

    #[test]
    fn a_leftover_temp_file_is_not_reused_when_the_secrets_file_is_written() {
        let dir = Scratch::new();
        let path = dir.path().join("secrets");
        let leftover = dir
            .path()
            .join(format!(".secrets.{}.tmp", std::process::id()));
        fs::write(&leftover, b"keep-me").unwrap();
        store_file(&path, "openai", KEY).unwrap();
        assert_eq!(fs::read(&leftover).unwrap(), b"keep-me");
        assert_eq!(read_file(&path, "openai").unwrap().as_deref(), Some(KEY));
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[tokio::test]
    async fn a_key_round_trips_through_a_private_secret_service() {
        let bus = PrivateBus::start();
        let session = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
        assert_ne!(Some(bus.address.as_str()), session.as_deref());
        let _server = serve(&bus).await;
        let dir = Scratch::new();
        let host = HostSecrets::new(
            bus.connection().await,
            dir.path().join("secrets"),
            dir.path().join("no-keyrings"),
        );
        let status = host.status().await.unwrap();
        assert!(status.available);
        assert_eq!(status.no_password, None);
        host.store(SecretStore::Keyring, "openai", KEY)
            .await
            .unwrap();
        assert_eq!(
            host.read(SecretStore::Keyring, "openai")
                .await
                .unwrap()
                .as_deref(),
            Some(KEY)
        );
        assert_eq!(
            host.read(SecretStore::Keyring, "google").await.unwrap(),
            None
        );
        assert!(!dir.path().join("secrets").exists());
    }

    #[tokio::test]
    async fn purge_removes_only_gram_keyring_items_and_the_secrets_file() {
        let bus = PrivateBus::start();
        let _server = serve(&bus).await;
        let dir = Scratch::new();
        let file = dir.path().join("secrets");
        let host = HostSecrets::new(
            bus.connection().await,
            file.clone(),
            dir.path().join("no-keyrings"),
        );
        host.store(SecretStore::Keyring, "openai", KEY)
            .await
            .unwrap();
        host.store(SecretStore::File, "anthropic", "file-key")
            .await
            .unwrap();
        let other = create_item(
            &host.connection,
            &[("application", "mail"), ("provider", "imap")],
            b"not-gram",
        )
        .await;
        super::clear_keyring_on(&host.connection).await.unwrap();
        fs::remove_file(&file).unwrap();
        assert_eq!(
            host.read(SecretStore::Keyring, "openai").await.unwrap(),
            None
        );
        assert!(!file.exists());
        let gram = search_items(&host.connection, &[("application", "gram")]).await;
        let mail = search_items(&host.connection, &[("application", "mail")]).await;
        assert!(gram.is_empty());
        assert_eq!(mail, vec![other]);
        super::clear_keyring_on(&host.connection).await.unwrap();
        assert!(!file.exists());
    }

    struct BrokenService;

    #[interface(name = "org.freedesktop.Secret.Service")]
    impl BrokenService {
        fn read_alias(&self, _name: &str) -> zbus::fdo::Result<OwnedObjectPath> {
            Err(zbus::fdo::Error::Failed("disk on fire".into()))
        }
    }

    #[tokio::test]
    async fn a_real_keyring_dbus_error_is_reported() {
        let bus = PrivateBus::start();
        let server = bus.connection().await;
        server
            .object_server()
            .at(SERVICE_PATH, BrokenService)
            .await
            .unwrap();
        server.request_name(SERVICE).await.unwrap();
        let error = super::clear_keyring_on(&bus.connection().await)
            .await
            .expect_err("a failed ReadAlias is not a missing keyring");
        assert!(error.contains("disk on fire"), "{error}");
    }

    #[tokio::test]
    async fn purge_does_not_ask_about_the_keyring_when_gram_has_no_items() {
        let bus = PrivateBus::start();
        let _server = serve(&bus).await;
        let dir = Scratch::new();
        let mut asked = Vec::new();
        crate::purge_kept_data(
            dir.path(),
            dir.path(),
            Some(&bus.connection().await),
            &mut |change: crate::PlannedChange| {
                asked.push(change.preview);
                true
            },
        )
        .await
        .unwrap();
        assert!(
            asked
                .iter()
                .all(|preview| !preview.to_lowercase().contains("keyring")),
            "{asked:?}"
        );
    }

    #[tokio::test]
    async fn no_secret_service_on_the_private_bus_means_no_keyring() {
        let bus = PrivateBus::start();
        let host = HostSecrets::new(
            bus.connection().await,
            PathBuf::from("unused"),
            PathBuf::from("unused"),
        );
        let status = host.status().await.unwrap();
        assert!(!status.available);
        assert_eq!(status.no_password, None);
    }

    const COLLECTION: &str = "/org/freedesktop/secrets/collection/default";
    const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";

    struct PromptService;

    #[interface(name = "org.freedesktop.Secret.Service")]
    impl PromptService {
        fn open_session(
            &self,
            _algorithm: &str,
            _input: OwnedValue,
        ) -> (OwnedValue, OwnedObjectPath) {
            (
                OwnedValue::from(Str::from("")),
                OwnedObjectPath::try_from("/org/freedesktop/secrets/session/1").unwrap(),
            )
        }

        fn read_alias(&self, _name: &str) -> OwnedObjectPath {
            OwnedObjectPath::try_from(COLLECTION).unwrap()
        }

        fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
            assert_eq!(objects, [OwnedObjectPath::try_from(COLLECTION).unwrap()]);
            (Vec::new(), OwnedObjectPath::try_from(PROMPT).unwrap())
        }

        fn search_items(
            &self,
            _attributes: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            (
                Vec::new(),
                vec![OwnedObjectPath::try_from(format!("{COLLECTION}/1")).unwrap()],
            )
        }
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.Secret.Error")]
    enum SecretError {
        IsLocked(String),
    }

    struct PromptCollection {
        locked: Arc<std::sync::atomic::AtomicBool>,
        attempts: Arc<AtomicU64>,
    }

    #[interface(name = "org.freedesktop.Secret.Collection")]
    impl PromptCollection {
        #[zbus(property)]
        fn locked(&self) -> bool {
            self.locked.load(Ordering::SeqCst)
        }

        fn create_item(
            &self,
            _properties: HashMap<String, OwnedValue>,
            secret: DbusSecret,
            _replace: bool,
        ) -> Result<(OwnedObjectPath, OwnedObjectPath), SecretError> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self.locked() {
                return Err(SecretError::IsLocked("The collection is locked".into()));
            }
            assert_eq!(secret.2, KEY.as_bytes());
            Ok((
                OwnedObjectPath::try_from(format!("{COLLECTION}/1")).unwrap(),
                OwnedObjectPath::try_from("/").unwrap(),
            ))
        }
    }

    struct FakePrompt {
        locked: Arc<std::sync::atomic::AtomicBool>,
        dismissed: bool,
        unlock: bool,
    }

    #[interface(name = "org.freedesktop.Secret.Prompt")]
    impl FakePrompt {
        async fn prompt(
            &self,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
            _window_id: &str,
        ) -> zbus::fdo::Result<()> {
            if self.unlock {
                self.locked.store(false, Ordering::SeqCst);
            }
            Self::completed(&emitter, self.dismissed, OwnedValue::from(Str::from(""))).await?;
            Ok(())
        }

        #[zbus(signal)]
        async fn completed(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            dismissed: bool,
            result: OwnedValue,
        ) -> zbus::Result<()>;
    }

    #[tokio::test]
    async fn storing_in_a_locked_collection_prompts_and_retries_only_if_unlocked() {
        for (dismissed, unlock) in [(false, true), (true, false), (false, false)] {
            let bus = PrivateBus::start();
            let server = bus.connection().await;
            let locked = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let attempts = Arc::new(AtomicU64::new(0));
            server
                .object_server()
                .at(SERVICE_PATH, PromptService)
                .await
                .unwrap();
            server
                .object_server()
                .at(
                    COLLECTION,
                    PromptCollection {
                        locked: locked.clone(),
                        attempts: attempts.clone(),
                    },
                )
                .await
                .unwrap();
            server
                .object_server()
                .at(
                    PROMPT,
                    FakePrompt {
                        locked,
                        dismissed,
                        unlock,
                    },
                )
                .await
                .unwrap();
            server.request_name(SERVICE).await.unwrap();

            let dir = Scratch::new();
            let host = HostSecrets::new(
                bus.connection().await,
                dir.path().join("secrets"),
                dir.path().join("no-keyrings"),
            );
            assert!(host.status().await.unwrap().available);
            assert_eq!(
                host.read(SecretStore::Keyring, "openai").await,
                Err(PlatformError::KeyringLocked)
            );
            let result = host.store(SecretStore::Keyring, "openai", KEY).await;
            if unlock {
                assert_eq!(result, Ok(()));
                assert_eq!(attempts.load(Ordering::SeqCst), 2);
            } else {
                assert_eq!(result, Err(PlatformError::KeyringLocked));
                assert_eq!(attempts.load(Ordering::SeqCst), 1);
            }
            assert!(!dir.path().join("secrets").exists());
        }
    }
}
