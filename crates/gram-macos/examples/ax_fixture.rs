//! AppKit fixture application for testing macOS Accessibility focus, app identity,
//! text reading, UTF-16 selection ranges, and secure-field blocking.
//!
//! Usage (on macOS):
//!   cargo run -p gram-macos --example ax_fixture -- \
//!     --field plain|secure|textarea|review|readonly \
//!     [--text "initial text"] \
//!     [--select <utf16_start>:<utf16_len>] \
//!     [--screen <index into NSScreen.screens>]
//!
//! Prints `READY pid=<pid> screens=<count>` on stdout once the window is key and the
//! requested control is first responder, then exits cleanly when stdin reaches EOF.
//! `--screen` opens the window near the top left of that screen's work area, so geometry
//! can be checked on every display.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("ax_fixture requires macOS");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        env,
        io::{self, Read, Write},
        process, thread,
    };

    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSScreen,
        NSSecureTextField, NSTextField, NSTextView, NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum FieldKind {
        Plain,
        Secure,
        TextArea,
        Review,
        ReadOnly,
    }

    struct Args {
        field: FieldKind,
        text: String,
        selection: Option<(usize, usize)>,
        screen: Option<usize>,
    }

    fn parse_args() -> Args {
        let mut field = FieldKind::Plain;
        let mut text = String::from("teh quick brown fox");
        let mut selection = None;
        let mut screen = None;
        let mut iter = env::args().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--field" => {
                    let val = iter.next().unwrap_or_else(|| {
                        eprintln!("missing value for --field");
                        process::exit(2);
                    });
                    field = match val.as_str() {
                        "plain" => FieldKind::Plain,
                        "secure" => FieldKind::Secure,
                        "textarea" => FieldKind::TextArea,
                        "review" => FieldKind::Review,
                        "readonly" => FieldKind::ReadOnly,
                        other => {
                            eprintln!("unknown --field: {other}");
                            process::exit(2);
                        }
                    };
                }
                "--text" => {
                    text = iter.next().unwrap_or_else(|| {
                        eprintln!("missing value for --text");
                        process::exit(2);
                    });
                }
                "--select" => {
                    let val = iter.next().unwrap_or_else(|| {
                        eprintln!("missing value for --select");
                        process::exit(2);
                    });
                    let Some((start, len)) = val.split_once(':') else {
                        eprintln!("--select expects <start>:<len>, got {val}");
                        process::exit(2);
                    };
                    let start: usize = start.parse().unwrap_or_else(|_| {
                        eprintln!("invalid --select start: {start}");
                        process::exit(2);
                    });
                    let len: usize = len.parse().unwrap_or_else(|_| {
                        eprintln!("invalid --select len: {len}");
                        process::exit(2);
                    });
                    selection = Some((start, len));
                }
                "--screen" => {
                    let val = iter.next().unwrap_or_else(|| {
                        eprintln!("missing value for --screen");
                        process::exit(2);
                    });
                    screen = Some(val.parse().unwrap_or_else(|_| {
                        eprintln!("invalid --screen: {val}");
                        process::exit(2);
                    }));
                }
                other => {
                    eprintln!("unknown argument: {other}");
                    process::exit(2);
                }
            }
        }
        Args {
            field,
            text,
            selection,
            screen,
        }
    }

    pub fn run() {
        let args = parse_args();
        let mtm = MainThreadMarker::new().expect("ax_fixture must run on the main thread");

        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();

        let screens = NSScreen::screens(mtm);
        // Match the isolated Review editor in scripts/qa/verify/macos/editor.m.
        let review = args.field == FieldKind::Review;
        let window_size = if review {
            NSSize::new(680.0, 320.0)
        } else {
            NSSize::new(420.0, 260.0)
        };
        // AppKit coordinates grow up from the primary screen's bottom left.
        let origin = match args.screen.filter(|index| *index < screens.len()) {
            Some(index) => {
                let area = screens.objectAtIndex(index).visibleFrame();
                NSPoint::new(
                    area.origin.x + 120.0,
                    area.origin.y + area.size.height - window_size.height - 120.0,
                )
            }
            None => NSPoint::new(120.0, 120.0),
        };
        let window_rect = NSRect::new(origin, window_size);
        let style = if review {
            NSWindowStyleMask::Titled
        } else {
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable
        };
        // SAFETY: Called on the main thread (`mtm`) with valid frame, style mask, and
        // `NSBackingStoreType::Buffered` on a freshly allocated `NSWindow`.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                window_rect,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: Prevents AppKit from double-releasing the window owned by `Retained<NSWindow>`.
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        window.setTitle(&NSString::from_str("gram macOS AX Fixture"));

        let content = window.contentView().expect("NSWindow has a content view");

        let plain = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(20.0, 200.0), NSSize::new(380.0, 28.0)),
        );
        plain.setEditable(true);
        plain.setSelectable(true);

        let secure = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(20.0, 160.0), NSSize::new(380.0, 28.0)),
        );
        secure.setEditable(true);
        secure.setSelectable(true);

        let readonly = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(20.0, 120.0), NSSize::new(380.0, 28.0)),
        );
        readonly.setEditable(false);
        readonly.setSelectable(true);

        let textarea = NSTextView::initWithFrame(
            mtm.alloc(),
            if review {
                content.bounds()
            } else {
                NSRect::new(NSPoint::new(20.0, 20.0), NSSize::new(380.0, 88.0))
            },
        );
        if review {
            textarea.setRichText(false);
            textarea.setAllowsUndo(false);
            textarea.setAutomaticSpellingCorrectionEnabled(false);
            textarea.setAutomaticQuoteSubstitutionEnabled(false);
        }
        textarea.setEditable(true);
        textarea.setSelectable(true);

        let initial = NSString::from_str(&args.text);
        match args.field {
            FieldKind::Plain => plain.setStringValue(&initial),
            FieldKind::Secure => secure.setStringValue(&initial),
            FieldKind::ReadOnly => readonly.setStringValue(&initial),
            FieldKind::TextArea | FieldKind::Review => textarea.setString(&initial),
        }

        let plain_view: &NSView = &plain;
        let secure_view: &NSView = &secure;
        let readonly_view: &NSView = &readonly;
        let textarea_view: &NSView = &textarea;
        if !review {
            content.addSubview(plain_view);
            content.addSubview(secure_view);
            content.addSubview(readonly_view);
        }
        content.addSubview(textarea_view);

        window.makeKeyAndOrderFront(None);
        window.orderFrontRegardless();
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        app.activate();

        match args.field {
            FieldKind::Plain => {
                let _ = window.makeFirstResponder(Some(&plain));
                if let Some((start, len)) = args.selection
                    && let Some(editor) = plain.currentEditor()
                {
                    editor.setSelectedRange(NSRange::new(start, len));
                }
            }
            FieldKind::Secure => {
                let _ = window.makeFirstResponder(Some(&secure));
            }
            FieldKind::ReadOnly => {
                let _ = window.makeFirstResponder(Some(&readonly));
            }
            FieldKind::TextArea | FieldKind::Review => {
                let _ = window.makeFirstResponder(Some(&textarea));
                if let Some((start, len)) = args.selection {
                    textarea.setSelectedRange(NSRange::new(start, len));
                }
            }
        }

        // Exit cleanly when the test harness closes stdin.
        thread::spawn(|| {
            let mut buf = [0u8; 16];
            let mut stdin = io::stdin();
            while let Ok(n) = stdin.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
            process::exit(0);
        });

        println!("READY pid={} screens={}", process::id(), screens.len());
        let _ = io::stdout().flush();

        app.run();
    }
}
