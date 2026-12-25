//! The `gram` command talking to the daemon's control socket.
#![cfg(target_os = "macos")]

#[path = "../../test-support/executable.rs"]
mod executable;

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use executable::write_executable;
use gram::host::{
    control::{self, ControlHandler},
    desktop::Desktop,
};
use tokio::{process::Command, sync::oneshot, time::timeout};

#[derive(Clone, Default)]
struct Daemon(Arc<Mutex<Vec<&'static str>>>);

impl Daemon {
    fn heard(&self, request: &'static str) -> bool {
        self.0.lock().unwrap().push(request);
        true
    }
}

impl ControlHandler for Daemon {
    async fn fix(&self) -> (bool, String) {
        (self.heard("fix"), "Applied by the daemon".into())
    }
    async fn review(&self) -> bool {
        self.heard("review")
    }
    async fn rewrite(&self) -> bool {
        self.heard("rewrite")
    }
    async fn open_settings(&self) -> bool {
        self.heard("settings")
    }
    async fn mute(&self) -> (bool, String) {
        (self.heard("mute"), "Muted by the daemon".into())
    }
    async fn toggle_always_on(&self) -> (bool, String) {
        unreachable!("only the tray asks")
    }
    async fn quit(&self) -> bool {
        unreachable!("only the tray asks")
    }
}

/// A short home: macOS's own temporary folder would not leave room for the socket path.
fn home() -> tempfile::TempDir {
    tempfile::tempdir_in("/tmp").unwrap()
}

/// Runs `gram` with extra environment overrides and returns success + combined output.
async fn gram_with_env(home: &Path, args: &[&str], extra_env: &[(&str, &Path)]) -> (bool, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gram"));
    cmd.args(args)
        .env("HOME", home)
        // The socket must not move with this.
        .env("TMPDIR", "/nonexistent");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    let output = cmd.output().await.unwrap();
    let said = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8(said).unwrap().trim().to_owned(),
    )
}

/// Runs `gram` and returns whether it succeeded and what it printed on either stream.
async fn gram(home: &Path, args: &[&str]) -> (bool, String) {
    gram_with_env(home, args, &[]).await
}

#[tokio::test]
async fn the_command_talks_to_the_daemon_over_the_socket() {
    let home = home();
    let daemon = Daemon::default();
    let directory = home.path().join("Library/Application Support/gram/run");
    let _server = control::serve(&directory, daemon.clone()).unwrap();

    assert_eq!(
        gram(home.path(), &["trigger", "fix"]).await,
        (true, "Applied by the daemon".into())
    );
    assert!(gram(home.path(), &["trigger", "review"]).await.0);
    assert!(gram(home.path(), &["trigger", "rewrite"]).await.0);
    assert!(gram(home.path(), &["settings"]).await.0);
    assert_eq!(
        gram(home.path(), &["mute"]).await,
        (true, "Muted by the daemon".into())
    );

    assert_eq!(
        *daemon.0.lock().unwrap(),
        ["fix", "review", "rewrite", "settings", "mute"]
    );
    assert!(!home.path().join(".config").exists());
}

#[tokio::test]
async fn without_a_daemon_only_mute_works() {
    let home = home();

    assert_eq!(
        gram(home.path(), &["trigger", "fix"]).await,
        (false, "Cannot contact the gram daemon.".into())
    );
    assert_eq!(
        gram_with_env(
            home.path(),
            &["settings"],
            &[("GRAM_DAEMON", Path::new("/nonexistent"))],
        )
        .await,
        (false, "Could not start the gram daemon.".into())
    );
    assert_eq!(
        gram(home.path(), &["mute"]).await,
        (true, "Sounds muted".into())
    );
    assert_eq!(
        fs::read_to_string(home.path().join(".config/gram/config.toml")).unwrap(),
        "[general]\nsounds = false\n"
    );
}

#[tokio::test]
async fn gram_settings_starts_daemon_and_opens_settings_when_daemon_is_stopped() {
    let home = home();
    let scratch = home.path().join("stub");
    fs::create_dir_all(&scratch).unwrap();
    let log = scratch.join("daemon.log");
    let opened = scratch.join("opened");
    let pid_file = scratch.join("daemon.pid");
    let stub = scratch.join("gram-daemon-stub");
    let exe = std::env::current_exe().unwrap();
    write_executable(
        &stub,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n\
             [ \"$1\" = 'daemon' ] || exit 2\n\
             GRAM_TEST_OPENED='{}' GRAM_TEST_PID='{}' '{}' fake_settings_daemon_child --exact --ignored >/dev/null 2>&1 &\n",
            log.display(),
            opened.display(),
            pid_file.display(),
            exe.display(),
        ),
    );

    struct PidGuard(std::path::PathBuf);
    impl Drop for PidGuard {
        fn drop(&mut self) {
            if let Ok(text) = fs::read_to_string(&self.0)
                && let Ok(pid) = text.trim().parse::<libc::pid_t>()
                && pid > 1
            {
                // SAFETY: `pid` was recorded by our own `fake_settings_daemon_child` process.
                unsafe {
                    let _ = libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }
    let _guard = PidGuard(pid_file.clone());

    let (ok, said) = gram_with_env(home.path(), &["settings"], &[("GRAM_DAEMON", &stub)]).await;
    if cfg!(feature = "local-only") {
        assert!(!ok);
        assert!(!log.exists(), "the tester launched a substitute daemon");
        return;
    }
    assert!(ok, "gram settings failed: {said}");
    assert_eq!(fs::read_to_string(&log).unwrap(), "daemon\n");
    assert!(
        opened.exists(),
        "newly started daemon did not receive open_settings"
    );
}

#[tokio::test]
#[ignore = "spawned by gram_settings_starts_daemon_and_opens_settings_when_daemon_is_stopped"]
async fn fake_settings_daemon_child() {
    let Ok(opened_path) = std::env::var("GRAM_TEST_OPENED") else {
        return;
    };
    if let Ok(pid_path) = std::env::var("GRAM_TEST_PID") {
        let _ = fs::write(pid_path, std::process::id().to_string());
    }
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

    tokio::time::sleep(Duration::from_millis(100)).await;
    let desktop = Desktop::connect().await.unwrap();
    let (tx, rx) = oneshot::channel();
    desktop
        .serve_control(ChildHandler {
            opened_path,
            done: tokio::sync::Mutex::new(Some(tx)),
        })
        .await
        .unwrap();
    let _ = timeout(Duration::from_secs(5), rx).await;
}

#[test]
fn desktop_serve_control_answers_the_cli_in_isolated_home() {
    let home = home();
    let exe = std::env::current_exe().unwrap();
    let status = std::process::Command::new(exe)
        .args([
            "--exact",
            "desktop_serve_control_child",
            "--ignored",
            "--nocapture",
        ])
        .env("HOME", home.path())
        .env("TMPDIR", "/nonexistent")
        .env("GRAM_TEST_MACOS_DESKTOP_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success(), "desktop_serve_control_child failed");
}

#[tokio::test]
#[ignore]
async fn desktop_serve_control_child() {
    if std::env::var_os("GRAM_TEST_MACOS_DESKTOP_CHILD").is_none() {
        return;
    }
    let home = Path::new(&std::env::var_os("HOME").unwrap()).to_path_buf();
    let desktop = Desktop::connect()
        .await
        .expect("Desktop::connect succeeds on macOS");
    let daemon = Daemon::default();
    desktop
        .serve_control(daemon.clone())
        .await
        .expect("Desktop::serve_control binds the private socket");

    assert_eq!(
        gram(&home, &["trigger", "fix"]).await,
        (true, "Applied by the daemon".into())
    );
    assert!(gram(&home, &["trigger", "review"]).await.0);
    assert!(gram(&home, &["trigger", "rewrite"]).await.0);
    assert!(gram(&home, &["settings"]).await.0);
    assert_eq!(
        gram(&home, &["mute"]).await,
        (true, "Muted by the daemon".into())
    );
    assert_eq!(
        *daemon.0.lock().unwrap(),
        ["fix", "review", "rewrite", "settings", "mute"]
    );
}
