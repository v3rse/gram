//! Real macOS runtime checks for `MacPlatform` and the AppKit `ax_fixture`.
//!
//! Workspace identity checks always run on macOS. Accessibility tests require
//! `AXIsProcessTrusted() == true`; on GitHub Actions `macos-15` runners where
//! Accessibility permission is not granted, those checks print a clear skip notice
//! and exit cleanly rather than failing CI.

#![cfg(target_os = "macos")]

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use futures::executor::block_on;
use gram_core::{
    PlatformAdapter,
    platform::{Focus, PlatformError},
};
use gram_macos::MacPlatform;

#[test]
fn connect_and_workspace_identity_work_without_accessibility_grant() {
    let platform = MacPlatform::connect().expect("MacPlatform::connect succeeds on macOS");
    let trusted = MacPlatform::is_process_trusted();
    let secure_input = MacPlatform::is_secure_event_input_enabled();
    eprintln!(
        "macOS runtime check: AXIsProcessTrusted={trusted}, IsSecureEventInputEnabled={secure_input}"
    );

    block_on(async {
        // NSWorkspace queries do not require Accessibility permission.
        let front = platform.focused_app().await;
        assert!(
            matches!(front, Ok(_) | Err(PlatformError::AccessDenied)),
            "unexpected focused_app result: {front:?}"
        );
        let apps = platform.open_apps().await.expect("open_apps succeeds");
        for app in &apps {
            assert!(!app.id.is_empty(), "open_apps returned empty id: {app:?}");
            assert!(
                !app.name.is_empty(),
                "open_apps returned empty name: {app:?}"
            );
        }

        // Without Accessibility grant (and without Secure Event Input), focus() must fail
        // closed with AccessDenied (or Ok(None) if the headless runner has no frontmost app).
        if !trusted && !secure_input {
            let focus = platform.focus().await;
            assert!(
                matches!(focus, Ok(None) | Err(PlatformError::AccessDenied)),
                "untrusted focus() must fail closed, got {focus:?}"
            );
        }
    });
}

struct FixtureProcess {
    child: Child,
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        // Closing stdin tells ax_fixture to exit cleanly; kill as a fallback.
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn build_ax_fixture() -> PathBuf {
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

fn spawn_fixture(bin: &PathBuf, field: &str, text: &str, select: Option<&str>) -> FixtureProcess {
    let mut cmd = Command::new(bin);
    cmd.args(["--field", field, "--text", text])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(sel) = select {
        cmd.args(["--select", sel]);
    }
    let mut child = cmd.spawn().expect("spawn ax_fixture");
    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read READY line");
    assert!(
        line.starts_with("READY pid="),
        "ax_fixture did not signal READY: {line:?}"
    );
    FixtureProcess { child }
}

fn wait_for_fixture_focus(platform: &MacPlatform, expect_field: bool) -> Result<Focus, String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last_app = None;
    let mut last_focus = None;
    loop {
        let front = block_on(platform.focused_app());
        let focus = block_on(platform.focus());
        if let Ok(Some(f)) = &focus
            && f.app.id == "ax_fixture"
            && (!expect_field || f.field.is_some())
        {
            return Ok(f.clone());
        }
        last_app = Some(format!("{front:?}"));
        last_focus = Some(format!("{focus:?}"));
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for ax_fixture focus (last focused_app={}, last focus={})",
                last_app.as_deref().unwrap_or("none"),
                last_focus.as_deref().unwrap_or("none"),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn appkit_fixture_reads_text_and_blocks_secure_field() {
    if !MacPlatform::is_process_trusted() {
        eprintln!(
            "SKIP: Accessibility permission is not granted on this macOS host \
             (AXIsProcessTrusted() == false); AppKit fixture AX tests require a Mac \
             with Accessibility enabled."
        );
        return;
    }

    let bin = build_ax_fixture();
    let platform = MacPlatform::connect().expect("MacPlatform::connect");

    // 1. Plain NSTextField with combining mark, emoji surrogate pair, and UTF-16 selection.
    {
        let sample = "cafe\u{0301} 😀 teh";
        // "cafe\u{0301}" (5) + " " (1) + "😀" (2) + " " (1) = 9; "teh" has len 3
        let _fixture = spawn_fixture(&bin, "plain", sample, Some("9:3"));
        let focus = match wait_for_fixture_focus(&platform, true) {
            Ok(focus) => focus,
            Err(reason) => {
                // On headless CI runners (such as GitHub Actions macos-15), AXIsProcessTrusted()
                // may report true while WindowServer does not allow activating an interactive
                // GUI window. Skip cleanly if the fixture never became frontmost.
                let front = block_on(platform.focused_app());
                let fixture_frontmost = matches!(&front, Ok(Some(app)) if app.id == "ax_fixture");
                if !fixture_frontmost {
                    eprintln!(
                        "SKIP: AppKit fixture window could not become frontmost on this macOS \
                         host ({reason}); live AppKit AX checks require an interactive macOS \
                         desktop session."
                    );
                    return;
                }
                panic!("{reason}");
            }
        };
        let field = focus.field.expect("plain NSTextField should be focused");
        assert!(!field.is_password);
        let snapshot = block_on(platform.read(&field.id)).expect("read plain NSTextField");
        assert_eq!(snapshot.text, sample);
        let sel = snapshot.selection.expect("expected selection on 'teh'");
        assert_eq!(&snapshot.text[sel], "teh");
    }

    // 2. NSSecureTextField: must be classified as password and NEVER read.
    {
        let _fixture = spawn_fixture(&bin, "secure", "s3cr3t-p@ssw0rd", None);
        let focus = wait_for_fixture_focus(&platform, true).expect("secure fixture focus");
        let field = focus
            .field
            .expect("NSSecureTextField should be reported as password field");
        assert!(
            field.is_password,
            "NSSecureTextField must have is_password=true"
        );
        assert_eq!(
            block_on(platform.read(&field.id)).err(),
            Some(PlatformError::AccessDenied),
            "read() on NSSecureTextField must fail closed with AccessDenied"
        );
    }

    // 3. Multi-line NSTextView with CRLF and emoji.
    {
        let sample = "line1\r\n😀 line2";
        // "line1" (5) + "\r\n" (2) + "😀" (2) + " " (1) = 10; "line2" has len 5
        let _fixture = spawn_fixture(&bin, "textarea", sample, Some("10:5"));
        let focus = wait_for_fixture_focus(&platform, true).expect("textarea fixture focus");
        let field = focus.field.expect("NSTextView should be focused");
        assert!(!field.is_password);
        let snapshot = block_on(platform.read(&field.id)).expect("read NSTextView");
        assert_eq!(snapshot.text, sample);
        let sel = snapshot.selection.expect("expected selection on 'line2'");
        assert_eq!(&snapshot.text[sel], "line2");
    }

    // 4. Read-only NSTextField: must not be offered as an editable field.
    {
        let _fixture = spawn_fixture(&bin, "readonly", "cannot edit", None);
        let focus = wait_for_fixture_focus(&platform, false).expect("readonly fixture focus");
        assert!(
            focus.field.is_none(),
            "read-only NSTextField must report field=None, got {:?}",
            focus.field
        );
    }
}
