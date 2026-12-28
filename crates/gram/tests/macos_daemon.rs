//! macOS `gram daemon` smoke test: starts the real daemon in an isolated `HOME`, talks to it
//! over the private control socket via the CLI, verifies menu bar startup and single-instance
//! locking, and shuts it down cleanly with `SIGTERM`.

#![cfg(target_os = "macos")]

use std::{
    fs,
    io::Read,
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const START_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

struct DaemonGuard {
    child: Option<Child>,
}

impl DaemonGuard {
    fn spawn(home: &Path, tmpdir: &Path) -> Self {
        Self::spawn_program(
            Path::new(env!("CARGO_BIN_EXE_gram")),
            &["daemon"],
            home,
            tmpdir,
        )
    }

    fn spawn_program(program: &Path, args: &[&str], home: &Path, tmpdir: &Path) -> Self {
        let child = Command::new(program)
            .args(args)
            .env("HOME", home)
            .env("TMPDIR", tmpdir)
            .env("GRAM_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn gram daemon");
        Self { child: Some(child) }
    }

    fn wait_ready(&mut self, socket: &Path) {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                let mut stderr = String::new();
                if let Some(mut pipe) = self.child.as_mut().unwrap().stderr.take() {
                    let _ = pipe.read_to_string(&mut stderr);
                }
                panic!(
                    "gram daemon exited before binding {}: {status:?}; stderr: {stderr}",
                    socket.display()
                );
            }
            if socket.exists() && UnixStream::connect(socket).is_ok() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for control socket {}",
                socket.display()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop_gracefully(mut self) -> ExitStatus {
        let mut child = self.child.take().unwrap();
        let pid = libc::pid_t::try_from(child.id()).expect("valid child pid");
        // SAFETY: `child` is our own live subprocess (not yet waited).
        assert_eq!(
            unsafe { libc::kill(pid, libc::SIGTERM) },
            0,
            "send SIGTERM to gram daemon"
        );
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("gram daemon did not exit cleanly after SIGTERM");
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_for_tray(home: &Path) {
    let log_path = home.join("Library/Logs/gram/gram.log");
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let log = match fs::read_to_string(&log_path) {
            Ok(log) => log,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => panic!("read daemon log: {error}"),
        };
        assert!(
            !log.contains("step=tray result=failed"),
            "macOS menu bar startup failed: {log}"
        );
        if log.contains("step=tray result=ok") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for macOS menu bar startup: {log}"
        );
        thread::sleep(Duration::from_millis(25));
    }
}

fn run_gram(home: &Path, args: &[&str]) -> (ExitStatus, String, String) {
    run_program(Path::new(env!("CARGO_BIN_EXE_gram")), home, args)
}

fn run_program(program: &Path, home: &Path, args: &[&str]) -> (ExitStatus, String, String) {
    let output = Command::new(program)
        .args(args)
        .env("HOME", home)
        // Control socket lives under ~/Library/Application Support/gram/run, not TMPDIR.
        .env("TMPDIR", "/nonexistent")
        .output()
        .unwrap();
    (
        output.status,
        String::from_utf8(output.stdout).unwrap().trim().to_owned(),
        String::from_utf8(output.stderr).unwrap().trim().to_owned(),
    )
}

#[test]
fn macos_daemon_starts_answers_cli_and_shuts_down_cleanly() {
    // Keep HOME short so the control socket fits macOS's 104-byte sun_path limit.
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let tmpdir = home.path().join("tmp");
    fs::create_dir(&tmpdir).unwrap();

    let socket = home
        .path()
        .join("Library/Application Support/gram/run/control.sock");
    let mut daemon = DaemonGuard::spawn(home.path(), &tmpdir);
    daemon.wait_ready(&socket);
    wait_for_tray(home.path());

    // A second daemon in the same HOME is refused by the control lock.
    let (_, doctor, _) = run_gram(home.path(), &["doctor"]);
    assert!(doctor.contains("Accessibility:"), "{doctor}");
    assert!(!doctor.contains("gram is not running"), "{doctor}");
    assert!(!doctor.contains("Correction assets:"), "{doctor}");

    let (dup_status, _dup_out, dup_err) = run_gram(home.path(), &["daemon"]);
    assert!(!dup_status.success());
    assert_eq!(dup_err, "gram is already running");

    // `gram mute` answers over the control socket and updates config.toml.
    let (mute_status, mute_out, mute_err) = run_gram(home.path(), &["mute"]);
    assert!(mute_status.success(), "mute failed: {mute_err}");
    assert_eq!(mute_out, "Sounds muted");
    assert_eq!(
        fs::read_to_string(home.path().join(".config/gram/config.toml")).unwrap(),
        "[general]\nsounds = false\n"
    );

    let (unmute_status, unmute_out, unmute_err) = run_gram(home.path(), &["mute"]);
    assert!(unmute_status.success(), "unmute failed: {unmute_err}");
    assert_eq!(unmute_out, "Sounds on");

    // `gram trigger` subcommands reach the daemon over the control socket.
    let (review_status, _review_out, review_err) = run_gram(home.path(), &["trigger", "review"]);
    assert!(
        review_status.success(),
        "trigger review failed: {review_err}"
    );

    let (rewrite_status, _rewrite_out, rewrite_err) =
        run_gram(home.path(), &["trigger", "rewrite"]);
    assert!(
        rewrite_status.success(),
        "trigger rewrite failed: {rewrite_err}"
    );

    let (_fix_status, fix_out, fix_err) = run_gram(home.path(), &["trigger", "fix"]);
    assert_ne!(
        fix_err, "Cannot contact the gram daemon.",
        "trigger fix did not reach the daemon"
    );
    assert!(
        !fix_out.is_empty() || !fix_err.is_empty(),
        "trigger fix returned no daemon reply"
    );

    // Clean shutdown on SIGTERM exits 0 and removes the control socket.
    let stop_status = daemon.stop_gracefully();
    assert!(
        stop_status.success(),
        "expected exit code 0 on SIGTERM, got {stop_status:?}"
    );
    assert!(
        !socket.exists(),
        "control socket {} was not cleaned up on shutdown",
        socket.display()
    );
    let log = fs::read_to_string(home.path().join("Library/Logs/gram/gram.log"))
        .expect("daemon wrote gram.log");
    assert!(
        log.contains("step=startup result=ok"),
        "expected startup ok in log: {log}"
    );
    assert_eq!(
        log.matches("step=tray result=ok").count(),
        1,
        "expected one macOS menu bar startup: {log}"
    );

    let (after_status, _after_out, after_err) = run_gram(home.path(), &["trigger", "fix"]);
    assert!(!after_status.success());
    assert_eq!(after_err, "Cannot contact the gram daemon.");
}

#[test]
#[ignore = "requires the signed gram.app from scripts/mac-dev.sh"]
fn bundled_launch_without_arguments_starts_setup_and_daemon() {
    let bundle = std::env::var_os("GRAM_MACOS_APP").expect("set GRAM_MACOS_APP");
    let binary = Path::new(&bundle).join("Contents/MacOS/gram");
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let socket = home
        .path()
        .join("Library/Application Support/gram/run/control.sock");
    let mut daemon = DaemonGuard::spawn_program(&binary, &[], home.path(), home.path());
    daemon.wait_ready(&socket);
    let (setup_status, _, setup_err) = run_gram(home.path(), &["setup"]);
    assert!(setup_status.success(), "{setup_err}");

    let (status, prompt, error) = run_program(&binary, home.path(), &["reset"]);
    assert!(status.success(), "{error}");
    assert!(prompt.contains("Stop gram and remove"), "{prompt}");
    assert!(socket.exists(), "reset with no consent stopped the daemon");
    assert!(daemon.stop_gracefully().success());
    assert!(!socket.exists());
}
