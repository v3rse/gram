//! Manual demo: show the orb for 2 s, the capsule for 4.5 s, the error capsule for 6 s,
//! then the Always-on hint capsule for 3 s, then Review's three steps for 2 s each, then idle.
//! Args: area x y w h, orb x y w h, capsule x y w h, card x y w h (screen coordinates).
//!
//! `fixtures [x y w h]` instead shows the status states for the live visual check on a
//! pure white, then a pure black backdrop: idle, busy, streaming (the Rewrite card with its
//! tones), ready, error, applied (the capsule with its change list) and review. The
//! numbers are the display's work area; the default suits any display of 900x600 or more.
//! Set `GRAM_REDUCED_MOTION=1` to check the still version.
//! Set `GRAM_FIXTURE_THEME=graphite` or `ember` to capture a non-default finish.
//! `fixtures-step` waits for a line on stdin before moving to the next screenshot state.
use std::{
    io::{self, Write},
    thread,
    time::{Duration, Instant},
};

use gram_core::{
    AppliedCorrection, CardKind, CardSlot, ChangeCard, CorrectionError, ReviewCard, ReviewContext,
    ReviewKeys, ReviewMark, RewriteCard, SurfaceError, SurfaceFrame, SurfacePlacement,
    SurfaceState, Tone,
    platform::{FieldGeometry, ScreenRect},
};
use gram_shell::Backdrop;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let stepped = args.first().is_some_and(|arg| arg == "fixtures-step");
    let fixed = args.first().is_some_and(|arg| arg == "fixtures") || stepped;
    if fixed {
        args.remove(0);
    }
    let v: Vec<f64> = args.iter().map(|a| a.parse().unwrap()).collect();
    if fixed {
        let area = match v[..] {
            [x, y, width, height] => ScreenRect {
                x,
                y,
                width,
                height,
            },
            [] => ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 900.0,
                height: 600.0,
            },
            _ => panic!("fixtures takes no numbers, or the work area: x y w h"),
        };
        return fixtures(area, stepped);
    }
    let rect = |i: usize| ScreenRect {
        x: v[i],
        y: v[i + 1],
        width: v[i + 2],
        height: v[i + 3],
    };
    let placement = SurfacePlacement {
        work_area: rect(0),
        inline_applied: false,
        orb: Some(rect(4)),
        capsule: rect(8),
        card_slot: CardSlot {
            right: rect(8).right() + 12.0,
            left: rect(0).x,
            above: rect(12).y < rect(8).y,
            from_y: rect(8).y,
            limit_y: rect(0).y,
        },
    };
    let card = ChangeCard {
        revert: None,
        rect: rect(12),
        rows: 2,
        more: 0,
    };
    let review_rect = rect(12);
    gram_shell::run(move |shell| {
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            shell.present(&SurfaceState::Busy {
                placement: Some(placement),
            });
            thread::sleep(Duration::from_secs(2));
            shell.present(&SurfaceState::Applied {
                changes: vec![
                    AppliedCorrection {
                        before: "teh".into(),
                        after: "the".into(),
                    },
                    AppliedCorrection {
                        before: "recieve".into(),
                        after: "receive".into(),
                    },
                ],
                skipped: 0,
                shown_at: Instant::now(),
                placement: Some(placement),
                card: Some(card),
                partial: false,
                interrupted: false,
                undo_key: Some("Ctrl+Z".into()),
            });
            thread::sleep(Duration::from_millis(4500));
            shell.present(&SurfaceState::Error {
                error: SurfaceError::Correction(CorrectionError::Unavailable),
                hotkey: Some("Super+.".into()),
                placement: Some(placement),
            });
            thread::sleep(Duration::from_secs(6));
            shell.present(&SurfaceState::ToFix {
                count: 2,
                hotkey: "Super+.".into(),
                shown_at: Instant::now(),
                placement: Some(placement),
            });
            thread::sleep(Duration::from_secs(3));
            let steps = [
                ("teh", "the", "I saw ", " dog run in the park"),
                ("runing", "running", "teh dog is ", " in the park"),
                ("", "the ", "I went to ", "store"),
            ];
            for (index, (from, to, before, after)) in steps.into_iter().enumerate() {
                let marks = (0..steps.len())
                    .map(|i| match i.cmp(&index) {
                        std::cmp::Ordering::Less if i == 1 => ReviewMark::Skipped,
                        std::cmp::Ordering::Less => ReviewMark::Accepted,
                        _ => ReviewMark::Pending,
                    })
                    .collect();
                shell.present(&SurfaceState::Review {
                    placement,
                    card: ReviewCard {
                        frame: gram_core::SurfaceFrame::new(),
                        rect: review_rect,
                        index,
                        total: steps.len(),
                        from: from.into(),
                        to: to.into(),
                        context: ReviewContext {
                            before: before.into(),
                            after: after.into(),
                        },
                        marks,
                        keys: ReviewKeys::captured(),
                    },
                });
                thread::sleep(Duration::from_secs(2));
            }
            shell.present(&SurfaceState::Idle);
            thread::sleep(Duration::from_secs(1));
            shell.quit();
        });
    });
}

/// Idle, busy, streaming, ready, error, applied and review on white, black, and busy backdrops.
fn fixtures(area: ScreenRect, stepped: bool) {
    let backdrop = ScreenRect {
        x: area.x + 40.0,
        y: area.y + 40.0,
        width: 520.0,
        height: 320.0,
    };
    // An imagined one-line field near the top of the backdrop.
    let field = ScreenRect {
        x: backdrop.x + 60.0,
        y: backdrop.y + 60.0,
        width: 400.0,
        height: 32.0,
    };
    let placement = SurfacePlacement::for_field(FieldGeometry {
        bounds: Some(field),
        visible_bounds: Some(field),
        caret: None,
        window: backdrop,
        work_area: area,
    })
    .expect("the work area must hold the 520x320 backdrop at 40,40");
    let rw_rect = placement.rewrite_rect().expect("fixture holds Rewrite");
    let streaming = SurfaceState::Rewrite {
        placement,
        card: RewriteCard {
            frame: SurfaceFrame::new(),
            kind: CardKind::Preview,
            rect: ScreenRect {
                height: 140.0,
                ..rw_rect
            },
            text: "A shorter sentence is".into(),
            page: 1,
            pages: 1,
            tone: Tone::Concise,
            capped: false,
            catches_keys: true,
        },
        streaming: true,
    };
    let changes = vec![
        AppliedCorrection {
            before: "teh".into(),
            after: "The".into(),
        },
        AppliedCorrection {
            before: "recieve".into(),
            after: "receive".into(),
        },
    ];
    let card = placement.applied_card(changes.len());
    let many_changes = vec![
        AppliedCorrection {
            before: "teh".into(),
            after: "The".into(),
        },
        AppliedCorrection {
            before: "recieve".into(),
            after: "receive".into(),
        },
        AppliedCorrection {
            before: "seperate".into(),
            after: "separate".into(),
        },
        AppliedCorrection {
            before: "occured".into(),
            after: "occurred".into(),
        },
        AppliedCorrection {
            before: "untill".into(),
            after: "until".into(),
        },
        AppliedCorrection {
            before: "definately".into(),
            after: "definitely".into(),
        },
        AppliedCorrection {
            before: "wich".into(),
            after: "which".into(),
        },
        AppliedCorrection {
            before: "becuase".into(),
            after: "because".into(),
        },
    ];
    let many_card = card.map(|base| ChangeCard {
        revert: None,
        rect: ScreenRect {
            height: 160.0,
            ..base.rect
        },
        rows: 5,
        more: 3,
    });
    let review = ReviewCard {
        frame: SurfaceFrame::new(),
        rect: placement.review_rect().expect("fixture holds Review"),
        index: 0,
        total: 2,
        from: "teh".into(),
        to: "The".into(),
        context: ReviewContext {
            before: "".into(),
            after: " dog and recieve it".into(),
        },
        marks: vec![ReviewMark::Pending, ReviewMark::Pending],
        keys: ReviewKeys::captured(),
    };
    gram_shell::run(move |shell| {
        if let Ok(name) = std::env::var("GRAM_FIXTURE_THEME") {
            let mut info = gram_shell::SettingsInfo::default();
            info.config.theme =
                gram_core::SurfaceTheme::parse(&name).expect("unknown fixture theme");
            shell.set_settings_info(info);
        }
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(1));
            for (name, kind) in [
                ("white", Backdrop::White),
                ("black", Backdrop::Black),
                ("busy", Backdrop::Busy),
            ] {
                let show = |state: &str, surface: Option<&SurfaceState>, seconds| {
                    if let Some(surface) = surface {
                        shell.present(surface);
                    }
                    println!("{name}: {state}");
                    if stepped {
                        io::stdout().flush().expect("fixture state output");
                        let _ = io::stdin().read_line(&mut String::new());
                    } else {
                        thread::sleep(Duration::from_secs(seconds));
                    }
                };
                shell.show_backdrop(area, backdrop, kind);
                show("idle", None, 3);
                let busy = SurfaceState::Busy {
                    placement: Some(placement),
                };
                show("busy", Some(&busy), 5);
                show("streaming", Some(&streaming), 5);
                show("idle", Some(&SurfaceState::Idle), 2);
                let ready = SurfaceState::ToFix {
                    count: 2,
                    hotkey: "Super+.".into(),
                    shown_at: Instant::now(),
                    placement: Some(placement),
                };
                show("ready", Some(&ready), 4);
                if stepped {
                    show("idle", Some(&SurfaceState::Idle), 0);
                }
                let error = SurfaceState::Error {
                    error: SurfaceError::Correction(CorrectionError::Unavailable),
                    hotkey: Some("Super+.".into()),
                    placement: Some(placement),
                };
                show("error", Some(&error), 5);
                show("idle", Some(&SurfaceState::Idle), 2);
                let applied = SurfaceState::Applied {
                    changes: changes.clone(),
                    skipped: 0,
                    shown_at: Instant::now(),
                    placement: Some(placement),
                    card,
                    partial: false,
                    interrupted: false,
                    undo_key: Some("Ctrl+Z".into()),
                };
                show("applied", Some(&applied), 4);
                show("idle", Some(&SurfaceState::Idle), 2);
                let many = SurfaceState::Applied {
                    changes: many_changes.clone(),
                    skipped: 0,
                    shown_at: Instant::now(),
                    placement: Some(placement),
                    card: many_card,
                    partial: false,
                    interrupted: false,
                    undo_key: Some("Ctrl+Z".into()),
                };
                show("many", Some(&many), 4);
                show("idle", Some(&SurfaceState::Idle), 2);
                let review = SurfaceState::Review {
                    placement,
                    card: review.clone(),
                };
                show("review", Some(&review), 4);
                show("idle", Some(&SurfaceState::Idle), 2);
            }
            shell.quit();
        });
    });
}
