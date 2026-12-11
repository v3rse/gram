//! `gram reset` against a temporary home.
//!
//! systemctl and hyprctl are stand-ins on `PATH`. Keys go through a fake Secret
//! Service on a private bus. Nothing here touches the real home, keyring, Hyprland
//! or fcitx5.

#![cfg(target_os = "linux")]

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use gram::host::shortcuts::bind_line_with;
use gram_core::Trigger;
use zbus::{
    Connection,
    connection::Builder,
    interface,
    zvariant::{OwnedObjectPath, OwnedValue},
};

const KEY: &str = "sk-private-bus-key";

#[tokio::test]
async fn reset_keeps_settings_keys_and_models_until_purge() {
    let scratch = scratch();
    let home = scratch.join("home");
    let config = scratch.join("config");
    let data = scratch.join("data");
    let omarchy = scratch.join("omarchy");
    let bin = scratch.join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&omarchy).unwrap();
    fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("systemctl"),
        "#!/bin/sh\nprintf 'systemctl %s\\n' \"$*\" >> \"$HOME/commands\"\nexit 0\n",
    );
    exe(
        &bin.join("hyprctl"),
        "#!/bin/sh\nprintf 'hyprctl %s\\n' \"$*\" >> \"$HOME/commands\"\nexit 0\n",
    );

    let unit = config.join("systemd/user/gram.service");
    let wants = config.join("systemd/user/graphical-session.target.wants/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::create_dir_all(wants.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    std::os::unix::fs::symlink("../gram.service", &wants).unwrap();
    fs::create_dir_all(config.join("hypr")).unwrap();
    fs::write(
        config.join("hypr/hyprland.lua"),
        "require(\"hypr.bindings\")\nrequire(\"hypr.gram\") -- # gram\n",
    )
    .unwrap();
    fs::write(config.join("hypr/gram.lua"), generated_gram_lua(&data)).unwrap();
    fs::create_dir_all(config.join("environment.d")).unwrap();
    fs::write(
        config.join("environment.d/gram.conf"),
        "GNOME_ACCESSIBILITY=1\n",
    )
    .unwrap();
    let settings = config.join("gram/config.toml");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, "sounds = true\n").unwrap();
    let secrets = config.join("gram/secrets");
    fs::write(&secrets, "{\"openai\":\"stored\"}\n").unwrap();
    let model = data.join("gram/rewrite/models/rev/model.gguf");
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    fs::write(&model, "model").unwrap();
    let correction = data.join("gram/corrections/proofbird/rev/model.onnx");
    fs::create_dir_all(correction.parent().unwrap()).unwrap();
    fs::write(&correction, "correction").unwrap();
    let desktop = data.join("applications/gram.desktop");
    fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    fs::write(&desktop, "[Desktop Entry]\nName=gram\n").unwrap();
    let icons = data.join("icons/hicolor");
    let gram_icons = [
        "scalable/apps/gram.svg",
        "symbolic/apps/gram.tray-symbolic.svg",
        "symbolic/apps/gram.tray-muted-symbolic.svg",
        "symbolic/apps/gram.tray-needs-setup-symbolic.svg",
        // Tray icon names before #100.
        "symbolic/apps/gram-symbolic.svg",
        "symbolic/apps/gram-muted-symbolic.svg",
        "symbolic/apps/gram-needs-setup-symbolic.svg",
        "48x48/apps/gram.png",
    ]
    .map(|path| icons.join(path));
    let other_icon = data.join("icons/hicolor/48x48/apps/other.png");
    for path in gram_icons.iter().chain([&other_icon]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "icon").unwrap();
    }
    fs::write(data.join("gram/first-run"), "").unwrap();
    for marker in ["install-complete", "setup-complete"] {
        fs::write(data.join("gram").join(marker), "complete").unwrap();
    }
    let versions = data.join("gram/versions/current");
    fs::create_dir_all(&versions).unwrap();
    fs::write(versions.join("gram"), "binary").unwrap();
    let command_link = home.join(".local/bin/gram");
    fs::create_dir_all(command_link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(versions.join("gram"), &command_link).unwrap();

    let bus = PrivateBus::start(&scratch);
    let _server = serve(&bus).await;
    let connection = bus.connection().await;
    create_item(&connection, "gram", "openai", KEY.as_bytes()).await;
    create_item(&connection, "mail", "imap", b"not-gram").await;

    let first = output(
        gram(&scratch, &home, &config, &data, &omarchy, &bin, &bus).args(["reset", "--yes"]),
    )
    .await;
    assert!(first.0, "gram reset --yes failed: {}", first.1);
    assert!(!unit.exists());
    assert!(fs::symlink_metadata(&wants).is_err());
    assert!(!config.join("hypr/gram.lua").exists());
    assert!(!config.join("environment.d/gram.conf").exists());
    assert_eq!(
        fs::read_to_string(config.join("hypr/hyprland.lua")).unwrap(),
        "require(\"hypr.bindings\")\n"
    );
    assert_eq!(fs::read_to_string(&settings).unwrap(), "sounds = true\n");
    assert!(secrets.is_file());
    assert!(model.is_file());
    assert!(correction.is_file());
    assert!(!desktop.exists());
    for path in gram_icons {
        assert!(!path.exists(), "{} survived reset", path.display());
    }
    assert!(other_icon.is_file(), "other apps' icons must be left alone");
    assert!(!data.join("gram/first-run").exists());
    for marker in ["install-complete", "setup-complete"] {
        let path = data.join("gram").join(marker);
        assert!(!path.exists(), "{marker} survived reset");
        fs::write(path, "complete").unwrap();
    }
    assert!(!data.join("gram/versions").exists());
    assert!(fs::symlink_metadata(&command_link).is_err());
    assert_eq!(search(&connection, "gram").await.len(), 1);
    let log = fs::read_to_string(home.join("commands")).unwrap();
    assert!(log.contains("systemctl --user stop gram.service"), "{log}");
    assert!(log.contains("systemctl --user daemon-reload"), "{log}");
    assert!(log.contains("systemctl --user unset-environment"), "{log}");
    assert!(log.contains("hyprctl reload"), "{log}");
    assert!(!log.contains("sudo"), "{log}");

    let purged = output(
        gram(&scratch, &home, &config, &data, &omarchy, &bin, &bus)
            .args(["reset", "--purge", "--yes"]),
    )
    .await;
    assert!(purged.0, "gram reset --purge --yes failed: {}", purged.1);
    for marker in ["install-complete", "setup-complete"] {
        assert!(
            !data.join("gram").join(marker).exists(),
            "{marker} survived purge"
        );
    }
    assert!(!settings.exists());
    assert!(!secrets.exists());
    assert!(!model.exists());
    assert!(!correction.exists());
    assert!(search(&connection, "gram").await.is_empty());
    assert_eq!(search(&connection, "mail").await.len(), 1);

    let again = output(
        gram(&scratch, &home, &config, &data, &omarchy, &bin, &bus)
            .args(["reset", "--yes", "--purge"]),
    )
    .await;
    assert!(again.0, "a second purge failed: {}", again.1);
}

#[tokio::test]
async fn reset_without_yes_asks_before_deleting_gram_owned_files() {
    let scratch = scratch();
    let home = scratch.join("home");
    let config = scratch.join("config");
    let data = scratch.join("data");
    let omarchy = scratch.join("omarchy");
    let bin = scratch.join("bin");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&omarchy).unwrap();
    fs::create_dir_all(&bin).unwrap();
    exe(
        &bin.join("systemctl"),
        "#!/bin/sh\nprintf 'systemctl %s\\n' \"$*\" >> \"$HOME/commands\"\nexit 0\n",
    );
    exe(
        &bin.join("hyprctl"),
        "#!/bin/sh\nprintf 'hyprctl %s\\n' \"$*\" >> \"$HOME/commands\"\nexit 0\n",
    );
    let unit = config.join("systemd/user/gram.service");
    fs::create_dir_all(unit.parent().unwrap()).unwrap();
    fs::write(&unit, "[Service]\nExecStart=/tmp/gram daemon\n").unwrap();
    fs::create_dir_all(config.join("hypr")).unwrap();
    let hyprland = "require(\"hypr.bindings\")\nrequire(\"hypr.gram\") -- # gram\n";
    fs::write(config.join("hypr/hyprland.lua"), hyprland).unwrap();
    fs::write(config.join("hypr/gram.lua"), "hl.bind(\"gram\")\n").unwrap();
    let versions = data.join("gram/versions/current");
    fs::create_dir_all(&versions).unwrap();
    fs::write(versions.join("gram"), "binary").unwrap();
    let command_link = home.join(".local/bin/gram");
    fs::create_dir_all(command_link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(versions.join("gram"), &command_link).unwrap();

    let bus = PrivateBus::start(&scratch);
    let result = output(
        gram(&scratch, &home, &config, &data, &omarchy, &bin, &bus)
            .args(["reset"])
            .stdin(Stdio::null()),
    )
    .await;
    assert!(
        result.0,
        "declining every change is not a failure: {}",
        result.1
    );
    assert!(
        result
            .1
            .contains("Remove gram's systemd user unit.\nApply this change? [y/N]"),
        "own files need a y/N: {}",
        result.1
    );
    assert!(
        result
            .1
            .contains("Remove the gram command link.\nApply this change? [y/N]"),
        "the command link needs a y/N: {}",
        result.1
    );
    assert!(unit.exists());
    assert!(config.join("hypr/gram.lua").is_file());
    assert_eq!(
        fs::read_to_string(config.join("hypr/hyprland.lua")).unwrap(),
        hyprland
    );
    assert!(data.join("gram/versions").exists());
    assert!(
        command_link
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let log = fs::read_to_string(home.join("commands")).unwrap_or_default();
    assert!(!log.contains("systemctl"), "{log}");
}

/// gram's Hyprland file exactly as a release without the written record left it for an
/// install under `data`, so this reset also covers migrating such an install.
fn generated_gram_lua(data: &Path) -> String {
    let bin = gram_linux::installed_binary(data);
    let hotkeys = gram_linux::hotkey_policy().defaults();
    let binds: String = Trigger::ALL
        .into_iter()
        .map(|trigger| bind_line_with(trigger, hotkeys.get(trigger), &bin) + "\n")
        .collect();
    format!(
        "{binds}hl.layer_rule({{ name = \"gram_status\", match = {{ namespace = \"gram-status\" }}, no_anim = true }})\n"
    )
}

async fn output(command: &mut tokio::process::Command) -> (bool, String) {
    let output = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .unwrap();
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.stdout.is_empty() {
        text.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    (output.status.success(), text)
}

fn gram(
    scratch: &Path,
    home: &Path,
    config: &Path,
    data: &Path,
    omarchy: &Path,
    bin: &Path,
    bus: &PrivateBus,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_gram"));
    command
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_DATA_HOME", data)
        .env("XDG_RUNTIME_DIR", scratch.join("run"))
        .env("PATH", bin)
        .env("GRAM_OMARCHY", omarchy)
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env_remove("GRAM_SYSTEMCTL");
    fs::create_dir_all(scratch.join("run")).unwrap();
    command
}

fn scratch() -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "gram-reset-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn exe(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

struct PrivateBus {
    daemon: Child,
    address: String,
}

impl PrivateBus {
    fn start(scratch: &Path) -> Self {
        let config = scratch.join("bus.conf");
        fs::write(
            &config,
            "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
             <policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
        )
        .unwrap();
        let mut daemon = std::process::Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let _ = fs::remove_file(&config);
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
}

struct State {
    items: Vec<(String, Item)>,
    next: u64,
}

struct FakeService(Arc<Mutex<State>>);

#[interface(name = "org.freedesktop.Secret.Service")]
impl FakeService {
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
}

struct FakeCollection(Arc<Mutex<State>>);

#[interface(name = "org.freedesktop.Secret.Collection")]
impl FakeCollection {
    fn create_item(
        &self,
        properties: HashMap<String, OwnedValue>,
        _secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
        _replace: bool,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let attributes = properties
            .get("org.freedesktop.Secret.Item.Attributes")
            .and_then(|value| HashMap::<String, String>::try_from(value.clone()).ok())
            .unwrap_or_default();
        let mut state = self.0.lock().unwrap();
        state.next += 1;
        let path = format!("/org/freedesktop/secrets/collection/default/{}", state.next);
        state.items.push((path.clone(), Item { attributes }));
        (
            OwnedObjectPath::try_from(path).unwrap(),
            OwnedObjectPath::try_from("/").unwrap(),
        )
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

async fn serve(bus: &PrivateBus) -> Connection {
    let state = Arc::new(Mutex::new(State {
        items: Vec::new(),
        next: 0,
    }));
    let server = bus.connection().await;
    server
        .object_server()
        .at("/org/freedesktop/secrets", FakeService(Arc::clone(&state)))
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
    for n in 1..=8 {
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
    server
        .request_name("org.freedesktop.secrets")
        .await
        .unwrap();
    server
}

async fn create_item(connection: &Connection, application: &str, provider: &str, secret: &[u8]) {
    let attributes = HashMap::from([
        ("application".to_owned(), application.to_owned()),
        ("provider".to_owned(), provider.to_owned()),
    ]);
    let mut properties = HashMap::new();
    properties.insert(
        "org.freedesktop.Secret.Item.Label".to_owned(),
        OwnedValue::from(zbus::zvariant::Str::from(format!(
            "{application} {provider}"
        ))),
    );
    properties.insert(
        "org.freedesktop.Secret.Item.Attributes".to_owned(),
        OwnedValue::from(attributes),
    );
    let session = OwnedObjectPath::try_from("/org/freedesktop/secrets/session/1").unwrap();
    let secret = (
        session,
        Vec::<u8>::new(),
        secret.to_vec(),
        "text/plain".to_owned(),
    );
    let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = connection
        .call_method(
            Some("org.freedesktop.secrets"),
            "/org/freedesktop/secrets/collection/default",
            Some("org.freedesktop.Secret.Collection"),
            "CreateItem",
            &(properties, secret, false),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(prompt.as_str(), "/");
}

async fn search(connection: &Connection, application: &str) -> Vec<String> {
    let attributes = HashMap::from([("application".to_owned(), application.to_owned())]);
    let (unlocked, _): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = connection
        .call_method(
            Some("org.freedesktop.secrets"),
            "/org/freedesktop/secrets",
            Some("org.freedesktop.Secret.Service"),
            "SearchItems",
            &(attributes,),
        )
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    unlocked
        .into_iter()
        .map(|path| path.as_str().to_owned())
        .collect()
}
