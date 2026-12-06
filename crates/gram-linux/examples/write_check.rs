//! Live driver for `scripts/check-writes.sh`. It talks to the focused field of
//! a fixture app through `LinuxPlatform` and exits non-zero when a check fails.
//! The script sets `AT_SPI_BUS_ADDRESS` and `HYPRLAND_INSTANCE_SIGNATURE`.
//! The fixtures hold fake text only.
//!
//! Modes:
//! * `fixed`: after `gram trigger fix`, "teh" became "the", still selected, with the caret kept.
//! * `limit`: a length-limited entry refuses a longer word and keeps its text and caret.
//! * `newline`: a multi-line field accepts a replacement that ends in a line break.
//! * `refused`: the focused field is read-only or a password field and is never read.

#[cfg(target_os = "linux")]
use atspi_proxies::text::TextProxy;
#[cfg(target_os = "linux")]
use gram_core::{
    Correction, PlatformAdapter,
    platform::{FieldId, GuardedReplace, ReplaceGuard},
};
#[cfg(target_os = "linux")]
use gram_linux::LinuxPlatform;
#[cfg(target_os = "linux")]
use zbus::proxy::CacheProperties;

/// The caret offset, read straight from the fixture over the accessibility bus.
#[cfg(target_os = "linux")]
async fn caret(id: &FieldId) -> i32 {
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
        .caret_offset()
        .await
        .unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).expect("mode");
    let platform = LinuxPlatform::connect(&zbus::Connection::session().await.unwrap())
        .await
        .unwrap();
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
    let before = platform.read(&field).await.unwrap();
    let caret_before = caret(&field).await;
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
            assert_eq!(caret(&field).await, caret_before);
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
