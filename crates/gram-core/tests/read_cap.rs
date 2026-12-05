//! Some fields give gram only part of their text (Chromium: about 4000 bytes).
//! Corrections cover that part, and the capsule says so.

use std::pin::pin;

use futures::{FutureExt, channel::mpsc};
use gram_core::{
    CaughtKey, Command, Core, Correction, Notice, SurfaceState, Trigger,
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};

const PARTIAL: &str = "Only part of this field was checked";

/// The first 12 bytes are readable: "teh dog and ". Everything after is out of reach.
fn capped_field() -> FakeField {
    let mut field = FakeField::new("teh dog and recieve it");
    field.read_limit = Some(12);
    field
}

fn fix_and_undo(
    field: FakeField,
    corrections: Vec<Correction>,
    undo: bool,
) -> (FakePlatformAdapter, Vec<SurfaceState>) {
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter.clone(),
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
        if undo {
            assert!(adapter.press_key(CaughtKey::Undo));
            assert!(run.as_mut().now_or_never().is_none());
        }
    }
    (adapter, surfaces)
}

fn with_geometry(mut field: FakeField) -> FakeField {
    use gram_core::platform::{FieldGeometry, ScreenRect};
    let rect = |x, y, width, height| ScreenRect {
        x,
        y,
        width,
        height,
    };
    let bounds = rect(40.0, 100.0, 900.0, 20.0);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(0.0, 0.0, 1000.0, 600.0),
        work_area: rect(0.0, 0.0, 1000.0, 600.0),
    });
    field
}

#[test]
fn a_field_longer_than_the_read_cap_is_corrected_only_where_gram_could_read() {
    // The second Correction lies in the unread part and never reaches the core.
    let (adapter, surfaces) = fix_and_undo(
        with_geometry(capped_field()),
        vec![Correction::new(0..3, "the")],
        false,
    );

    assert_eq!(
        adapter.field_text().as_deref(),
        Some("the dog and recieve it")
    );
    let applied = surfaces.last().unwrap();
    assert!(matches!(applied, SurfaceState::Applied { .. }));
    assert_eq!(
        applied.capsule_label().as_deref(),
        Some(format!("1 fixed · {PARTIAL} · Ctrl+Z undo").as_str())
    );
    assert_eq!(adapter.replace_count(), 1, "the core asks for one replace");
}

#[test]
fn undo_works_in_a_field_that_was_only_partly_read() {
    let (adapter, _) = fix_and_undo(
        with_geometry(capped_field()),
        vec![Correction::new(0..3, "the")],
        true,
    );

    assert_eq!(
        adapter.field_text().as_deref(),
        Some("teh dog and recieve it")
    );
    assert_eq!(adapter.replace_count(), 2);
}

#[test]
fn a_clean_read_part_says_only_part_of_the_field_was_checked() {
    let (adapter, surfaces) = fix_and_undo(with_geometry(capped_field()), vec![], false);

    assert_eq!(adapter.replace_count(), 0);
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Notice {
            notice: Notice::PartialCheck,
            ..
        })
    ));
    assert_eq!(surfaces.last().unwrap().label().as_deref(), Some(PARTIAL));
}

#[test]
fn a_field_within_the_read_cap_gets_the_plain_labels() {
    let mut field = with_geometry(FakeField::new("teh dog"));
    field.read_limit = Some(4000);
    let (_, surfaces) = fix_and_undo(field.clone(), vec![Correction::new(0..3, "the")], false);
    assert_eq!(
        surfaces.last().unwrap().capsule_label().as_deref(),
        Some("1 fixed · Ctrl+Z undo")
    );

    let (_, surfaces) = fix_and_undo(field, vec![], false);
    assert_eq!(
        surfaces.last().unwrap().label().as_deref(),
        Some("Nothing to fix")
    );
}

#[test]
fn the_cap_never_splits_a_character() {
    let mut field = with_geometry(FakeField::new("teh café dog"));
    // Byte 8 falls inside the two-byte "é"; the readable part ends before it.
    field.read_limit = Some(8);
    let (adapter, surfaces) = fix_and_undo(field, vec![Correction::new(0..3, "the")], false);
    assert_eq!(adapter.field_text().as_deref(), Some("the café dog"));
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Applied { .. })
    ));
}

#[test]
fn review_on_a_clean_truncated_field_says_only_part_was_checked() {
    let adapter = FakePlatformAdapter::new(with_geometry(capped_field()));
    let mut core = Core::new(adapter, FakeCorrector::new([]), FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let mut surfaces = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Review))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Notice {
            notice: Notice::PartialCheck,
            ..
        })
    ));
    assert_eq!(surfaces.last().unwrap().label().as_deref(), Some(PARTIAL));
}

#[test]
fn review_skipping_everything_on_a_truncated_field_keeps_the_partial_warning() {
    let adapter = FakePlatformAdapter::new(with_geometry(capped_field()));
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let surfaces = std::sync::Mutex::new(Vec::new());
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.lock().unwrap().push(surface)));
        commands
            .unbounded_send(Command::Trigger(Trigger::Review))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        let frame = match surfaces.lock().unwrap().last().unwrap() {
            SurfaceState::Review { card, .. } => card.frame,
            other => panic!("expected Review, got {other:?}"),
        };
        commands
            .unbounded_send(Command::SurfaceDrawn(frame))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert!(adapter.press_key(CaughtKey::ShiftEnter));
        assert!(run.as_mut().now_or_never().is_none());
    }
    let expected = format!("No changes · 1 skipped · {PARTIAL}");
    assert_eq!(
        surfaces.lock().unwrap().last().unwrap().label().as_deref(),
        Some(expected.as_str())
    );
}
