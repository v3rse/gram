//! Real macOS runtime checks for `MacPlatform` and the AppKit `ax_fixture`.
//!
//! Workspace identity checks always run on macOS. Accessibility tests require
//! `AXIsProcessTrusted() == true`; on GitHub Actions `macos-15` runners where
//! Accessibility permission is not granted, those checks print a clear skip notice
//! and exit cleanly rather than failing CI.

#![cfg(target_os = "macos")]

use futures::executor::block_on;
use gram_core::{
    Correction, PlatformAdapter,
    platform::{GuardedReplace, PlatformError, ReplaceGuard, ReplaceOutcome, TextSnapshot},
};
use gram_macos::MacPlatform;

mod fixture;

use fixture::{build_ax_fixture, spawn_fixture, wait_for_fixture_focus};

#[test]
#[ignore = "opens a disposable Chrome window on an Accessibility-trusted desktop"]
fn chrome_editor_uses_guarded_replace() {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplicationActivationOptions, NSRunningApplication, NSWorkspace,
        NSWorkspaceOpenConfiguration,
    };
    use objc2_foundation::{NSArray, NSError, NSString, NSURL};

    struct ChromeFixture(Retained<NSRunningApplication>);

    impl Drop for ChromeFixture {
        fn drop(&mut self) {
            self.0.forceTerminate();
        }
    }

    let _fixtures = fixture::lock();
    assert!(
        MacPlatform::is_process_trusted(),
        "Chrome fixture requires Accessibility"
    );
    let chrome =
        std::env::var("GRAM_CHROME_APP").expect("set GRAM_CHROME_APP to the Chrome app bundle");
    let directory = tempfile::tempdir().expect("create isolated Chrome profile");
    let html = directory.path().join("editor.html");
    std::fs::write(
        &html,
        r#"<!doctype html><meta charset="utf-8">
<title>gram Text access fixture</title><textarea autofocus>😀 teh fox</textarea>
<script>
  window.addEventListener("focus", () => document.querySelector("textarea").focus());
</script>"#,
    )
    .expect("write fixture HTML");
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setCreatesNewApplicationInstance(true);
    configuration.setAllowsRunningApplicationSubstitution(false);
    configuration.setActivates(true);
    configuration.setAddsToRecentItems(false);
    configuration.setPromptsUserIfNeeded(false);
    let profile = format!(
        "--user-data-dir={}",
        directory.path().join("profile").display()
    );
    configuration.setArguments(&NSArray::from_retained_slice(
        &[
            profile.as_str(),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--force-renderer-accessibility",
            "--use-mock-keychain",
            "--password-store=basic",
        ]
        .map(NSString::from_str),
    ));
    let chrome_url = NSURL::fileURLWithPath(&NSString::from_str(&chrome));
    let html_url = NSURL::fileURLWithPath(&NSString::from_str(
        html.to_str().expect("fixture path must be UTF-8"),
    ));
    let workspace = NSWorkspace::sharedWorkspace();
    let (launched, received) = mpsc::channel();
    let completion = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        // SAFETY: AppKit passes live or null objects for this completion block's duration.
        let report = unsafe {
            Retained::retain(app)
                .map(ChromeFixture)
                .ok_or_else(|| error.as_ref().map(NSError::code))
        };
        let _ = launched.send(report);
    });
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_retained_slice(&[html_url]),
        &chrome_url,
        &configuration,
        Some(&completion),
    );
    let chrome = received
        .recv_timeout(Duration::from_secs(30))
        .expect("macOS did not finish launching Chrome")
        .unwrap_or_else(|code| panic!("macOS refused to launch Chrome ({code:?})"));
    let pid = chrome.0.processIdentifier();
    let platform = MacPlatform::connect().expect("connect to macOS");
    let deadline = Instant::now() + Duration::from_secs(45);
    let (field, snapshot) = loop {
        assert!(
            !chrome.0.isTerminated(),
            "Chrome exited before the fixture editor was ready"
        );
        let front = workspace.frontmostApplication();
        let stage = if front.is_some_and(|app| app.processIdentifier() == pid) {
            match block_on(platform.focus()) {
                Ok(Some(focus)) => match focus.field {
                    Some(field) if !field.is_password => match block_on(platform.read(&field.id)) {
                        Ok(snapshot) if snapshot.text == "😀 teh fox" => {
                            break (field.id, snapshot);
                        }
                        Ok(_) => "Chrome focused a different field".into(),
                        Err(error) => format!("Chrome field read failed ({error:?})"),
                    },
                    Some(_) => "Chrome focused a secure field".into(),
                    None => "Chrome exposed no editable field".into(),
                },
                Ok(None) => "Chrome lost focus".into(),
                Err(error) => format!("Chrome field lookup failed ({error:?})"),
            }
        } else {
            chrome
                .0
                .activateWithOptions(NSApplicationActivationOptions::empty());
            "Chrome window did not become frontmost".into()
        };
        assert!(
            Instant::now() < deadline,
            "the Chrome fixture editor did not become accessible: {stage}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };

    let edits = [Correction::new(5..8, "thé")];
    let replace = block_on(platform.replace(GuardedReplace {
        field: &field,
        expected: &snapshot,
        guard: ReplaceGuard::Snapshot,
        edits: &edits,
    }));
    assert_eq!(replace, Ok(ReplaceOutcome::complete(1)));
    let result = block_on(platform.read(&field)).expect("read the edited Chrome field");
    assert!(result.text == "😀 thé fox");
}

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

#[test]
fn appkit_fixture_reads_text_and_blocks_secure_field() {
    let _fixtures = fixture::lock();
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
    let _fixtures = fixture::lock();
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
