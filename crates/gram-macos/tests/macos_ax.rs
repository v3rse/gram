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
    Correction, PlatformAdapter,
    platform::{Focus, GuardedReplace, PlatformError, ReplaceGuard, ReplaceOutcome, TextSnapshot},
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
    let mut args = vec!["--field", field, "--text", text];
    if let Some(sel) = select {
        args.extend(["--select", sel]);
    }
    spawn_fixture_with(bin, &args).0
}

/// Spawn the fixture with `args` and return it with its `READY` line.
fn spawn_fixture_with(bin: &PathBuf, args: &[&str]) -> (FixtureProcess, String) {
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

fn wait_for_fixture_focus(platform: &MacPlatform, expect_field: bool) -> Result<Focus, String> {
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

#[test]
fn appkit_fixture_guarded_replace_undo_changed_refusal_and_secure_block() {
    if !MacPlatform::is_process_trusted() {
        eprintln!(
            "SKIP: Accessibility permission is not granted on this macOS host \
             (AXIsProcessTrusted() == false); AppKit fixture AX write tests require a Mac \
             with Accessibility enabled."
        );
        return;
    }

    let bin = build_ax_fixture();
    let platform = MacPlatform::connect().expect("MacPlatform::connect");

    // 1. Plain NSTextField: multi-edit replace with combining mark & emoji, Undo, and stale-snapshot refusal.
    {
        let sample = "cafe\u{0301} 😀 teh qwick";
        // "cafe\u{0301}" (5) + " " (1) + "😀" (2) + " " (1) = 9; "teh" has UTF-16 len 3
        let _fixture = spawn_fixture(&bin, "plain", sample, Some("9:3"));
        let focus = match wait_for_fixture_focus(&platform, true) {
            Ok(focus) => focus,
            Err(reason) => {
                let front = block_on(platform.focused_app());
                let fixture_frontmost = matches!(&front, Ok(Some(app)) if app.id == "ax_fixture");
                if !fixture_frontmost {
                    eprintln!(
                        "SKIP: AppKit fixture window could not become frontmost on this macOS \
                         host ({reason}); live AppKit AX write checks require an interactive macOS \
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

        let teh_start = sample.find("teh").unwrap();
        let qwick_start = sample.find("qwick").unwrap();
        let edits = [
            Correction::new(teh_start..teh_start + 3, "the"),
            Correction::new(qwick_start..qwick_start + 5, "quick"),
        ];
        let outcome = block_on(platform.replace(GuardedReplace {
            field: &field.id,
            expected: &snapshot,
            guard: ReplaceGuard::Snapshot,
            edits: &edits,
        }))
        .expect("guarded replace on plain NSTextField");
        assert_eq!(outcome, ReplaceOutcome::complete(2));

        let after = block_on(platform.read(&field.id)).expect("read after replace");
        let expected_after = "cafe\u{0301} 😀 the quick";
        assert_eq!(after.text, expected_after);
        assert_eq!(
            after.selection.as_ref().map(|r| &after.text[r.clone()]),
            Some("the")
        );

        // Stale snapshot must be refused with Changed and leave text untouched.
        assert_eq!(
            block_on(platform.replace(GuardedReplace {
                field: &field.id,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })),
            Err(PlatformError::Changed)
        );
        assert_eq!(
            block_on(platform.read(&field.id)).unwrap().text,
            expected_after
        );

        // Undo via ReplaceGuard::TextOnly restores the exact original text.
        let the_start = expected_after.find("the").unwrap();
        let quick_start = expected_after.find("quick").unwrap();
        let inverse = [
            Correction::new(the_start..the_start + 3, "teh"),
            Correction::new(quick_start..quick_start + 5, "qwick"),
        ];
        let undo_expected = TextSnapshot {
            text: expected_after.to_owned(),
            start: 0,
            selection: None,
            truncated: false,
        };
        let undo_outcome = block_on(platform.replace(GuardedReplace {
            field: &field.id,
            expected: &undo_expected,
            guard: ReplaceGuard::TextOnly,
            edits: &inverse,
        }))
        .expect("undo on plain NSTextField");
        assert_eq!(undo_outcome, ReplaceOutcome::complete(2));
        assert_eq!(block_on(platform.read(&field.id)).unwrap().text, sample);
    }

    // 2. Multiline NSTextView with CRLF and emoji: multi-edit replace and Undo.
    {
        let sample = "line1\r\n😀 teh\r\nfoxx";
        let _fixture = spawn_fixture(&bin, "textarea", sample, Some("0:0"));
        let focus = wait_for_fixture_focus(&platform, true).expect("textarea fixture focus");
        let field = focus.field.expect("NSTextView should be focused");
        assert!(!field.is_password);
        let snapshot = block_on(platform.read(&field.id)).expect("read NSTextView");
        assert_eq!(snapshot.text, sample);

        let teh_start = sample.find("teh").unwrap();
        let foxx_start = sample.find("foxx").unwrap();
        let edits = [
            Correction::new(teh_start..teh_start + 3, "the"),
            Correction::new(foxx_start..foxx_start + 4, "fox"),
        ];
        let outcome = block_on(platform.replace(GuardedReplace {
            field: &field.id,
            expected: &snapshot,
            guard: ReplaceGuard::Snapshot,
            edits: &edits,
        }))
        .expect("guarded replace on NSTextView");
        assert_eq!(outcome, ReplaceOutcome::complete(2));

        let expected_after = "line1\r\n😀 the\r\nfox";
        assert_eq!(
            block_on(platform.read(&field.id)).unwrap().text,
            expected_after
        );

        let the_start = expected_after.find("the").unwrap();
        let fox_start = expected_after.find("fox").unwrap();
        let inverse = [
            Correction::new(the_start..the_start + 3, "teh"),
            Correction::new(fox_start..fox_start + 3, "foxx"),
        ];
        let undo_expected = TextSnapshot {
            text: expected_after.to_owned(),
            start: 0,
            selection: None,
            truncated: false,
        };
        let undo_outcome = block_on(platform.replace(GuardedReplace {
            field: &field.id,
            expected: &undo_expected,
            guard: ReplaceGuard::TextOnly,
            edits: &inverse,
        }))
        .expect("undo on NSTextView");
        assert_eq!(undo_outcome, ReplaceOutcome::complete(2));
        assert_eq!(block_on(platform.read(&field.id)).unwrap().text, sample);
    }

    // 3. NSSecureTextField: replace() must fail closed with AccessDenied.
    {
        let _fixture = spawn_fixture(&bin, "secure", "s3cr3t-p@ssw0rd", None);
        let focus = wait_for_fixture_focus(&platform, true).expect("secure fixture focus");
        let field = focus
            .field
            .expect("NSSecureTextField should be reported as password field");
        assert!(field.is_password);
        let dummy_snapshot = TextSnapshot {
            text: String::new(),
            start: 0,
            selection: None,
            truncated: false,
        };
        let dummy_edits = [Correction::new(0..0, "x")];
        assert_eq!(
            block_on(platform.replace(GuardedReplace {
                field: &field.id,
                expected: &dummy_snapshot,
                guard: ReplaceGuard::TextOnly,
                edits: &dummy_edits,
            })),
            Err(PlatformError::AccessDenied),
            "replace() on NSSecureTextField must fail closed with AccessDenied"
        );
    }
}

#[test]
fn appkit_fixture_locates_fields_on_every_display_anchors_notices_and_watches_typing() {
    use futures::StreamExt;
    use gram_core::{Invalidation, platform::LocateTarget};

    if !MacPlatform::is_process_trusted() {
        eprintln!(
            "SKIP: Accessibility permission is not granted on this macOS host \
             (AXIsProcessTrusted() == false); AppKit fixture geometry and watch tests require \
             a Mac with Accessibility enabled."
        );
        return;
    }

    let bin = build_ax_fixture();
    let platform = MacPlatform::connect().expect("MacPlatform::connect");
    let sample = "teh fixture";
    let mut screens = 1;
    let mut work_areas = Vec::new();
    let mut last = None;
    let mut screen = 0;
    while screen < screens {
        // One fixture at a time, so focus can only be the new window.
        drop(last.take());
        let index = screen.to_string();
        let (fixture, ready) = spawn_fixture_with(
            &bin,
            &[
                "--field", "plain", "--text", sample, "--select", "0:0", "--screen", &index,
            ],
        );
        screens = ready
            .split_whitespace()
            .find_map(|part| part.strip_prefix("screens="))
            .and_then(|count| count.parse().ok())
            .unwrap_or(1);
        let focus = match wait_for_fixture_focus(&platform, true) {
            Ok(focus) => focus,
            Err(reason) => {
                let front = block_on(platform.focused_app());
                if !matches!(&front, Ok(Some(app)) if app.id == "ax_fixture") {
                    eprintln!(
                        "SKIP: AppKit fixture window could not become frontmost on this macOS \
                         host ({reason}); live geometry checks require an interactive macOS \
                         desktop session."
                    );
                    return;
                }
                panic!("{reason}");
            }
        };
        let field = focus.field.expect("plain NSTextField should be focused");

        // The 380x28 point field sits inside its window, on this screen's work area.
        let geometry =
            block_on(platform.locate(&field.id, LocateTarget::Field)).expect("locate the field");
        eprintln!("macOS geometry check (screen {screen} of {screens}): {geometry:?}");
        let bounds = geometry
            .bounds
            .expect("NSTextField reports AXPosition/AXSize");
        assert!(
            (bounds.width - 380.0).abs() < 1.0,
            "field width {}",
            bounds.width
        );
        assert_eq!(bounds.intersection(geometry.window), Some(bounds));
        assert_eq!(geometry.visible_bounds, Some(bounds));
        assert_eq!(
            geometry.work_area.intersection(geometry.window),
            Some(geometry.window),
            "the window opens inside the work area"
        );

        // The notice anchor finds the same window through the window server.
        let (window, area) = block_on(platform.notice_anchor()).expect("notice anchor");
        eprintln!("macOS notice anchor check (screen {screen}): window={window:?} area={area:?}");
        assert!(
            (window.x - geometry.window.x).abs() < 1.0
                && (window.y - geometry.window.y).abs() < 1.0,
            "window server {window:?} and Accessibility {:?} disagree",
            geometry.window
        );
        assert_eq!(area, geometry.work_area);
        work_areas.push(geometry.work_area);
        last = Some((fixture, field));
        screen += 1;
    }
    // Each display has its own work area.
    for (index, area) in work_areas.iter().enumerate() {
        assert!(
            !work_areas[..index].contains(area),
            "screens share a work area: {work_areas:?}"
        );
    }

    // Watch: a guarded replace in the focused field is a Text invalidation.
    let (_fixture, field) = last.expect("at least one screen");
    let mut stream = block_on(platform.watch()).expect("watch");
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::spawn(move || {
        while let Some(invalidation) = block_on(stream.next()) {
            if sender.send(invalidation).is_err() {
                break;
            }
        }
    });
    // Let the observer thread register on the fixture.
    thread::sleep(Duration::from_millis(500));
    let snapshot = block_on(platform.read(&field.id)).expect("read before replace");
    let edits = [Correction::new(0..3, "the")];
    block_on(platform.replace(GuardedReplace {
        field: &field.id,
        expected: &snapshot,
        guard: ReplaceGuard::Snapshot,
        edits: &edits,
    }))
    .expect("guarded replace");
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut seen = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match receiver.recv_timeout(left) {
            Ok(invalidation) => {
                seen.push(invalidation);
                if invalidation == Invalidation::Text {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        seen.contains(&Invalidation::Text),
        "expected a Text invalidation after typing, saw {seen:?}"
    );
}
