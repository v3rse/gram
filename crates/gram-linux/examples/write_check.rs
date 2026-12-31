//! Live driver for `scripts/check-writes.sh`. It talks to the focused field of
//! a fixture app through `LinuxPlatform` and exits non-zero when a check fails.
//! The script sets `AT_SPI_BUS_ADDRESS` and `HYPRLAND_INSTANCE_SIGNATURE`.
//! The fixtures hold fake text only.
//!
//! Modes:
//! * `fixed`: after `gram trigger fix`, "teh" became "the", still selected, with the caret kept.
//! * `limit`: a length-limited entry refuses a longer word and keeps its text and caret.
//! * `newline`: a multi-line field accepts a replacement that ends in a line break.
//! * `position`: a caret move invalidates a snapshot, then a fresh write and undo succeed.
//! * `commit-position`: the same check through the add-on on the private session bus.
//! * `commit-compose`: Rewrite and Undo preserve a blank line and any unselected signature.
//! * `commit-unsafe`: an unsafe second line leaves the entire passage unchanged.
//! * `commit-single`: Rewrite cannot add a break to a one-line compose body.
//! * `commit-textarea`: a native textarea still accepts a change to the line breaks.
//! * `refused`: the focused field is read-only or a password field and is never read.

#[cfg(target_os = "linux")]
use atspi_proxies::text::TextProxy;
#[cfg(target_os = "linux")]
use gram_core::{
    Correction, PlatformAdapter,
    platform::{FieldId, GuardedReplace, PlatformError, ReplaceGuard, ReplaceOutcome},
};
#[cfg(target_os = "linux")]
use gram_linux::LinuxPlatform;
#[cfg(target_os = "linux")]
use zbus::proxy::CacheProperties;

/// Talk directly to the fixture over the private accessibility bus.
#[cfg(target_os = "linux")]
async fn fixture_text(id: &FieldId) -> TextProxy<'_> {
    // Field ids look like `<window>:<pid>:<bus name>:<object path>`.
    let (destination, path) =
        id.0.splitn(3, ':')
            .nth(2)
            .and_then(|rest| rest.rsplit_once(':'))
            .expect("field id shape");
    let address = std::env::var("AT_SPI_BUS_ADDRESS").expect("AT_SPI_BUS_ADDRESS");
    let connection = zbus::connection::Builder::address(address.as_str())
        .unwrap()
        .build()
        .await
        .unwrap();
    TextProxy::builder(&connection)
        .destination(destination)
        .unwrap()
        .path(path)
        .unwrap()
        // Qt does not serve properties on its Text interface.
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .unwrap()
}

#[cfg(target_os = "linux")]
async fn move_caret(proxy: &TextProxy<'_>, offset: i32) {
    assert!(proxy.set_caret_offset(offset).await.unwrap());
    for _ in 0..100 {
        if proxy.caret_offset().await.unwrap() == offset {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the fixture did not move its caret");
}

#[cfg(target_os = "linux")]
async fn check_compose(platform: &LinuxPlatform, field: &FieldId, mode: &str) {
    use gram_core::{logline::Flow, platform::TextSnapshot};
    let before = platform.read(field).await.unwrap();
    let body = before.selection.clone().unwrap_or(0..before.text.len());
    let original = &before.text[body.clone()];
    let write = async |expected: &TextSnapshot, range, text: &str, guard, flow| {
        platform
            .replace_for_flow(
                GuardedReplace {
                    field,
                    expected,
                    guard,
                    edits: &[Correction::new(range, text)],
                },
                flow,
            )
            .await
    };
    let apply = async |text: &str, flow| {
        write(&before, body.clone(), text, ReplaceGuard::Snapshot, flow).await
    };
    let single_break = "That works.\nCan you confirm?";
    if mode == "commit-single" {
        assert!(original == "I can recieve it.");
        let result = apply(single_break, Flow::Rewrite).await;
        assert_eq!(result.unwrap_err().error, PlatformError::Unsupported);
        assert!(platform.read(field).await.unwrap() == before);
        return;
    }
    assert!(original == "I can recieve it.\n\nI will recieve it.");
    let matching = "That works.\n\nCan you confirm?";
    if mode == "commit-unsafe" {
        assert_eq!(before.caret, Some(0));
        assert_eq!(
            apply(matching, Flow::Rewrite).await.unwrap_err().error,
            PlatformError::Changed
        );
        assert!(platform.read(field).await.unwrap() == before);
        return;
    }
    let replacement = if mode == "commit-textarea" {
        "That works. Can you confirm?"
    } else {
        // Raw commits must not replace the breaks, even when already selected.
        assert_eq!(
            apply(matching, Flow::Fix).await.unwrap_err().error,
            PlatformError::Unsupported
        );
        assert_eq!(
            apply(single_break, Flow::Rewrite).await.unwrap_err().error,
            PlatformError::Unsupported
        );
        assert!(platform.read(field).await.unwrap() == before);
        matching
    };
    assert!(
        apply(replacement, Flow::Rewrite)
            .await
            .unwrap()
            .is_complete(1)
    );
    let after = platform.read(field).await.unwrap();
    let mut wanted = before.text.clone();
    wanted.replace_range(body.clone(), replacement);
    assert!(after.text == wanted);
    let written = body.start..body.start + replacement.len();
    let undo = write(
        &after,
        written,
        original,
        ReplaceGuard::TextOnly,
        Flow::Rewrite,
    )
    .await
    .unwrap();
    assert!(undo.is_complete(1));
    assert!(platform.read(field).await.unwrap().text == before.text);
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).expect("mode");
    let session = zbus::Connection::session().await.unwrap();
    let position_check = matches!(mode.as_str(), "position" | "commit-position");
    let compose_check = matches!(
        mode.as_str(),
        "commit-compose" | "commit-single" | "commit-unsafe" | "commit-textarea"
    );
    if mode == "commit-position" || compose_check {
        // The Chromium fixture replaces the daemon on the private bus. The
        // add-on still authorizes only the owner of the daemon's name.
        session.request_name("org.gram.Gram").await.unwrap();
    }
    let platform = LinuxPlatform::connect(&session).await.unwrap();
    let focus = platform.focus().await.unwrap().expect("a focused window");

    if mode == "refused" {
        match focus.field {
            None => {}
            Some(field) => {
                assert!(field.is_password, "a read-only field must not be found");
                assert!(platform.read(&field.id).await.is_err());
            }
        }
        return;
    }

    let field = focus.field.expect("a focused field").id;
    if compose_check {
        return check_compose(&platform, &field, &mode).await;
    }
    let proxy = fixture_text(&field).await;
    if position_check {
        // Start without a selection. The fixture has enough characters for both offsets.
        move_caret(&proxy, 8).await;
    }
    let before = platform.read(&field).await.unwrap();
    let caret_before = proxy.caret_offset().await.unwrap();
    let start = before
        .text
        .find("teh")
        .or_else(|| before.text.find("The"))
        .or_else(|| before.text.find("the"));
    let start = start.expect("seeded word");
    let range = start..start + 3;

    if mode == "fixed" {
        let selection = before.selection.clone().expect("a selection");
        assert!(
            before.text[range.clone()].eq_ignore_ascii_case("the"),
            "expected 'the' or 'The', got {:?}",
            &before.text[range.clone()]
        );
        assert_eq!(&before.text[selection.clone()], &before.text[range.clone()]);
        // The fixtures are ASCII, so byte and character offsets agree.
        assert_eq!(caret_before, selection.end as i32);
        return;
    }

    if position_check {
        assert!(before.selection.is_none());
        move_caret(&proxy, 7).await;
        let edits = [Correction::new(range.clone(), "the")];
        let stale = platform
            .replace(GuardedReplace {
                field: &field,
                expected: &before,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .await;
        assert_eq!(stale, Err(PlatformError::Changed));
        let current = platform.read(&field).await.unwrap();
        assert!(current.text == before.text && current.selection.is_none());
        assert_eq!(proxy.caret_offset().await.unwrap(), 7);

        let fixed = platform
            .replace(GuardedReplace {
                field: &field,
                expected: &current,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .await;
        assert_eq!(fixed, Ok(ReplaceOutcome::complete(1)));
        let after = platform.read(&field).await.unwrap();
        let mut wanted = before.text.clone();
        wanted.replace_range(range.clone(), "the");
        assert!(after.text == wanted);
        move_caret(&proxy, 6).await;
        let undo = platform
            .replace(GuardedReplace {
                field: &field,
                expected: &after,
                guard: ReplaceGuard::TextOnly,
                edits: &[Correction::new(range, "teh")],
            })
            .await;
        assert_eq!(undo, Ok(ReplaceOutcome::complete(1)));
        assert!(platform.read(&field).await.unwrap().text == before.text);
        return;
    }

    let replacement = if mode == "newline" { "the\n" } else { "their" };
    let edits = [Correction::new(range.clone(), replacement)];
    let result = platform
        .replace(GuardedReplace {
            field: &field,
            expected: &before,
            guard: ReplaceGuard::Snapshot,
            edits: &edits,
        })
        .await;
    let after = platform.read(&field).await.unwrap();

    match mode.as_str() {
        "limit" => {
            assert!(result.is_err(), "a longer word must not fit");
            // TextSnapshot has no Debug, so a failure never prints field text.
            assert!(after == before, "the original text must be restored");
            assert_eq!(proxy.caret_offset().await.unwrap(), caret_before);
        }
        "newline" => {
            result.unwrap();
            let mut wanted = before.text.clone();
            wanted.replace_range(range, replacement);
            assert!(after.text == wanted, "the line break must be written");
        }
        _ => panic!("unknown mode"),
    }
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), &'static str> {
    Err("This example uses the Linux host.")
}
