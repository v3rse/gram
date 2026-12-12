//! The AppKit `ax_fixture` for the live macOS tests: build it, start it, wait for its
//! focus, and run one fixture at a time.
//!
//! Every fixture window is the app `ax_fixture`, so two tests with fixtures open at once
//! would read and edit each other's fields. Each test holds [`lock`] for its whole body.

#![allow(dead_code)]

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use futures::executor::block_on;
use gram_core::{PlatformAdapter, platform::Focus};
use gram_macos::MacPlatform;

static FIXTURES: Mutex<()> = Mutex::new(());

/// Hold this for a whole test that opens fixtures. A failed test does not block the rest.
pub fn lock() -> MutexGuard<'static, ()> {
    FIXTURES.lock().unwrap_or_else(|error| error.into_inner())
}

pub struct FixtureProcess {
    pub(super) child: Child,
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        // Closing stdin tells ax_fixture to exit cleanly; kill as a fallback.
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn build_ax_fixture() -> PathBuf {
    let status = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "-p",
            "gram-macos",
            "--example",
            "ax_fixture",
        ])
        .status()
        .expect("invoke cargo build for ax_fixture");
    assert!(status.success(), "building ax_fixture failed");

    // Resolve the built example binary next to the current test executable's deps dir.
    let current = std::env::current_exe().expect("current_exe");
    let target_profile_dir = current
        .parent()
        .and_then(|p| p.parent())
        .expect("target/<profile> directory");
    let path = target_profile_dir.join("examples").join("ax_fixture");
    assert!(
        path.is_file(),
        "expected ax_fixture binary at {}",
        path.display()
    );
    path
}

pub fn spawn_fixture(
    bin: &PathBuf,
    field: &str,
    text: &str,
    select: Option<&str>,
) -> FixtureProcess {
    let mut args = vec!["--field", field, "--text", text];
    if let Some(sel) = select {
        args.extend(["--select", sel]);
    }
    spawn_fixture_with(bin, &args).0
}

/// Spawn the fixture with `args` and return it with its `READY` line.
pub fn spawn_fixture_with(bin: &PathBuf, args: &[&str]) -> (FixtureProcess, String) {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    let mut child = cmd.spawn().expect("spawn ax_fixture");
    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read READY line");
    assert!(
        line.starts_with("READY pid="),
        "ax_fixture did not signal READY: {line:?}"
    );
    (FixtureProcess { child }, line)
}

pub fn wait_for_fixture_focus(platform: &MacPlatform, expect_field: bool) -> Result<Focus, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let front = block_on(platform.focused_app());
        let focus = block_on(platform.focus());
        if let Ok(Some(f)) = &focus
            && f.app.id == "ax_fixture"
            && (!expect_field || f.field.is_some())
        {
            return Ok(f.clone());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for ax_fixture focus (last focused_app={front:?}, last focus={focus:?})"
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}
