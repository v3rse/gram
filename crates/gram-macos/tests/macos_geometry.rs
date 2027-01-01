//! Live macOS geometry and focus-watch checks on the AppKit `ax_fixture`.
//!
//! This test has its own `main` (`harness = false`), so it runs on the process's main
//! thread like the daemon's AppKit loop. `locate` there reads `NSScreen` directly. A
//! second thread then asks for the notice anchor while the main thread turns its run loop,
//! which checks the main-queue path the daemon's worker threads use. The fixture opens on
//! every display in turn.
//!
//! It skips with a notice when Accessibility permission is missing or the fixture cannot
//! become frontmost.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod fixture;

#[cfg(target_os = "macos")]
#[path = "fixture/review.rs"]
mod review;

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use futures::{StreamExt, executor::block_on};
    use gram_core::{
        Correction, Invalidation, PlatformAdapter,
        platform::{GuardedReplace, LocateTarget, ReplaceGuard, ScreenRect},
    };
    use gram_macos::MacPlatform;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWorkspace};
    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};

    use crate::fixture::{build_ax_fixture, spawn_fixture_with, wait_for_fixture_focus};

    /// Service AppKit events while waiting for a fixture switch or a worker reply.
    fn wait_on_main<T>(limit: Duration, mut poll: impl FnMut() -> Option<T>) -> Option<T> {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Some(value) = poll() {
                return Some(value);
            }
            // SAFETY: `kCFRunLoopDefaultMode` is an immutable framework constant.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, 0.02, true);
        }
        poll()
    }

    fn inside(inner: ScreenRect, outer: ScreenRect) -> bool {
        inner.intersection(outer) == Some(inner)
    }

    // Measure both cases before asserting so one refusal cannot hide the control.
    fn review_geometry(bin: &std::path::PathBuf, platform: &MacPlatform) {
        use crate::review::{LONG, SHORT};
        let mut fits = Vec::new();
        for (case, text) in [("short", SHORT), ("long", LONG)] {
            let selection = format!("{}:0", text.encode_utf16().count());
            let (_editor, ready) = spawn_fixture_with(
                bin,
                &["--field", "review", "--text", text, "--select", &selection],
            );
            let pid: i32 = ready
                .split_whitespace()
                .find_map(|s| s.strip_prefix("pid="))
                .unwrap()
                .parse()
                .unwrap();
            // The previous and current editors have the same app name. Let
            // NSWorkspace process activation before asking AX for the new field.
            let workspace = NSWorkspace::sharedWorkspace();
            let field = wait_on_main(Duration::from_secs(5), || {
                if workspace.frontmostApplication()?.processIdentifier() != pid {
                    return None;
                }
                let focus = block_on(platform.focus()).ok()??;
                focus.field.filter(|field| {
                    focus.app.id == "ax_fixture" && field.id.0.starts_with(&format!("ax:{pid}:"))
                })
            })
            .expect("focused Review fixture process and NSTextView");
            assert!(!field.is_password);
            let (geometry, placement) =
                block_on(platform.locate_surface(&field.id)).expect("locate the Review editor");
            let window = geometry.window;
            let relative = |r: ScreenRect| [r.x - window.x, r.y - window.y, r.width, r.height];
            let card = placement.and_then(|p| p.review_rect());
            let last = block_on(
                platform.locate(&field.id, LocateTarget::Range(text.len() - 1..text.len())),
            )
            .expect("locate the final character");
            println!(
                "Review {case} (window-relative pt): window={:?} usable={:?} field={:?} visible={:?} caret={:?} last={:?} capsule={:?} card={:?}",
                [window.width, window.height],
                window.intersection(geometry.work_area).map(relative),
                geometry.bounds.map(relative),
                geometry.visible_bounds.map(relative),
                geometry.caret.map(relative),
                last.bounds.map(relative),
                placement.map(|p| relative(p.capsule)),
                card.map(relative),
            );
            let visible_caret = geometry
                .caret
                .zip(geometry.visible_bounds)
                .is_some_and(|(caret, field)| inside(caret, field));
            fits.push(
                visible_caret
                    && card.is_some_and(|r| {
                        inside(r, window)
                            && inside(r, geometry.work_area)
                            && last.bounds.is_some_and(|glyph| r.y >= glyph.bottom())
                    }),
            );
        }
        assert_eq!(fits, [true, true], "Review must fit in both editors");
    }

    pub fn run() {
        println!("running 1 test");
        if !MacPlatform::is_process_trusted() {
            println!(
                "SKIP: Accessibility permission is not granted on this macOS host; \
                 geometry and watch checks need a Mac with Accessibility enabled."
            );
            println!("test result: ok. 0 passed; 0 failed; 1 ignored");
            return;
        }
        let mtm = MainThreadMarker::new().expect("a harness = false test runs on the main thread");
        // Connect this process to the window server, as the daemon's shell does.
        let _app = NSApplication::sharedApplication(mtm);

        let bin = build_ax_fixture();
        let platform = MacPlatform::connect().expect("MacPlatform::connect");
        let mut screens = 1;
        let mut work_areas = Vec::new();
        let mut last = None;
        let mut screen = 0;
        while screen < screens {
            drop(last.take());
            let index = screen.to_string();
            let (fixture, ready) = spawn_fixture_with(
                &bin,
                &[
                    "--field",
                    "plain",
                    "--text",
                    "teh fixture",
                    "--select",
                    "0:0",
                    "--screen",
                    &index,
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
                        println!("SKIP: the AppKit fixture could not become frontmost ({reason}).");
                        println!("test result: ok. 0 passed; 0 failed; 1 ignored");
                        return;
                    }
                    panic!("{reason}");
                }
            };
            let field = focus.field.expect("plain NSTextField should be focused");

            // On the main thread: NSScreen directly.
            let geometry = block_on(platform.locate(&field.id, LocateTarget::Field))
                .expect("locate the field");
            println!("macOS geometry check (screen {screen} of {screens}): {geometry:?}");
            let bounds = geometry
                .bounds
                .expect("NSTextField reports AXPosition/AXSize");
            // The 380x28 point frame plus about a point of focus ring on every side
            // (382x30 on the macos-15 runner), in points at any backing scale.
            assert!(
                (bounds.width - 380.0).abs() <= 4.0 && (bounds.height - 28.0).abs() <= 4.0,
                "field size {}x{}",
                bounds.width,
                bounds.height
            );
            assert!(inside(bounds, geometry.window), "field inside its window");
            assert_eq!(geometry.visible_bounds, Some(bounds));
            assert!(
                inside(geometry.window, geometry.work_area),
                "the fixture opens inside its screen's work area"
            );

            // Off the main thread: through the main queue while this thread turns its loop.
            let (sender, receiver) = mpsc::channel();
            let worker = MacPlatform::connect().expect("MacPlatform::connect");
            thread::spawn(move || {
                let _ = sender.send(block_on(worker.notice_anchor()));
            });
            let (window, area) = wait_on_main(Duration::from_secs(5), || receiver.try_recv().ok())
                .expect("notice anchor answers")
                .expect("notice anchor");
            println!(
                "macOS notice anchor check (screen {screen}): window={window:?} area={area:?}"
            );
            assert!(
                (window.x - geometry.window.x).abs() < 1.0
                    && (window.y - geometry.window.y).abs() < 1.0,
                "window server {window:?} and Accessibility {:?} disagree",
                geometry.window
            );
            // Both paths read the same screen, but the Dock can resize between the two
            // reads as a newly launched app joins it (2 points on the macos-15 runner), so
            // compare the screen rather than the exact work area.
            assert!(
                inside(window, area),
                "the window sits in the anchor's work area"
            );
            let shared = area
                .intersection(geometry.work_area)
                .map_or(0.0, |part| part.width * part.height);
            let size = |rect: ScreenRect| rect.width * rect.height;
            assert!(
                shared >= 0.95 * size(area) && shared >= 0.95 * size(geometry.work_area),
                "both paths see the same screen: {area:?} vs {:?}",
                geometry.work_area
            );
            work_areas.push(geometry.work_area);
            last = Some((fixture, field));
            screen += 1;
        }
        for (index, area) in work_areas.iter().enumerate() {
            assert!(
                !work_areas[..index].contains(area),
                "screens share a work area: {work_areas:?}"
            );
        }

        // Watch: a guarded replace in the focused field is a Text invalidation.
        let (_fixture, field) = last.expect("at least one screen");
        let mut stream = block_on(platform.watch()).expect("watch");
        let (sender, receiver) = mpsc::channel();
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
        drop(_fixture);
        review_geometry(&bin, &platform);
        println!("test appkit_fixture_geometry_and_watch ... ok");
        println!("test result: ok. 1 passed; 0 failed; 0 ignored");
    }
}
