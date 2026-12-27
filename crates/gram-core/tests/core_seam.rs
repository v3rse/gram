use std::{pin::pin, time::Duration};

use futures::{FutureExt, channel::mpsc, executor::block_on};
use gram_core::Clock as _;
use gram_core::testing::{
    FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedCorrection,
};
use gram_core::{CaughtKey, Command, Core, Correction, SurfaceState, Trigger};

#[test]
fn fix_applies_two_corrections_in_one_undo_step() {
    let mut field = wide_field(100.0, "Keep teh dog runing today.");
    field.selection = Some(5..19);
    let adapter = FakePlatformAdapter::new(field);
    let corrector = FakeCorrector::new([
        Correction::new(0..3, "the"),
        Correction::new(8..14, "running"),
    ]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let mut surfaces = Vec::new();

    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Applied { .. })
    ));
    assert_eq!(
        surfaces.last().unwrap().capsule_label().as_deref(),
        Some("2 fixed · Ctrl+Z undo")
    );
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("Keep the dog running today.")
    );

    adapter.undo_last_replace();
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("Keep teh dog runing today.")
    );
}

#[test]
fn the_undo_cue_uses_the_platform_undo_label_and_keeps_label_plain() {
    let mut field = wide_field(100.0, "Keep teh dog runing today.");
    field.selection = Some(5..19);
    let adapter = FakePlatformAdapter::new(field);
    adapter.set_undo_label("Cmd+Z");
    let corrector = FakeCorrector::new([
        Correction::new(0..3, "the"),
        Correction::new(8..14, "running"),
    ]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let mut surfaces = Vec::new();

    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }

    // `label()` stays cue-free (the CLI reply and log line); only the capsule adds it.
    assert_eq!(surfaces.last().unwrap().label().as_deref(), Some("2 fixed"));
    assert_eq!(
        surfaces.last().unwrap().capsule_label().as_deref(),
        Some("2 fixed · Cmd+Z undo")
    );
}

#[test]
fn an_interrupted_fix_reports_and_undoes_only_the_applied_corrections() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "Keep teh dog runing today."));
    let corrector = FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let mut surfaces = Vec::new();
    let (commands, inbox) = mpsc::unbounded();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        adapter.limit_next_replace(1);
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("Keep the dog runing today.")
        );

        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("Keep teh dog runing today.")
        );
    }

    let surfaces = settled(surfaces);
    assert_eq!(
        surfaces[1].capsule_label().as_deref(),
        Some("1 fixed · Stopped early · Ctrl+Z undo")
    );
    assert_eq!(adapter.replace_count(), 2);
}

#[test]
fn a_post_commit_failure_on_a_single_edit_is_never_treated_as_a_clean_success() {
    use std::sync::Mutex;

    use gram_core::Notice;
    use gram_core::platform::PlatformError;

    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let surfaces = Mutex::new(Vec::new());
    let (commands, inbox) = mpsc::unbounded();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.lock().unwrap().push(surface)));
        // Post-commit failure on a single-edit Fix marks it interrupted, never a clean "1 fixed".
        adapter.fail_next_replace_after(1, PlatformError::Changed);
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(
            surfaces
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .capsule_label()
                .as_deref(),
            Some("1 fixed · Stopped early · Ctrl+Z undo")
        );

        // Post-commit failure on a 1-edit Undo reports UndoUnverified, never Idle.
        adapter.fail_next_replace_after(1, PlatformError::Changed);
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Notice {
                notice: Notice::UndoUnverified,
                ..
            })
        ));
    }
}

#[test]
fn the_undo_notice_says_no_more_than_gram_saw() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use gram_core::{
        logline::{DiagnosticLog, EventCode, Level},
        platform::PlatformError,
    };

    type Stop = fn(&FakePlatformAdapter);
    let cases: [(Stop, &str); 4] = [
        // The second edit was never sent.
        (
            |adapter| adapter.limit_next_replace(1),
            "Undo partly applied.",
        ),
        // The first or the last edit was sent, so the undo may even be complete.
        (
            |adapter| adapter.fail_next_replace_after(0, PlatformError::Changed),
            "Undo could not be verified.",
        ),
        (
            |adapter| adapter.fail_next_replace_after(1, PlatformError::Unavailable),
            "Undo could not be verified.",
        ),
        (
            |adapter| adapter.set_field_text("something else"),
            "Undo skipped. Text changed.",
        ),
    ];
    for (stop, label) in cases {
        let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog runing"));
        let corrector = FakeCorrector::new([
            Correction::new(0..3, "the"),
            Correction::new(8..14, "running"),
        ]);
        let written = Arc::new(AtomicUsize::new(0));
        let count = written.clone();
        let log = DiagnosticLog::filtered(Level::Info, move |_, code, _| {
            if code == EventCode::Replace {
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        let mut core = Core::new(adapter.clone(), corrector, FakeClock::default()).with_log(log);
        let surfaces = Mutex::new(Vec::new());
        let (commands, inbox) = mpsc::unbounded();
        let mut run = pin!(core.run(inbox, |surface| surfaces.lock().unwrap().push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        stop(&adapter);
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(
            surfaces
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .capsule_label()
                .as_deref(),
            Some(label)
        );
        // The log tells an undo that may have written from one that did not.
        let undo_wrote = !label.starts_with("Undo skipped");
        assert_eq!(written.load(Ordering::SeqCst), 1 + usize::from(undo_wrote));
    }
}

#[test]
fn fix_refuses_to_replace_after_the_field_changes() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let clock = FakeClock::default();
    let delay = Duration::from_secs(1);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: delay,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let mut surfaces = Vec::new();

    {
        let (commands, inbox) = mpsc::unbounded();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());

        // The covered span still matches. A change elsewhere must still stop the write.
        adapter.set_field_text("teh dog barked");
        clock.advance(delay);
        assert!(run.as_mut().now_or_never().is_none());
        drop(commands);
        block_on(run);
    }

    assert_eq!(
        surfaces.last().unwrap().label().as_deref(),
        Some("Text changed. Press again.")
    );
    assert_eq!(adapter.field_text().as_deref(), Some("teh dog barked"));
}

#[test]
fn dropping_a_pending_fix_keeps_the_original_field_text() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog is runing"));
    let clock = FakeClock::default();
    let delay = Duration::from_secs(1);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [
            TimedCorrection {
                after: Duration::ZERO,
                result: Ok(Correction::new(0..3, "the")),
            },
            TimedCorrection {
                after: delay,
                result: Ok(Correction::new(11..17, "running")),
            },
        ],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let mut surfaces = Vec::new();

    {
        let (commands, inbox) = mpsc::unbounded();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }
    clock.advance(delay);

    assert_eq!(surfaces, [SurfaceState::Busy { placement: None }]);
    assert_eq!(adapter.field_text().as_deref(), Some("teh dog is runing"));
}

#[test]
fn repeating_fix_during_a_delayed_check_keeps_the_original_deadline() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let clock = FakeClock::default();
    let half_delay = Duration::from_millis(500);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: half_delay * 2,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        clock.advance(half_delay);
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        clock.advance(half_delay);
        assert!(run.as_mut().now_or_never().is_none());
        // A field without geometry still has a result, but never takes Undo.
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert!(!adapter.press_key(CaughtKey::Undo));
    }

    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    assert_eq!(adapter.replace_count(), 1);
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: None },
            SurfaceState::Applied { .. }
        ]
    ));
}

#[test]
fn a_new_trigger_lets_an_in_flight_replace_finish() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let finish_write = adapter.hold_next_replace();
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));

    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(adapter.field_text().as_deref(), Some("teh dog"));

    commands
        .unbounded_send(Command::Trigger(Trigger::Review))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let _ = finish_write.send(());
    assert!(run.as_mut().now_or_never().is_none());

    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
}

#[test]
fn escape_caught_by_the_adapter_stops_a_pending_fix() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let clock = FakeClock::default();
    let delay = Duration::from_secs(1);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: delay,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        assert!(adapter.press_key(CaughtKey::Escape));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(!adapter.press_key(CaughtKey::Escape));
        clock.advance(delay);
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("teh dog"));
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Idle
        ]
    ));
}

#[test]
fn apply_catches_undo_before_four_seconds_and_releases_it_at_the_deadline() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "runing dog"));
    let clock = FakeClock::default();
    let corrector = FakeCorrector::new([Correction::new(0..6, "running")]);
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        clock.advance(Duration::from_millis(3999));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("runing dog"));
        assert!(!adapter.press_key(CaughtKey::Undo));

        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_secs(4));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(!adapter.press_key(CaughtKey::Undo));

        commands
            .unbounded_send(Command::CaughtKey(CaughtKey::Undo))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("running dog"));
        assert!(!adapter.press_key(CaughtKey::Undo));
    }

    let surfaces = settled(surfaces);
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Applied { .. },
            SurfaceState::Idle,
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Applied { .. },
            SurfaceState::Idle
        ]
    ));
}

#[test]
fn applied_capsule_is_gone_by_its_deadline_during_a_new_field_lookup() {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(140.0, 100.0, 220.0, 20.0);
    let window = rect(0.0, 0.0, 600.0, 400.0);
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window,
        work_area: window,
    });
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        clock.advance(Duration::from_millis(3999));
        adapter.set_focused_field(Some(wide_field(100.0, "the dog")));
        let _resume = adapter.pause_next_locate();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        clock.advance(Duration::from_millis(1));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.read_count(), 1);
    }

    let surfaces = settled(surfaces);
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Applied {
                placement: Some(_),
                ..
            },
            SurfaceState::Idle | SurfaceState::Busy { placement: None },
        ]
    ));
}

#[test]
fn undo_refuses_to_replace_after_the_field_changes() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let clock = FakeClock::default();
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        // The corrected span still matches. Undo must check the rest of the snapshot.
        adapter.set_field_text("the dog barked");
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(!adapter.press_key(CaughtKey::Undo));

        clock.advance(Duration::from_secs(2));
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("the dog barked"));
    assert_eq!(
        surfaces[surfaces.len() - 2].label().as_deref(),
        Some("Undo skipped. Text changed.")
    );
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn changing_focus_dismisses_the_apply_flash() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        adapter.set_focused_field(Some(FakeField::new("the dog")));
        assert!(run.as_mut().now_or_never().is_none());
        commands
            .unbounded_send(Command::CaughtKey(CaughtKey::Undo))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn fix_places_both_surfaces_on_the_roomier_side_inside_the_work_area() {
    use gram_core::platform::{FieldGeometry, ScreenRect};

    let rect = |x, y, width, height| ScreenRect {
        x,
        y,
        width,
        height,
    };
    for (field_y, orb_y, capsule_y) in [(65.0, 88.0, 87.0), (89.0, 66.0, 65.0)] {
        let bounds = rect(140.0, field_y, 220.0, 20.0);
        let mut field = FakeField::new("teh dog");
        field.geometry = Some(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: rect(100.0, 0.0, 300.0, 140.0),
            work_area: rect(0.0, 45.0, 600.0, 300.0),
        });
        let clock = FakeClock::default();
        let corrector = FakeCorrector::scripted(
            clock.clone(),
            [TimedCorrection {
                after: Duration::from_secs(1),
                result: Ok(Correction::new(0..3, "the")),
            }],
        );
        let mut core = Core::new(FakePlatformAdapter::new(field), corrector, clock.clone());
        let (commands, inbox) = mpsc::unbounded();
        let mut surfaces = Vec::new();
        {
            let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
            commands
                .unbounded_send(Command::Trigger(Trigger::Fix))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
            clock.advance(Duration::from_secs(1));
            assert!(run.as_mut().now_or_never().is_none());
            clock.advance(Duration::from_secs(4));
            assert!(run.as_mut().now_or_never().is_none());
        }

        let surfaces = settled(surfaces);
        let [
            SurfaceState::Busy {
                placement: Some(busy),
            },
            SurfaceState::Applied {
                placement: Some(applied),
                ..
            },
            SurfaceState::Idle,
        ] = surfaces.as_slice()
        else {
            panic!("expected orb, capsule, then idle: {surfaces:?}");
        };
        assert_eq!(busy.orb, Some(rect(328.0, orb_y, 20.0, 20.0)));
        assert_eq!(applied.capsule, rect(252.0, capsule_y, 96.0, 22.0));
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> gram_core::platform::ScreenRect {
    gram_core::platform::ScreenRect {
        x,
        y,
        width,
        height,
    }
}

/// What was shown once the keys answered: a capsule without its undo cue that the same
/// capsule with it replaces counts once.
fn settled(surfaces: Vec<SurfaceState>) -> Vec<SurfaceState> {
    let mut settled: Vec<SurfaceState> = Vec::new();
    for surface in surfaces {
        if let (
            Some(SurfaceState::Applied {
                undo_key: None,
                shown_at: before,
                placement: was,
                ..
            }),
            SurfaceState::Applied {
                undo_key: Some(_),
                shown_at,
                placement,
                ..
            },
        ) = (settled.last(), &surface)
            && before == shown_at
            && was == placement
        {
            settled.pop();
        }
        settled.push(surface);
    }
    settled
}

/// Run one Fix on a field with the given geometry and return what surfaces showed.
fn surfaces_for_fix_at(geometry: gram_core::platform::FieldGeometry) -> Vec<SurfaceState> {
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(geometry);
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(FakePlatformAdapter::new(field), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_secs(1));
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_secs(4));
        assert!(run.as_mut().now_or_never().is_none());
    }
    settled(surfaces)
}

#[test]
fn surfaces_follow_only_the_visible_part_of_a_clipped_field() {
    use gram_core::platform::FieldGeometry;

    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(rect(140.0, 30.0, 220.0, 100.0)),
        visible_bounds: Some(rect(140.0, 90.0, 220.0, 40.0)),
        caret: None,
        window: rect(100.0, 0.0, 300.0, 400.0),
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });

    let [
        SurfaceState::Busy {
            placement: Some(busy),
        },
        SurfaceState::Applied {
            placement: Some(applied),
            ..
        },
        SurfaceState::Idle,
    ] = surfaces.as_slice()
    else {
        panic!("expected orb, capsule, then idle: {surfaces:?}");
    };
    // 90 px above the visible part, 270 px below: both go below its lower edge.
    assert_eq!(busy.orb, Some(rect(328.0, 133.0, 20.0, 20.0)));
    assert_eq!(applied.capsule, rect(252.0, 132.0, 96.0, 22.0));
}

#[test]
fn a_fully_clipped_field_shows_no_surfaces_but_still_gets_fixed() {
    use gram_core::platform::FieldGeometry;

    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(rect(140.0, 500.0, 220.0, 20.0)),
        visible_bounds: None,
        caret: None,
        window: rect(100.0, 0.0, 300.0, 400.0),
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });

    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: None },
            SurfaceState::Applied {
                placement: None,
                ..
            },
            SurfaceState::Idle
        ]
    ));
}

#[test]
fn a_field_filling_its_window_falls_back_to_the_window_bottom() {
    use gram_core::platform::FieldGeometry;

    // The field fills its window: no room above or below inside it, so the
    // surfaces land at the window's bottom centre instead of nothing at all.
    let bounds = rect(100.0, 0.0, 300.0, 400.0);
    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: bounds,
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });

    let [
        SurfaceState::Busy {
            placement: Some(busy),
        },
        SurfaceState::Applied {
            placement: Some(_), ..
        },
        SurfaceState::Idle,
    ] = surfaces.as_slice()
    else {
        panic!("expected a window-bottom fallback: {surfaces:?}");
    };
    assert_eq!(busy.capsule, rect(202.0, 376.0, 96.0, 22.0));
}

/// gram keeps an undo only for a Fix it can show. When such a field had no placement, Ctrl+Z
/// went to the app, and Chromium's own undo took back only the last Correction (#68).
#[test]
fn a_field_filling_its_window_gets_its_undo() {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(100.0, 0.0, 300.0, 400.0);
    let mut field = FakeField::new("teh dog and recieve it");
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: bounds,
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });
    let adapter = FakePlatformAdapter::new(field);
    let corrector = FakeCorrector::new([
        Correction::new(0..3, "the"),
        Correction::new(12..19, "receive"),
    ]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("the dog and receive it")
    );

    assert!(adapter.press_key(CaughtKey::Undo), "gram holds Ctrl+Z");
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("teh dog and recieve it")
    );
}

#[test]
fn a_tall_field_with_a_known_caret_anchors_to_the_caret() {
    use gram_core::platform::FieldGeometry;

    // A tall editor fills its window, but the adapter also reports the caret at
    // the bottom, so the surfaces anchor to it (room above) instead of nowhere.
    let bounds = rect(100.0, 0.0, 300.0, 400.0);
    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: Some(rect(200.0, 370.0, 2.0, 18.0)),
        window: bounds,
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });

    let Some(SurfaceState::Busy {
        placement: Some(busy),
    }) = surfaces.first()
    else {
        panic!("expected a caret anchor: {surfaces:?}");
    };
    assert_eq!(busy.capsule, rect(153.0, 346.0, 96.0, 22.0));
}

#[test]
fn a_tall_field_with_slightly_more_room_above_still_anchors_to_a_bottom_caret() {
    use gram_core::platform::FieldGeometry;

    // 30 px above the editor and 10 px below: placing beside the field would put
    // the capsule at the top, far from the text being typed at the bottom.
    let bounds = rect(100.0, 30.0, 500.0, 760.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: Some(rect(100.0, 760.0, 2.0, 18.0)),
        window: rect(100.0, 0.0, 500.0, 800.0),
        work_area: rect(0.0, 0.0, 800.0, 800.0),
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(100.0, 736.0, 96.0, 22.0));
    // A caret at the start of a line does not squeeze the card to the capsule.
    assert!(placement.card_slot.above);
    assert_eq!(placement.card_slot.right, 480.0);
}

#[test]
fn a_short_field_with_a_known_caret_stays_anchored_to_the_field() {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(140.0, 100.0, 220.0, 40.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: Some(rect(150.0, 110.0, 2.0, 18.0)),
        window: rect(100.0, 0.0, 300.0, 400.0),
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(252.0, 142.0, 96.0, 22.0));
}

#[test]
fn a_tall_field_with_its_caret_scrolled_away_falls_back_to_the_window_bottom() {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(100.0, 0.0, 300.0, 400.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: Some(rect(200.0, 500.0, 2.0, 18.0)),
        window: bounds,
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(202.0, 376.0, 96.0, 22.0));
}

#[test]
fn the_window_bottom_fallback_keeps_the_fields_room_for_cards() {
    use gram_core::platform::FieldGeometry;

    // A 260 px editor filling its window: a card as narrow as the centred capsule's
    // right edge (178 px) would be below the 188 px a Review or Rewrite card needs.
    let bounds = rect(0.0, 0.0, 260.0, 400.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: bounds,
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    })
    .unwrap();

    assert_eq!(placement.card_slot.left, 0.0);
    assert_eq!(placement.card_slot.right, 260.0);
}

#[test]
fn a_window_sliver_narrower_than_the_orb_gets_no_orb() {
    use gram_core::platform::FieldGeometry;

    for (width, has_orb) in [(19.0, false), (20.0, true)] {
        let bounds = rect(0.0, 0.0, width, 400.0);
        let placement = busy_placement(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: bounds,
            work_area: rect(0.0, 0.0, 600.0, 400.0),
        })
        .unwrap();
        assert_eq!(placement.orb.is_some(), has_orb, "{width} px window");
    }
}

#[test]
fn the_reserved_top_bar_decides_which_side_has_more_room() {
    use gram_core::platform::FieldGeometry;

    // The window runs under a 26 px bar. The field has 40 px above it inside
    // the window but only 14 px inside the work area; 30 px below.
    let bounds = rect(140.0, 40.0, 220.0, 40.0);
    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(100.0, 0.0, 300.0, 110.0),
        work_area: rect(0.0, 26.0, 600.0, 374.0),
    });

    let Some(SurfaceState::Busy {
        placement: Some(placement),
    }) = surfaces.first()
    else {
        panic!("expected an orb: {surfaces:?}");
    };
    assert_eq!(placement.orb, Some(rect(328.0, 83.0, 20.0, 20.0)));
}

#[test]
fn a_narrow_field_gets_a_capsule_but_no_orb() {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(140.0, 100.0, 20.0, 20.0);
    let surfaces = surfaces_for_fix_at(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(100.0, 0.0, 300.0, 400.0),
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    });

    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy {
                placement: Some(orb_less)
            },
            SurfaceState::Applied {
                placement: Some(_),
                ..
            },
            SurfaceState::Idle
        ] if orb_less.orb.is_none()
    ));
}

#[test]
fn a_field_needs_32_px_for_the_orb() {
    use gram_core::platform::FieldGeometry;

    // 31 px is too narrow to fit the orb beside the field; 32 px is just enough.
    for (width, has_orb) in [(31.0, false), (32.0, true)] {
        let bounds = rect(140.0, 100.0, width, 20.0);
        let surfaces = surfaces_for_fix_at(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: rect(100.0, 0.0, 300.0, 400.0),
            work_area: rect(0.0, 0.0, 600.0, 400.0),
        });
        let Some(SurfaceState::Busy {
            placement: Some(placement),
        }) = surfaces.first()
        else {
            panic!("expected a busy surface for a {width} px field: {surfaces:?}");
        };
        assert_eq!(placement.orb.is_some(), has_orb, "{width} px field");
    }
}

/// The placement a Fix on this geometry shows while busy (`None`: no surfaces).
fn busy_placement(
    geometry: gram_core::platform::FieldGeometry,
) -> Option<gram_core::SurfacePlacement> {
    match surfaces_for_fix_at(geometry).first() {
        Some(SurfaceState::Busy { placement }) => *placement,
        other => panic!("expected a busy surface first: {other:?}"),
    }
}

/// Geometry for a field with no bounds, like Firefox before it reports any.
fn unbounded(caret: Option<gram_core::platform::ScreenRect>) -> gram_core::platform::FieldGeometry {
    gram_core::platform::FieldGeometry {
        bounds: None,
        // With neither bounds nor caret the adapter reports the window's visible
        // part, so a visible field still has something to anchor to.
        visible_bounds: caret.or(Some(rect(100.0, 0.0, 300.0, 400.0))),
        caret,
        window: rect(100.0, 0.0, 300.0, 400.0),
        work_area: rect(0.0, 0.0, 600.0, 400.0),
    }
}

#[test]
fn a_field_without_bounds_anchors_to_the_caret() {
    let placement = busy_placement(unbounded(Some(rect(200.0, 100.0, 2.0, 18.0)))).unwrap();

    // Roomier below. The capsule and orb are centred on the caret and stay clear of its line.
    assert_eq!(placement.capsule, rect(153.0, 120.0, 96.0, 22.0));
    assert_eq!(placement.orb, Some(rect(191.0, 121.0, 20.0, 20.0)));
}

#[test]
fn a_caret_near_the_bottom_puts_the_surfaces_above_its_line() {
    let placement = busy_placement(unbounded(Some(rect(200.0, 370.0, 2.0, 18.0)))).unwrap();

    assert_eq!(placement.capsule, rect(153.0, 346.0, 96.0, 22.0));
    assert_eq!(placement.orb, Some(rect(191.0, 347.0, 20.0, 20.0)));
}

#[test]
fn a_caret_at_the_window_edge_keeps_the_surfaces_inside_it() {
    let placement = busy_placement(unbounded(Some(rect(395.0, 100.0, 2.0, 18.0)))).unwrap();

    assert_eq!(placement.capsule.right(), 400.0);
    assert_eq!(placement.orb.unwrap().right(), 400.0);
}

#[test]
fn a_caret_outside_the_window_shows_no_surfaces() {
    // The page scrolled the caret out of sight.
    assert_eq!(
        busy_placement(unbounded(Some(rect(200.0, 500.0, 2.0, 18.0)))),
        None
    );
}

#[test]
fn a_caret_the_adapter_clipped_away_shows_no_surfaces() {
    // The caret is inside the window but under a scroll container's edge, so
    // the adapter reports nothing visible. It must not fall back to the bottom centre.
    let geometry = gram_core::platform::FieldGeometry {
        visible_bounds: None,
        ..unbounded(Some(rect(200.0, 100.0, 2.0, 18.0)))
    };
    assert_eq!(busy_placement(geometry), None);
}

#[test]
fn a_hidden_field_with_neither_bounds_nor_caret_shows_no_surfaces() {
    // The adapter knows the field is hidden but has nothing to anchor to. That
    // must stay hidden, not fall back to the bottom centre of the window.
    let hidden = gram_core::platform::FieldGeometry {
        visible_bounds: None,
        ..unbounded(None)
    };
    assert_eq!(busy_placement(hidden), None);
    // The same geometry for a visible field is placed at the bottom centre.
    assert!(busy_placement(unbounded(None)).is_some());
}

#[test]
fn without_bounds_or_caret_the_surfaces_sit_at_the_windows_bottom_centre() {
    let placement = busy_placement(unbounded(None)).unwrap();

    assert_eq!(placement.capsule, rect(202.0, 376.0, 96.0, 22.0));
    assert_eq!(placement.orb, Some(rect(240.0, 377.0, 20.0, 20.0)));
}

#[test]
fn the_bottom_centre_of_a_maximised_window_stays_above_the_screen_edge() {
    let window = rect(0.0, 0.0, 1920.0, 1080.0);
    let placement = busy_placement(gram_core::platform::FieldGeometry {
        window,
        work_area: rect(0.0, 26.0, 1920.0, 1054.0),
        ..unbounded(None)
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(912.0, 1056.0, 96.0, 22.0));
    assert!(placement.capsule.bottom() <= window.bottom());
}

#[test]
fn a_window_taller_than_its_output_keeps_surfaces_on_the_visible_screen() {
    // The window hangs 60 px below the output. Its bottom centre is off-screen.
    let placement = busy_placement(gram_core::platform::FieldGeometry {
        window: rect(0.0, 26.0, 1536.0, 898.0),
        work_area: rect(0.0, 26.0, 1536.0, 838.0),
        ..unbounded(None)
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(720.0, 840.0, 96.0, 22.0));
}

#[test]
fn fractional_scale_keeps_logical_coordinates_exact() {
    use gram_core::platform::FieldGeometry;

    // 1920x1080 at scale 1.25 is 1536x864 logical, with a 26 px bar. A field
    // on a fractional logical position gets surfaces on the same fractions.
    let bounds = rect(1537.5, 120.25, 218.5, 19.75);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(1500.0, 26.0, 1000.0, 838.0),
        work_area: rect(1536.0, 26.0, 1706.5, 934.0),
    })
    .unwrap();

    assert_eq!(placement.capsule, rect(1648.0, 142.0, 96.0, 22.0));
    assert_eq!(placement.orb, Some(rect(1724.0, 143.0, 20.0, 20.0)));
}

#[test]
fn a_field_on_the_second_display_gets_surfaces_on_that_display() {
    use gram_core::platform::FieldGeometry;

    // The window spans both displays; the adapter reports the second one's
    // work area because the field is there. Nothing lands on the first.
    let bounds = rect(1600.0, 200.0, 220.0, 20.0);
    let work_area = rect(1536.0, 26.0, 1706.0, 934.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(1400.0, 100.0, 500.0, 400.0),
        work_area,
    })
    .unwrap();

    assert_eq!(placement.work_area, work_area);
    assert_eq!(placement.capsule, rect(1712.0, 222.0, 96.0, 22.0));
    assert!(placement.capsule.x >= work_area.x);
}

#[test]
fn a_field_cut_off_by_its_display_edge_stays_clear_of_the_other_display() {
    use gram_core::platform::FieldGeometry;

    // The field's left half lies on the first display, which the adapter did
    // not choose. Only the half on the chosen display counts.
    let bounds = rect(1436.0, 200.0, 200.0, 20.0);
    let placement = busy_placement(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(rect(1536.0, 200.0, 100.0, 20.0)),
        caret: None,
        window: rect(1400.0, 100.0, 500.0, 400.0),
        work_area: rect(1536.0, 26.0, 1706.0, 934.0),
    })
    .unwrap();

    assert!(placement.capsule.x >= 1536.0);
    assert!(placement.orb.unwrap().x >= 1536.0);
}

fn field_with(geometry: gram_core::platform::FieldGeometry, text: &str) -> FakeField {
    let mut field = FakeField::new(text);
    field.geometry = Some(geometry);
    field
}

/// Fix a field and return the Applied state the core emitted.
fn applied_for(field: FakeField, corrections: Vec<Correction>) -> SurfaceState {
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter,
        FakeCorrector::new(corrections),
        FakeClock::default(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }
    surfaces
        .into_iter()
        .find(|surface| matches!(surface, SurfaceState::Applied { .. }))
        .expect("an Applied state")
}

fn card_of(state: &SurfaceState) -> Option<gram_core::ChangeCard> {
    match state {
        SurfaceState::Applied { card, .. } => *card,
        other => panic!("expected Applied: {other:?}"),
    }
}

#[test]
fn the_card_opens_from_the_capsule_away_from_the_field_and_is_right_aligned() {
    use gram_core::platform::FieldGeometry;

    // The field is 20 px high, and the Applied capsule has an attached orb (4 px field
    // gap for its halo): below uses capsule 154..176 with card at 180, above uses 224..246
    // with card ending 4 px over it at 220 (top 180). One row is 24 px plus 8 px padding.
    for (field_y, card_y) in [(130.0, 180.0), (250.0, 180.0)] {
        let bounds = rect(140.0, field_y, 220.0, 20.0);
        let field = field_with(
            FieldGeometry {
                bounds: Some(bounds),
                visible_bounds: Some(bounds),
                caret: None,
                window: rect(100.0, 0.0, 300.0, 400.0),
                work_area: rect(0.0, 0.0, 600.0, 400.0),
            },
            "teh dog",
        );
        let applied = applied_for(field, vec![Correction::new(0..3, "the")]);
        let card = card_of(&applied).expect("a card");

        assert_eq!((card.rows, card.more), (1, 0));
        assert_eq!(card.rect.y, card_y);
        assert_eq!(card.rect.height, 40.0);
        assert_eq!(card.rect.right(), bounds.right());
        // The card may reach left past the field, but not out of the window.
        assert_eq!(card.rect.width, 260.0);
    }
}

const MANY_CHANGES: &str = "aaa bbb ccc ddd eee fff ggg hhh";

fn wide_field(y: f64, text: &str) -> FakeField {
    use gram_core::platform::FieldGeometry;

    let bounds = rect(40.0, y, 900.0, 20.0);
    field_with(
        FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: rect(0.0, 0.0, 1000.0, 600.0),
            work_area: rect(0.0, 0.0, 1000.0, 600.0),
        },
        text,
    )
}

fn many(count: usize) -> Vec<Correction> {
    (0..count)
        .map(|index| Correction::new(index * 4..index * 4 + 3, "xyz"))
        .collect()
}

#[test]
fn the_card_is_never_wider_than_380_px() {
    let applied = applied_for(wide_field(100.0, MANY_CHANGES), many(1));
    let card = card_of(&applied).expect("a card");
    assert_eq!(card.rect.width, 380.0);
    assert_eq!(card.rect.right(), 940.0);
}

#[test]
fn the_card_lists_every_change_that_fits() {
    let eight = card_of(&applied_for(wide_field(100.0, MANY_CHANGES), many(8))).unwrap();
    assert_eq!((eight.rows, eight.more), (8, 0));
    assert_eq!(eight.rect.height, 8.0 * 24.0 + 16.0);
}

#[test]
fn the_card_lists_fewer_changes_when_the_room_is_short() {
    // 110 px beyond the card gap (with the orb capsule's 4 px field gap): room for three
    // 24 px lines and padding (2 changes plus "+6 more").
    use gram_core::platform::FieldGeometry;
    let bounds = rect(40.0, 100.0, 900.0, 20.0);
    let field = field_with(
        FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window: rect(0.0, 0.0, 1000.0, 260.0),
            work_area: rect(0.0, 0.0, 1000.0, 260.0),
        },
        MANY_CHANGES,
    );
    let card = card_of(&applied_for(field, many(8))).expect("a card");
    assert_eq!((card.rows, card.more), (2, 6));
    assert!(card.rect.bottom() <= 260.0, "{card:?}");
}

#[test]
fn a_card_with_room_for_only_one_row_is_omitted_when_more_than_one_change_landed() {
    use gram_core::platform::FieldGeometry;
    // Capsule sits at y = 46, leaving 42 px beyond the gap: room for one 24 px line plus padding.
    let bounds = rect(40.0, 70.0, 900.0, 20.0);
    let geometry = FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(0.0, 0.0, 1000.0, 140.0),
        work_area: rect(0.0, 0.0, 1000.0, 140.0),
    };
    let one = card_of(&applied_for(field_with(geometry, MANY_CHANGES), many(1)))
        .expect("one change fits on one row");
    assert_eq!((one.rows, one.more), (1, 0));
    assert_eq!(
        card_of(&applied_for(field_with(geometry, MANY_CHANGES), many(2))),
        None,
        "capacity 1 with >1 change must not show a card with only '+N more'"
    );
}

#[test]
fn an_unplaced_field_gets_no_card() {
    let applied = applied_for(
        FakeField::new("teh dog"),
        vec![Correction::new(0..3, "the")],
    );
    assert_eq!(card_of(&applied), None);
}

#[test]
fn the_flash_catches_ctrl_z_and_esc_only() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    {
        let mut run = pin!(core.run(inbox, |_| {}));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        for key in [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Tab] {
            assert!(!adapter.press_key(key), "{key:?} must reach the app");
        }
        // The key to catch is released with the flash: Ctrl+Z goes to the app again.
        assert!(adapter.press_key(CaughtKey::Escape));
        assert!(run.as_mut().now_or_never().is_none());
        assert!(!adapter.press_key(CaughtKey::Undo));
        assert!(!adapter.press_key(CaughtKey::Escape));
    }
}

#[test]
fn a_fix_without_a_visible_surface_leaves_keys_to_the_app() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(!adapter.press_key(CaughtKey::Escape), "busy without an orb");

    clock.advance(Duration::from_secs(1));
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    assert!(!adapter.press_key(CaughtKey::Escape));
    assert!(!adapter.press_key(CaughtKey::Undo));
}

#[test]
fn esc_closes_the_flash_and_leaves_the_text_alone() {
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        commands
            .unbounded_send(Command::CaughtKey(CaughtKey::Escape))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

fn field_on(
    work_area: gram_core::platform::ScreenRect,
    x: f64,
) -> gram_core::platform::FieldGeometry {
    gram_core::platform::FieldGeometry {
        bounds: Some(rect(x, 200.0, 300.0, 24.0)),
        visible_bounds: Some(rect(x, 200.0, 300.0, 24.0)),
        caret: None,
        window: rect(work_area.x + 40.0, work_area.y + 40.0, 700.0, 500.0),
        work_area,
    }
}

#[test]
fn surfaces_follow_a_field_dragged_to_another_display_within_200_ms() {
    let first = rect(0.0, 26.0, 1536.0, 838.0);
    let second = rect(1536.0, 26.0, 1706.0, 934.0);
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(field_on(first, 100.0));
    let adapter = FakePlatformAdapter::new(field.clone());
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        // Drag the window to the second display while the Fix is running.
        adapter.set_field_geometry(field_on(second, 1700.0));
        clock.advance(Duration::from_millis(200));
        assert!(run.as_mut().now_or_never().is_none());
        // Nothing moves after that, so nothing more is drawn.
        clock.advance(Duration::from_millis(200));
        assert!(run.as_mut().now_or_never().is_none());
        // The finished Fix keeps following: drag back during the undo window.
        clock.advance(Duration::from_millis(600));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_geometry(field_on(first, 100.0));
        clock.advance(Duration::from_millis(200));
        assert!(run.as_mut().now_or_never().is_none());
    }

    let surfaces = settled(surfaces);
    let work_areas: Vec<_> = surfaces
        .iter()
        .map(|surface| match surface {
            SurfaceState::Busy { placement } | SurfaceState::Applied { placement, .. } => {
                placement.map(|placement| placement.work_area)
            }
            other => panic!("unexpected surface {other:?}"),
        })
        .collect();
    assert_eq!(
        work_areas,
        [
            Some(first),
            Some(second), // settled within 200 ms of the drag
            Some(second), // the Applied capsule on the new display
            Some(first),  // dragged back during the undo window
        ]
    );
    // The card for the dragged-back capsule is placed on the display it is on.
    let Some(SurfaceState::Applied {
        placement, card, ..
    }) = surfaces.last()
    else {
        panic!("expected the capsule last");
    };
    assert_eq!(placement.unwrap().work_area, first);
    assert!(card.is_none_or(|card| card.rect.x >= first.x && card.rect.right() <= first.right()));
}

#[test]
fn surfaces_do_not_follow_after_undo_is_skipped_or_the_field_is_gone() {
    let first = rect(0.0, 26.0, 1536.0, 838.0);
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(field_on(first, 100.0));
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        clock.clone(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        // The lookup fails (the app closed the field): the surface stays put.
        adapter.set_field_geometry_missing();
        clock.advance(Duration::from_millis(200));
        assert!(run.as_mut().now_or_never().is_none());
        clock.advance(Duration::from_secs(4));
        assert!(run.as_mut().now_or_never().is_none());
    }
    let surfaces = settled(surfaces);
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Applied {
                placement: Some(_),
                ..
            },
            SurfaceState::Idle
        ]
    ));
}

fn field_scrolled_out(
    work_area: gram_core::platform::ScreenRect,
) -> gram_core::platform::FieldGeometry {
    gram_core::platform::FieldGeometry {
        visible_bounds: None,
        ..field_on(work_area, 100.0)
    }
}

#[test]
fn surfaces_leave_when_the_field_scrolls_out_of_view_and_return_when_it_is_back() {
    let area = rect(0.0, 26.0, 1536.0, 838.0);
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(field_on(area, 100.0));
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_millis(500),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        // Visible -> hidden while the Fix runs -> visible again.
        adapter.set_field_geometry(field_scrolled_out(area));
        clock.advance(Duration::from_millis(100));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_geometry(field_on(area, 100.0));
        clock.advance(Duration::from_millis(100));
        assert!(run.as_mut().now_or_never().is_none());

        // The same during the undo window, after the Fix applied.
        clock.advance(Duration::from_millis(300));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_geometry(field_scrolled_out(area));
        clock.advance(Duration::from_millis(100));
        assert!(run.as_mut().now_or_never().is_none());
        // A failed lookup is not "hidden": nothing is drawn.
        adapter.set_field_geometry_missing();
        clock.advance(Duration::from_millis(100));
        assert!(run.as_mut().now_or_never().is_none());
        adapter.set_field_geometry(field_on(area, 100.0));
        clock.advance(Duration::from_millis(100));
        assert!(run.as_mut().now_or_never().is_none());
    }

    let surfaces = settled(surfaces);
    let shapes: Vec<_> = surfaces
        .iter()
        .map(|surface| match surface {
            SurfaceState::Busy { placement } => ("busy", placement.is_some()),
            SurfaceState::Applied { placement, .. } => ("applied", placement.is_some()),
            other => panic!("unexpected surface {other:?}"),
        })
        .collect();
    assert_eq!(
        shapes,
        [
            ("busy", true),
            ("busy", false),
            ("busy", true),
            ("applied", true),
            ("applied", false),
            ("applied", true),
        ]
    );
}

/// Run a Fix whose undo key capture is held back, then hand the script what it needs.
fn with_delayed_capture(
    // Whether the add-on already intercepts while its reply is held back.
    intercepting: bool,
    script: impl FnOnce(
        &FakePlatformAdapter,
        &FakeClock,
        futures::channel::oneshot::Sender<()>,
        &mut dyn FnMut(),
        &dyn Fn() -> Vec<SurfaceState>,
    ),
) {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let surfaces = std::sync::Mutex::new(Vec::new());
    let mut run = pin!(core.run(inbox, |surface| surfaces.lock().unwrap().push(surface)));
    let mut settle = || assert!(run.as_mut().now_or_never().is_none());
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    settle();
    // Esc is already caught under the orb, so the pause lands on the undo keys.
    let resume = if intercepting {
        adapter.pause_next_catch_reply()
    } else {
        adapter.pause_next_catch_keys()
    };
    clock.advance(Duration::from_secs(1));
    settle();
    script(&adapter, &clock, resume, &mut settle, &|| {
        surfaces.lock().unwrap().clone()
    });
}

fn cue_of(surfaces: &[SurfaceState]) -> Option<String> {
    surfaces
        .last()
        .and_then(|surface| surface.capsule_label())
        .map(|label| label.into_owned())
}

#[test]
fn a_caught_key_runs_before_a_focus_event_and_a_new_trigger() {
    // Undo restores the typo, so the new Fix writes again. Esc keeps the first fix.
    for (key, writes) in [(CaughtKey::Undo, 3), (CaughtKey::Escape, 1)] {
        let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
        let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
        let mut core = Core::new(adapter.clone(), corrector, FakeClock::default());
        let (commands, inbox) = mpsc::unbounded();
        let mut surfaces = Vec::new();
        {
            let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
            commands
                .unbounded_send(Command::Trigger(Trigger::Fix))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
            assert!(!adapter.press_key(CaughtKey::Enter));
            assert!(adapter.press_key(key));
            adapter.signal_focus_change();
            commands
                .unbounded_send(Command::Trigger(Trigger::Fix))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
        }
        assert_eq!(adapter.replace_count(), writes, "{key:?}");
        assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
        let surfaces = settled(surfaces);
        let applied = surfaces
            .iter()
            .position(|state| matches!(state, SurfaceState::Applied { .. }))
            .unwrap();
        assert_eq!(surfaces[applied + 1], SurfaceState::Idle, "{key:?}");
    }
}

#[test]
fn a_caught_undo_does_not_write_to_a_new_field_with_matching_text() {
    for reply_pending in [false, true] {
        with_delayed_capture(reply_pending, |adapter, _, reply, settle, surfaces| {
            reply.send(()).unwrap();
            if !reply_pending {
                settle();
            }
            assert!(adapter.press_key(CaughtKey::Undo));
            adapter.set_focused_field(Some(wide_field(100.0, "the dog")));
            settle();

            // The key got its turn, but the replace guard rejected the new field.
            assert_eq!(adapter.replace_count(), 2, "reply pending: {reply_pending}");
            assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
            assert_eq!(surfaces().last(), Some(&SurfaceState::Idle));
            assert!(!adapter.press_key(CaughtKey::Undo));
        });
    }
}

#[test]
fn a_missing_undo_arm_reply_is_dropped_after_the_grace_period() {
    with_delayed_capture(true, |adapter, clock, reply, settle, surfaces| {
        clock.advance(Duration::from_secs(4));
        settle();
        assert_eq!(surfaces().last(), Some(&SurfaceState::Idle));
        assert!(!reply.is_canceled());

        clock.advance(Duration::from_millis(500));
        settle();
        assert!(
            reply.is_canceled(),
            "the closing flow still holds the arm call"
        );
        assert!(adapter.key_lease().is_none());
        assert!(!adapter.press_key(CaughtKey::Undo));
        assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
    });
}

#[test]
fn a_slow_key_capture_never_delays_the_capsule_and_adds_the_cue_when_held() {
    with_delayed_capture(false, |adapter, clock, resume, settle, surfaces| {
        assert_eq!(cue_of(&surfaces()).as_deref(), Some("1 fixed"));
        assert!(adapter.key_lease().is_none(), "nothing is held yet");

        clock.advance(Duration::from_secs(1));
        settle();
        resume.send(()).unwrap();
        settle();
        assert_eq!(
            cue_of(&surfaces()).as_deref(),
            Some("1 fixed · Ctrl+Z undo")
        );
        let (keys, deadline) = adapter.key_lease().expect("the undo keys are held");
        assert_eq!(keys, [CaughtKey::Undo, CaughtKey::Escape]);
        // Four seconds from when the capsule appeared, not from when the keys were held.
        assert_eq!(deadline, Some(clock.now() + Duration::from_secs(3)));

        clock.advance(Duration::from_secs(3));
        settle();
        assert_eq!(surfaces().last(), Some(&SurfaceState::Idle));
    });
}

#[test]
fn a_key_capture_slower_than_the_undo_window_leaves_nothing_behind() {
    // Answering exactly at the deadline, and never answering before it.
    for answers_at_the_deadline in [true, false] {
        with_delayed_capture(false, |adapter, clock, resume, settle, surfaces| {
            clock.advance(Duration::from_secs(4));
            if answers_at_the_deadline {
                resume.send(()).unwrap();
                settle();
            } else {
                settle();
                let _ = resume.send(());
                settle();
            }
            let surfaces = surfaces();
            assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
            assert!(
                surfaces.iter().all(|surface| !matches!(
                    surface,
                    SurfaceState::Applied {
                        undo_key: Some(_),
                        ..
                    }
                )),
                "{surfaces:?}"
            );
            // A reply that came after the window is heard out briefly, then dropped.
            clock.advance(Duration::from_secs(1));
            settle();
            assert!(adapter.key_lease().is_none());
        });
    }
}

#[test]
fn a_key_kept_before_the_capture_replies_still_undoes() {
    // The reply arrives inside the window, then only after it.
    for reply_after in [Duration::from_secs(1), Duration::from_millis(4250)] {
        with_delayed_capture(true, |adapter, clock, resume, settle, surfaces| {
            assert_eq!(cue_of(&surfaces()).as_deref(), Some("1 fixed"));
            assert!(adapter.press_key(CaughtKey::Undo), "already intercepted");
            settle();
            assert_eq!(adapter.field_text().as_deref(), Some("the dog"));

            clock.advance(reply_after);
            settle();
            resume.send(()).unwrap();
            settle();

            assert_eq!(
                adapter.field_text().as_deref(),
                Some("teh dog"),
                "reply after {reply_after:?}"
            );
            assert_eq!(surfaces().last(), Some(&SurfaceState::Idle));
        });
    }
}

#[test]
fn a_key_kept_inside_the_window_undoes_even_when_gram_gets_to_it_late() {
    with_delayed_capture(false, |adapter, clock, resume, settle, surfaces| {
        resume.send(()).unwrap();
        settle();
        assert!(adapter.press_key(CaughtKey::Undo));
        // The window is over before the loop runs again.
        clock.advance(Duration::from_secs(4));
        settle();

        assert_eq!(adapter.field_text().as_deref(), Some("teh dog"));
        assert_eq!(surfaces().last(), Some(&SurfaceState::Idle));
    });
}

#[test]
fn the_cue_is_gone_while_ended_capture_is_being_re_armed() {
    with_delayed_capture(false, |adapter, _, resume, settle, surfaces| {
        resume.send(()).unwrap();
        settle();
        let again = adapter.pause_next_catch_keys();
        adapter.drop_key_capture();
        settle();
        assert_eq!(cue_of(&surfaces()).as_deref(), Some("1 fixed"));

        again.send(()).unwrap();
        settle();
        assert_eq!(
            cue_of(&surfaces()).as_deref(),
            Some("1 fixed · Ctrl+Z undo")
        );
    });
}

#[test]
fn keys_ended_during_fix_undo_re_arms_keys_while_available() {
    let adapter = FakePlatformAdapter::new(wide_field(100.0, "teh dog"));
    let clock = FakeClock::default();
    let corrector = FakeCorrector::new([Correction::new(0..3, "the")]);
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();

    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("the dog"));

        // Capture drops mid-undo window: if capture is still available, Undo and Esc re-arm.
        clock.advance(Duration::from_secs(2));
        adapter.drop_key_capture();
        assert!(run.as_mut().now_or_never().is_none());
        let (keys, _) = adapter.key_lease().expect("Fix undo keys should re-arm");
        assert_eq!(keys, [CaughtKey::Undo, CaughtKey::Escape]);
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("teh dog"));

        // Second Fix where key capture goes away permanently: KeysEnded leaves keys un-armed.
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
        adapter.set_can_catch_keys(false);
        adapter.drop_key_capture();
        assert!(run.as_mut().now_or_never().is_none());
        assert!(adapter.key_lease().is_none());

        clock.advance(Duration::from_secs(4));
        assert!(run.as_mut().now_or_never().is_none());
    }
    // `Some(true)` is a capsule with its cue, `Some(false)` one without.
    let cues: Vec<_> = surfaces
        .iter()
        .map(|surface| match surface {
            SurfaceState::Applied { undo_key, .. } => Some(undo_key.is_some()),
            SurfaceState::Busy { .. } | SurfaceState::Idle => None,
            other => panic!("unexpected surface {other:?}"),
        })
        .collect();
    assert_eq!(
        cues,
        [
            // Held, dropped and held again, then used.
            None,
            Some(false),
            Some(true),
            Some(false),
            Some(true),
            None,
            // Held, then gone for good.
            None,
            Some(false),
            Some(true),
            Some(false),
            None,
        ]
    );
}
