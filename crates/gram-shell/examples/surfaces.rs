//! Manual demo: show the orb for 2 s, the capsule for 4.5 s, the error capsule for 6 s,
//! then the Always-on orb and capsule for 3 s, then Review's three steps for 2 s each, then idle.
//! Args: area x y w h, orb x y w h, capsule x y w h, card x y w h (screen coordinates).
use std::{
    thread,
    time::{Duration, Instant},
};

use gram_core::{
    AppliedCorrection, CardSlot, ChangeCard, CorrectionError, ReviewCard, ReviewContext,
    ReviewKeys, ReviewMark, SurfaceError, SurfacePlacement, SurfaceState, platform::ScreenRect,
};

fn main() {
    let v: Vec<f64> = std::env::args()
        .skip(1)
        .map(|a| a.parse().unwrap())
        .collect();
    let rect = |i: usize| ScreenRect {
        x: v[i],
        y: v[i + 1],
        width: v[i + 2],
        height: v[i + 3],
    };
    let placement = SurfacePlacement {
        work_area: rect(0),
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
                undo_key: "Ctrl+Z".into(),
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
                        keys: ReviewKeys {
                            accept: "Enter".into(),
                            skip: "Shift+Enter".into(),
                            stop: Some("Esc".into()),
                        },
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
