//! The `gram` command talking to the daemon's control socket.
#![cfg(target_os = "macos")]

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

use gram::host::control::{self, ControlHandler};
use tokio::process::Command;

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

/// Runs `gram` and returns whether it succeeded and what it printed on either stream.
async fn gram(home: &Path, args: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_gram"))
        .args(args)
        .env("HOME", home)
        // The socket must not move with this.
        .env("TMPDIR", "/nonexistent")
        .output()
        .await
        .unwrap();
    let said = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8(said).unwrap().trim().to_owned(),
    )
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
        gram(home.path(), &["settings"]).await,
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
