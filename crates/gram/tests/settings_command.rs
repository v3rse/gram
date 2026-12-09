//! `gram settings`, `gram trigger`, and `gram mute` behavior when the daemon is stopped.

#![cfg(target_os = "linux")]

use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

use gram::host::control::{self, ControlHandler};
use tokio::{sync::oneshot, time::timeout};

struct PrivateBus {
    daemon: Child,
    address: String,
    _scratch: tempfile::TempDir,
}

impl PrivateBus {
    fn start() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let config = scratch.path().join("bus.conf");
        fs::write(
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
        Self {
            daemon,
            address: address.trim().to_owned(),
            _scratch: scratch,
        }
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

fn run_gram(args: &[&str], bus: &str, runtime: &Path, systemctl: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_gram"))
        .args(args)
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("GRAM_SYSTEMCTL", systemctl)
        .output()
        .unwrap()
}

#[test]
fn gram_settings_starts_gram_service_and_opens_settings_when_daemon_is_stopped() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    let log = dir.path().join("systemctl.log");
    let opened = dir.path().join("opened");
    let systemctl = dir.path().join("systemctl");
    let exe = std::env::current_exe().unwrap();
    write_executable(
        &systemctl,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
             [ \"$1\" = '--user' ] && [ \"$2\" = 'start' ] && [ \"$3\" = 'gram.service' ] || exit 2\n\
             GRAM_TEST_OPENED='{}' '{}' fake_daemon_child --exact --ignored >/dev/null 2>&1 &\n",
            log.display(),
            opened.display(),
            exe.display(),
        ),
    );

    let output = run_gram(&["settings"], &bus.address, &runtime, &systemctl);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");

    let systemctl_log = fs::read_to_string(&log).unwrap();
    assert_eq!(systemctl_log, "--user start gram.service\n");
    assert!(
        opened.exists(),
        "newly started daemon did not receive open_settings"
    );
}

#[test]
fn gram_settings_does_not_call_systemctl_when_daemon_is_already_running() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    let log = dir.path().join("systemctl.log");
    let systemctl = dir.path().join("systemctl");
    write_executable(
        &systemctl,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 1\n",
            log.display()
        ),
    );

    let opened = dir.path().join("opened");
    let exe = std::env::current_exe().unwrap();
    let mut running_daemon = Command::new(&exe)
        .args(["fake_daemon_child", "--exact", "--ignored"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("GRAM_TEST_OPENED", &opened)
        .env("GRAM_TEST_READY", dir.path().join("ready"))
        .spawn()
        .unwrap();

    for _ in 0..100 {
        if dir.path().join("ready").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dir.path().join("ready").exists(), "daemon did not register");

    let output = run_gram(&["settings"], &bus.address, &runtime, &systemctl);
    let _ = running_daemon.kill();
    let _ = running_daemon.wait();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!log.exists(), "systemctl should not run when daemon is up");
    assert!(
        opened.exists(),
        "running daemon did not receive open_settings"
    );
}

#[test]
fn gram_settings_names_start_and_doctor_when_starting_the_service_fails() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    let systemctl = dir.path().join("systemctl");
    write_executable(&systemctl, "#!/bin/sh\nexit 1\n");

    let output = run_gram(&["settings"], &bus.address, &runtime, &systemctl);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("systemctl --user start gram"), "{stderr}");
    assert!(stderr.contains("gram doctor"), "{stderr}");
}

#[test]
fn trigger_commands_tell_how_to_start_the_daemon_when_it_is_stopped() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();
    let systemctl = dir.path().join("systemctl");
    write_executable(&systemctl, "#!/bin/sh\nexit 99\n");

    for kind in ["fix", "review", "rewrite"] {
        let output = run_gram(&["trigger", kind], &bus.address, &runtime, &systemctl);
        assert!(!output.status.success(), "trigger {kind} should fail");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("systemctl --user start gram"),
            "trigger {kind} stderr: {stderr}"
        );
    }
}

#[test]
fn gram_mute_names_how_to_start_when_daemon_fails_to_reply() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();

    // Start a mute-ignoring daemon on the private bus that closes or stalls.
    let exe = std::env::current_exe().unwrap();
    let mut silent_daemon = Command::new(&exe)
        .args(["silent_mute_daemon_child", "--exact", "--ignored"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("GRAM_TEST_READY", dir.path().join("ready"))
        .spawn()
        .unwrap();

    for _ in 0..100 {
        if dir.path().join("ready").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        dir.path().join("ready").exists(),
        "mock daemon did not register"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .arg("mute")
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .unwrap();
    let _ = silent_daemon.kill();
    let _ = silent_daemon.wait();

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("systemctl --user start gram"), "{stderr}");
}

#[test]
fn wait_for_daemon_times_out_when_no_daemon_claims_bus_name() {
    let bus = PrivateBus::start();
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("run");
    fs::create_dir_all(&runtime).unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["wait_timeout_child", "--exact", "--ignored"])
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("GRAM_TEST_WAIT_BUS", &bus.address)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
#[ignore = "spawned by wait_for_daemon_times_out_when_no_daemon_claims_bus_name"]
async fn wait_timeout_child() {
    if std::env::var_os("GRAM_TEST_WAIT_BUS").is_none() {
        return;
    }
    let result = control::wait_for_daemon(Duration::from_millis(80)).await;
    assert_eq!(result, Err(control::ControlError::NoDaemon));
}

#[tokio::test]
#[ignore = "spawned by gram_settings_starts_gram_service_and_opens_settings_when_daemon_is_stopped"]
async fn fake_daemon_child() {
    let Ok(opened_path) = std::env::var("GRAM_TEST_OPENED") else {
        return;
    };
    struct ChildHandler {
        opened_path: String,
        done: tokio::sync::Mutex<Option<oneshot::Sender<()>>>,
    }
    impl ControlHandler for ChildHandler {
        async fn fix(&self) -> (bool, String) {
            (false, String::new())
        }
        async fn review(&self) -> bool {
            false
        }
        async fn rewrite(&self) -> bool {
            false
        }
        async fn open_settings(&self) -> bool {
            fs::write(&self.opened_path, "opened").unwrap();
            if let Some(done) = self.done.lock().await.take() {
                let _ = done.send(());
            }
            true
        }
        async fn mute(&self) -> (bool, String) {
            (false, String::new())
        }
        async fn toggle_always_on(&self) -> (bool, String) {
            (false, String::new())
        }
        async fn quit(&self) -> bool {
            false
        }
    }

    // Simulate daemon startup work before claiming org.gram.Gram.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let session = control::open_session().await.unwrap();
    let (tx, rx) = oneshot::channel();
    control::register(
        &session,
        ChildHandler {
            opened_path,
            done: tokio::sync::Mutex::new(Some(tx)),
        },
    )
    .await
    .unwrap();
    if let Ok(ready_path) = std::env::var("GRAM_TEST_READY") {
        fs::write(&ready_path, "ready").unwrap();
    }
    let _ = timeout(Duration::from_secs(5), rx).await;
}

#[tokio::test]
#[ignore = "spawned by gram_mute_names_how_to_start_when_daemon_fails_to_reply"]
async fn silent_mute_daemon_child() {
    let Ok(ready_path) = std::env::var("GRAM_TEST_READY") else {
        return;
    };
    struct HangingMute;
    impl ControlHandler for HangingMute {
        async fn fix(&self) -> (bool, String) {
            (false, String::new())
        }
        async fn review(&self) -> bool {
            false
        }
        async fn rewrite(&self) -> bool {
            false
        }
        async fn open_settings(&self) -> bool {
            false
        }
        async fn mute(&self) -> (bool, String) {
            std::future::pending().await
        }
        async fn toggle_always_on(&self) -> (bool, String) {
            (false, String::new())
        }
        async fn quit(&self) -> bool {
            false
        }
    }

    let session = control::open_session().await.unwrap();
    control::register(&session, HangingMute).await.unwrap();
    fs::write(&ready_path, "ready").unwrap();
    tokio::time::sleep(Duration::from_secs(10)).await;
}
