//! A Fix or Review whose Corrections arrive one finished part at a time (#111).

use std::{
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{FutureExt, channel::mpsc};
use gram_core::platform::{FieldGeometry, PlatformError, ScreenRect};
use gram_core::testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedPart};
use gram_core::{
    CaughtKey, Command, Config, Core, Correction, CorrectionError, CorrectionPart,
    CorrectionRequest, CorrectionStream, Corrector, Notice, ReviewCard, SurfaceError, SurfaceState,
    Trigger, logline::Flow,
};

const SECOND: Duration = Duration::from_secs(1);
const TEXT: &str = "We was late. He dont mind. They was tired.";
const FIXED: &str = "We were late. He doesn't mind. They were tired.";
const PARTIAL: &str = "Only part of this field was checked";

fn first() -> CorrectionPart {
    Ok(vec![Correction::new(3..6, "were")])
}

fn second() -> CorrectionPart {
    Ok(vec![Correction::new(16..20, "doesn't")])
}

fn third() -> CorrectionPart {
    Ok(vec![Correction::new(32..35, "were")])
}

/// One part each second.
fn each_second(parts: impl IntoIterator<Item = CorrectionPart>) -> Vec<TimedPart> {
    parts.into_iter().map(|part| (SECOND, part)).collect()
}

fn field(text: &str) -> FakeField {
    let rect = |x, y, width, height| ScreenRect {
        x,
        y,
        width,
        height,
    };
    let bounds = rect(40.0, 300.0, 900.0, 40.0);
    let mut field = FakeField::new(text);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(0.0, 0.0, 1000.0, 600.0),
        work_area: rect(0.0, 0.0, 1000.0, 600.0),
    });
    field
}

struct Ctl<'a> {
    commands: &'a mpsc::UnboundedSender<Command>,
    settle: &'a mut dyn FnMut(),
    adapter: FakePlatformAdapter,
    corrector: FakeCorrector,
    clock: FakeClock,
    surfaces: Arc<Mutex<Vec<SurfaceState>>>,
}

impl Ctl<'_> {
    fn send(&mut self, command: Command) {
        self.commands.unbounded_send(command).unwrap();
        (self.settle)();
    }

    fn trigger(&mut self, trigger: Trigger) {
        self.send(Command::Trigger(trigger));
    }

    /// Let the next part arrive.
    fn next_part(&mut self) {
        self.clock.advance(SECOND);
        (self.settle)();
    }

    fn press(&mut self, key: CaughtKey) {
        assert!(self.adapter.press_key(key), "{key:?} should be caught");
        (self.settle)();
    }

    fn answer(&mut self, key: CaughtKey) {
        let frame = self.card().frame;
        self.send(Command::SurfaceDrawn(frame));
        self.press(key);
    }

    fn text(&self) -> String {
        self.adapter.field_text().unwrap()
    }

    fn last(&self) -> SurfaceState {
        self.surfaces.lock().unwrap().last().unwrap().clone()
    }

    fn label(&self) -> String {
        self.last().label().unwrap_or_default().into_owned()
    }

    fn card(&self) -> ReviewCard {
        match self.last() {
            SurfaceState::Review { card, .. } => card,
            other => panic!("expected Review, got {other:?}"),
        }
    }
}

fn session(field: FakeField, parts: Vec<TimedPart>, script: impl FnOnce(&mut Ctl<'_>)) {
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field);
    let corrector = FakeCorrector::in_parts(clock.clone(), parts);
    let mut core = Core::new(adapter.clone(), corrector.clone(), clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let log = surfaces.clone();
    let mut run = pin!(core.run(inbox, move |surface| log.lock().unwrap().push(surface)));
    let mut settle = || assert!(run.as_mut().now_or_never().is_none());
    script(&mut Ctl {
        commands: &commands,
        settle: &mut settle,
        adapter,
        corrector,
        clock,
        surfaces,
    });
}

#[test]
fn a_fix_writes_each_sentence_when_it_is_done_and_one_undo_restores_all() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.text(), TEXT);
            ctl.next_part();
            assert_eq!(ctl.text(), "We were late. He dont mind. They was tired.");
            assert!(matches!(ctl.last(), SurfaceState::Busy { .. }), "not done");
            ctl.next_part();
            ctl.next_part();
            assert_eq!(ctl.text(), FIXED);
            assert_eq!(ctl.label(), "3 fixed");

            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
            assert_eq!(ctl.adapter.replace_count(), 4, "three writes, one undo");
        },
    );
}

#[test]
fn linked_corrections_in_one_part_land_in_one_write() {
    let text = "I ate a aple. He dont mind.";
    let pair = Ok(vec![
        Correction::new(6..7, "an"),
        Correction::new(8..12, "apple"),
    ]);
    session(field(text), each_second([pair, Ok(vec![])]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), "I ate an apple. He dont mind.");
        assert_eq!(ctl.adapter.replace_count(), 1);
    });
}

#[test]
fn a_selection_keeps_its_offsets_through_every_part() {
    let mut selected = field(TEXT);
    selected.selection = Some(13..TEXT.len());
    let parts = each_second([
        Ok(vec![Correction::new(3..7, "doesn't")]),
        Ok(vec![Correction::new(19..22, "were")]),
    ]);
    session(selected, parts, |ctl| {
        ctl.trigger(Trigger::Fix);
        let reply = ctl.adapter.pause_next_replace_reply();
        ctl.next_part();
        // Some editors restore the selection around the changed passage.
        ctl.adapter.set_field_selection(Some(13..ctl.text().len()));
        reply.send(()).unwrap();
        (ctl.settle)();
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), "We was late. He doesn't mind. They were tired.");
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.corrector.requests()[0].text, &TEXT[13..]);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_selection_during_restoration_prevents_the_next_write_but_keeps_undo() {
    let original = "We was late.\n\nHe dont mind.";
    let second = Ok(vec![Correction::new(17..21, "doesn't")]);
    session(field(original), each_second([first(), second]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter.select_during_restore(8..12);
        ctl.next_part();
        ctl.next_part();
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert!(ctl.corrector.requests()[0].cancelled);
        assert_eq!(ctl.text(), "We were late.\n\nHe dont mind.");
        assert_eq!(ctl.adapter.field_selection(), Some(8..12));
        assert_eq!(ctl.label(), "1 fixed · Stopped early");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), original);
        assert_eq!(ctl.adapter.replace_count(), 2);
    });
}

#[test]
fn a_delayed_fix_part_checks_the_collapsed_caret_after_a_selected_write() {
    for movement in ["none", "caret", "selection"] {
        let mut selected = field(TEXT);
        selected.selection = Some(0..TEXT.len());
        selected.caret = Some(TEXT.len());
        session(
            selected,
            each_second([first(), Ok(vec![]), second()]),
            |ctl| {
                ctl.trigger(Trigger::Fix);
                ctl.next_part();
                let after_first = "We were late. He dont mind. They was tired.";
                assert_eq!(ctl.text(), after_first);
                assert_eq!(ctl.adapter.field_selection(), None);
                ctl.next_part(); // A clean part must not discard the guard.
                let end = after_first.len();
                match movement {
                    "caret" => ctl.adapter.set_field_caret(end - 6),
                    "selection" => ctl.adapter.set_field_selection(Some(end - 6..end)),
                    _ => {}
                }
                ctl.next_part();
                if movement == "none" {
                    assert_eq!(ctl.label(), "2 fixed");
                    assert_eq!(ctl.text(), "We were late. He doesn't mind. They was tired.");
                } else {
                    assert_eq!(ctl.label(), "1 fixed · Stopped early");
                    assert_eq!(ctl.text(), after_first);
                    assert_eq!(
                        ctl.adapter.field_selection(),
                        (movement == "selection").then_some(end - 6..end)
                    );
                }
                ctl.press(CaughtKey::Undo);
                assert_eq!(ctl.text(), TEXT);
            },
        );
    }
}

#[test]
fn interrupted_restoration_after_the_last_edit_is_still_a_complete_fix() {
    session(field("We was late."), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter.select_during_restore(8..12);
        ctl.next_part();
        assert_eq!(ctl.label(), "1 fixed");
        assert_eq!(ctl.adapter.field_selection(), Some(8..12));
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "We was late.");
    });
}

#[test]
fn typing_during_the_run_stops_it_and_nothing_stale_is_written() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            let typed = "We were late. He dont mind. They was tired. Bye";
            ctl.adapter.set_field_text(typed);
            ctl.next_part();
            assert_eq!(ctl.text(), typed);
            assert_eq!(ctl.label(), "1 fixed · Stopped early");
            assert!(ctl.corrector.requests()[0].cancelled, "the check went on");
            // A late answer has nowhere to go.
            ctl.next_part();
            assert_eq!(ctl.text(), typed);
            // The undo does not overwrite what the user typed either.
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), typed);
            assert_eq!(ctl.label(), "Undo skipped. Text changed.");
        },
    );
}

#[test]
fn typing_before_the_first_write_says_the_text_changed() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_field_text("Something else.");
        ctl.next_part();
        assert_eq!(ctl.text(), "Something else.");
        assert_eq!(ctl.label(), "Text changed. Press again.");
    });
}

#[test]
fn escape_stops_the_run_and_still_offers_the_undo() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            ctl.trigger(Trigger::Fix);
            ctl.press(CaughtKey::Escape);
            assert_eq!(ctl.label(), "1 fixed · Stopped early");
            assert!(ctl.corrector.requests()[0].cancelled);
            ctl.next_part();
            assert_eq!(ctl.adapter.replace_count(), 1);
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
        },
    );
}

#[test]
fn escape_before_the_first_write_changes_nothing() {
    session(field(TEXT), each_second([Ok(vec![]), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.press(CaughtKey::Escape);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        ctl.next_part();
        assert_eq!(ctl.text(), TEXT);
        assert!(ctl.corrector.requests()[0].cancelled);
    });
}

#[test]
fn losing_focus_after_a_write_stops_the_run() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        // An event from another object leaves the run alone.
        ctl.adapter.signal_focus_change();
        (ctl.settle)();
        assert!(!ctl.corrector.requests()[0].cancelled);

        ctl.adapter.set_focused_field(Some(field("Another field.")));
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
        ctl.next_part();
        assert_eq!(ctl.text(), "Another field.");
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert!(ctl.corrector.requests()[0].cancelled);
    });
}

#[test]
fn focus_lost_without_an_event_is_caught_by_the_next_write() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.lose_focus_without_event();
        ctl.next_part();
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert!(ctl.corrector.requests()[0].cancelled);
    });
}

#[test]
fn a_fix_follows_the_field_and_stops_before_the_next_part_on_silent_focus_loss() {
    let mut fixture = field(TEXT);
    fixture.can_catch_keys = false;
    let mut moved = fixture.geometry.unwrap();
    moved.bounds.as_mut().unwrap().y += 50.0;
    moved.visible_bounds = moved.bounds;
    session(fixture, each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        let before = ctl.last();
        ctl.adapter.set_field_geometry(moved);
        ctl.clock.advance(Duration::from_millis(100));
        (ctl.settle)();
        assert!(matches!(
            ctl.last(),
            SurfaceState::Busy { placement: Some(_) }
        ));
        assert_ne!(ctl.last(), before);

        ctl.next_part();
        assert_eq!(ctl.adapter.replace_count(), 1);
        ctl.adapter.lose_focus_without_event();
        ctl.clock.advance(Duration::from_millis(100));
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(ctl.corrector.requests()[0].cancelled);

        ctl.adapter.set_focused_field(Some(field("Another field.")));
        ctl.next_part();
        assert_eq!(ctl.text(), "Another field.");
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn repeats_while_preparing_use_the_first_read_unless_focus_moves() {
    for switch in [false, true] {
        session(field(TEXT), each_second([first()]), |ctl| {
            let resume = ctl.adapter.pause_next_read();
            ctl.trigger(Trigger::Fix);
            if switch {
                ctl.adapter.set_focused_field(Some(field(TYPED)));
            }
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.adapter.read_count(), usize::from(switch));
            let _ = resume.send(());
            (ctl.settle)();
            let requests = ctl.corrector.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].text, if switch { TYPED } else { TEXT });
        });
    }
}

#[test]
fn a_fix_after_clearing_a_restored_selection_checks_the_whole_field() {
    let mut selected = field(TEXT);
    selected.selection = Some(0..12);
    session(selected, each_second([first()]), |ctl| {
        let reply = ctl.adapter.pause_next_replace_reply();
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.set_field_selection(Some(0..13));
        reply.send(()).unwrap();
        (ctl.settle)();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.adapter.set_field_selection(None);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests()[1].text, FIRST_FIXED);
    });
}

#[test]
fn repeating_a_fix_in_a_growing_clipped_window_keeps_one_undo() {
    // The first edit pushes the last byte of é beyond the usual read limit.
    let text = format!("{TEXT}é and more.");
    let mut clipped = field(&text);
    clipped.read_limit = Some(TEXT.len() + "é".len());
    session(clipped, each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(
            ctl.text(),
            "We were late. He doesn't mind. They was tired.é and more."
        );
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), text);
        assert_eq!(ctl.adapter.replace_count(), 3);
    });
}

#[test]
fn a_change_beyond_the_old_read_limit_starts_a_new_fix() {
    let text = format!("{TEXT}é and more.");
    let mut clipped = field(&text);
    clipped.read_limit = Some(TEXT.len() + "é".len());
    session(clipped, each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter
            .set_field_text(format!("{FIRST_FIXED}è and more."));
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 2);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn an_editor_that_drops_the_selection_still_keeps_undo() {
    let mut selected = field(TEXT);
    selected.selection = Some(0..12);
    session(selected, each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_repeat_during_the_first_focus_lookup_rechecks_the_target() {
    session(field(TEXT), each_second([first()]), |ctl| {
        let reply = ctl.adapter.pause_next_focus_reply();
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_focused_field(Some(field(TYPED)));
        ctl.trigger(Trigger::Fix);
        let _ = reply.send(());
        (ctl.settle)();
        let requests = ctl.corrector.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].text, TYPED);
    });
}

#[test]
fn fix_after_switching_during_a_partial_fix() {
    focus_event_during_repeat_lookup(false);
}

#[test]
fn fix_after_switching_during_undo_window() {
    focus_event_during_repeat_lookup(true);
}

fn focus_event_during_repeat_lookup(completed: bool) {
    const B: &str = "We was early.";
    let parts = if completed {
        vec![first()]
    } else {
        vec![first(), second()]
    };
    session(field(TEXT), each_second(parts), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.set_focused_field(Some(field(B)));
        let reply = ctl.adapter.pause_next_focus_reply();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        reply
            .send(())
            .expect("retiring the old field dropped the new request");
        (ctl.settle)();
        let requests = ctl.corrector.requests();
        assert_eq!(
            requests.len(),
            2,
            "Fix pressed in B was dropped (A completed: {completed})"
        );
        assert_eq!(requests[1].text, B);
        assert_eq!(requests[0].cancelled, !completed);
        ctl.next_part();
        assert_eq!(ctl.text(), "We were early.");
        if !completed {
            ctl.press(CaughtKey::Escape);
        }
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), B);
    });
}

#[test]
fn delayed_metadata_for_b_does_not_apply_to_c_without_a_press_in_c() {
    const B: &str = "They was away.";
    const C: &str = "She dont run.";
    session(
        FakeField::new(TEXT),
        each_second([first(), second()]),
        |ctl| {
            ctl.trigger(Trigger::Fix);
            ctl.adapter.set_focused_field(Some(field(B)));
            let reply = ctl.adapter.pause_next_focus_reply();
            ctl.trigger(Trigger::Fix);
            ctl.adapter.set_focused_field(Some(field(C)));
            reply.send(()).unwrap();
            (ctl.settle)();
            let requests = ctl.corrector.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].text, TEXT);
            assert_eq!(ctl.adapter.read_count(), 1);
            ctl.next_part();
            assert_eq!(ctl.corrector.requests().len(), 1);
            assert_eq!(ctl.text(), C);
        },
    );
}

#[test]
fn losing_the_requested_field_after_undo_retires_does_not_check_its_successor() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.set_focused_field(Some(field(TYPED)));
        let reply = ctl.adapter.pause_next_focus_reply();
        ctl.trigger(Trigger::Fix);
        ctl.adapter
            .set_focused_field(Some(field("A different field.")));
        reply.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.adapter.read_count(), 1);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        assert_eq!(ctl.text(), "A different field.");
    });
}

#[test]
fn a_fresh_fix_cannot_follow_focus_during_the_metadata_refresh() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.set_field_text(TYPED);
        let read = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        let verify = ctl.adapter.pause_next_focus_reply();
        read.send(()).unwrap();
        (ctl.settle)();
        let reads = ctl.adapter.read_count();
        let lookups = ctl.adapter.focus_count();
        // The verification reply still identifies the editor that changed.
        // Another discovery could sample the new editor before returning its ID.
        ctl.adapter
            .set_focused_field(Some(field("Another editor.")));
        verify.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.adapter.focus_count(), lookups);
        assert_eq!(ctl.adapter.read_count(), reads);
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.text(), "Another editor.");
    });
}

#[test]
fn a_repeat_preserves_the_result_of_a_clean_check() {
    const CLEAN: &str = "We were late.";
    session(field(CLEAN), each_second([Ok(vec![])]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.label(), "Nothing to fix");
        assert_eq!(ctl.text(), CLEAN);
        assert_eq!(ctl.adapter.replace_count(), 0);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn a_clean_finish_does_not_hide_typing_from_a_pending_repeat() {
    for delay_focus in [true, false] {
        session(field("Birds sing."), each_second([Ok(vec![])]), |ctl| {
            ctl.trigger(Trigger::Fix);
            let reply = if delay_focus {
                ctl.adapter.pause_next_focus_reply()
            } else {
                ctl.adapter.pause_next_read()
            };
            ctl.trigger(Trigger::Fix);
            ctl.adapter.set_field_text(TYPED);
            ctl.next_part();
            assert_eq!(ctl.label(), "Nothing to fix");
            reply.send(()).unwrap();
            (ctl.settle)();
            let requests = ctl.corrector.requests();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].text, TYPED);
            assert_eq!(ctl.text(), TYPED);
        });
    }
}

#[test]
fn a_clean_repeat_checks_the_input_even_if_it_started_before_the_first_read() {
    for finish in [true, false] {
        session(field("Birds sing."), each_second([Ok(vec![])]), |ctl| {
            let read = ctl.adapter.pause_next_read();
            ctl.trigger(Trigger::Fix);
            let lookup = ctl.adapter.pause_next_focus_reply();
            ctl.trigger(Trigger::Fix);
            let verify = ctl.adapter.pause_next_focus_reply();
            lookup.send(()).unwrap();
            (ctl.settle)();
            read.send(()).unwrap();
            (ctl.settle)();
            ctl.adapter.set_field_text(TYPED);
            if finish {
                ctl.next_part();
                assert_eq!(ctl.label(), "Nothing to fix");
            }
            verify.send(()).unwrap();
            (ctl.settle)();
            let requests = ctl.corrector.requests();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[1].text, TYPED);
        });
    }
}

#[test]
fn a_clean_repeat_cannot_read_the_next_field_or_overtake_a_later_press() {
    for supersede in [false, true] {
        session(field("Birds sing."), each_second([Ok(vec![])]), |ctl| {
            ctl.trigger(Trigger::Fix);
            let reply = ctl.adapter.pause_next_focus_reply();
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            assert_eq!(ctl.label(), "Nothing to fix");
            ctl.adapter.set_focused_field(Some(field(TYPED)));
            if supersede {
                ctl.trigger(Trigger::Fix);
                assert!(reply.send(()).is_err());
                assert_eq!(ctl.corrector.requests()[1].text, TYPED);
            } else {
                reply.send(()).unwrap();
            }
            (ctl.settle)();
            let count = if supersede { 2 } else { 1 };
            assert_eq!(ctl.corrector.requests().len(), count);
            assert_eq!(ctl.adapter.read_count(), count);
        });
    }
}

#[test]
fn a_slow_repeat_cannot_hold_up_a_new_fix_in_another_field_or_after_typing() {
    for switch in [true, false] {
        session(field(TEXT), each_second([first(), second()]), |ctl| {
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            let reply = ctl.adapter.pause_next_read();
            ctl.trigger(Trigger::Fix);
            if switch {
                ctl.adapter.set_focused_field(Some(field(TYPED)));
            } else {
                ctl.adapter.set_field_text(TYPED);
            }
            ctl.trigger(Trigger::Fix);
            let requests = ctl.corrector.requests();
            assert_eq!(requests.len(), 2);
            assert!(requests[0].cancelled);
            assert_eq!(requests[1].text, TYPED);
            let _ = reply.send(());
            (ctl.settle)();
            assert_eq!(ctl.corrector.requests().len(), 2);
            assert_eq!(ctl.text(), TYPED);
            assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        });
    }
}

#[test]
fn a_late_repeat_read_does_not_send_fix_to_a_field_that_never_requested_it() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let reply = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_focused_field(Some(field(TYPED)));
        let _ = reply.send(());
        ctl.next_part();
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.text(), TYPED);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn a_confirmed_repeat_remembers_the_selection_after_a_failed_observation() {
    let mut selected = field(TEXT);
    selected.selection = Some(0..12);
    session(selected, each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter
            .set_field_read_error(Some(PlatformError::Unavailable));
        ctl.next_part();
        ctl.adapter.set_field_read_error(None);
        ctl.adapter.set_field_selection(Some(0..13));
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.adapter.set_field_selection(None);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 2);
        assert_eq!(ctl.corrector.requests()[1].text, FIRST_FIXED);
    });
}

#[test]
fn a_slow_repeat_cannot_extend_the_correction_deadline() {
    session(
        field(TEXT),
        vec![(SECOND, first()), (60 * SECOND, second())],
        |ctl| {
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            let reply = ctl.adapter.pause_next_read();
            ctl.trigger(Trigger::Fix);
            ctl.clock.advance(29 * SECOND);
            (ctl.settle)();
            assert!(ctl.corrector.requests()[0].cancelled);
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
            let _ = reply.send(());
            (ctl.settle)();
            assert_eq!(ctl.last(), SurfaceState::Idle);
        },
    );
}

#[test]
fn a_pending_repeat_does_not_delay_or_restart_the_next_write() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let reply = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.label(), "2 fixed");
        let _ = reply.send(());
        (ctl.settle)();
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_slow_selection_read_does_not_delay_undo_or_weaken_its_guard() {
    for typed in [false, true] {
        let mut selected = field(TEXT);
        selected.selection = Some(0..12);
        session(selected, each_second([first()]), |ctl| {
            ctl.trigger(Trigger::Fix);
            let observation = ctl.adapter.pause_next_read();
            ctl.next_part();
            assert_eq!(ctl.label(), "1 fixed");
            if typed {
                ctl.adapter.set_field_text(TYPED);
            }
            ctl.press(CaughtKey::Undo);
            let _ = observation.send(());
            (ctl.settle)();
            assert_eq!(ctl.text(), if typed { TYPED } else { TEXT });
        });
    }
}

#[test]
fn a_failed_selection_read_does_not_turn_a_collapsed_selection_into_a_new_fix() {
    let mut selected = field(TEXT);
    selected.selection = Some(0..12);
    session(selected, each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter
            .set_field_read_error(Some(PlatformError::Unavailable));
        ctl.next_part();
        ctl.adapter.set_field_read_error(None);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_caught_undo_during_repeat_focus_validation_still_has_its_target() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let focus = ctl.adapter.pause_next_focus_reply();
        ctl.trigger(Trigger::Fix);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
        let _ = focus.send(());
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn escape_during_a_repeat_read_preserves_the_partial_undo() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let reply = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        ctl.press(CaughtKey::Escape);
        assert_eq!(ctl.label(), "1 fixed · Stopped early");
        let _ = reply.send(());
        ctl.next_part();
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 2);
    });
}

#[test]
fn undo_wins_while_a_repeat_read_is_pending() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let reply = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        ctl.adapter
            .set_field_read_error(Some(PlatformError::Unavailable));
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
        let _ = reply.send(());
        (ctl.settle)();
        assert_eq!(ctl.corrector.requests().len(), 1);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn a_kept_undo_beats_a_repeat_read_that_finishes_with_capture() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        let capture = ctl.adapter.pause_next_catch_reply();
        ctl.next_part();
        let read = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        assert!(ctl.adapter.press_key(CaughtKey::Undo));
        capture.send(()).unwrap();
        read.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.adapter.replace_count(), 2);
    });
}

#[test]
fn undo_expires_while_a_repeat_read_is_pending() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let reply = ctl.adapter.pause_next_read();
        ctl.trigger(Trigger::Fix);
        ctl.clock.advance(4 * SECOND);
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        let _ = reply.send(());
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.corrector.requests().len(), 1);
    });
}

#[test]
fn an_unavailable_repeat_read_preserves_the_guarded_undo() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter
            .set_field_read_error(Some(PlatformError::Unavailable));
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_field_read_error(None);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn repeating_fix_between_writes_and_after_completion_keeps_one_undo() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), FIRST_FIXED);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.next_part();
        assert_eq!(ctl.text(), "We were late. He doesn't mind. They was tired.");
        assert_eq!(ctl.label(), "2 fixed");
        let shown = ctl.last();
        let count = ctl.surfaces.lock().unwrap().len();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.last(), shown);
        assert_eq!(ctl.surfaces.lock().unwrap().len(), count);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 3);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn repeating_fix_after_a_partial_write_keeps_only_the_applied_undo() {
    let edits = Ok(vec![
        Correction::new(3..6, "were"),
        Correction::new(16..20, "doesn't"),
    ]);
    session(field(TEXT), each_second([edits]), |ctl| {
        ctl.adapter.limit_next_replace(1);
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), FIRST_FIXED);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.label(), "1 fixed · Stopped early");
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_fix_queued_during_the_last_write_uses_its_result() {
    session(field(TEXT), each_second([first()]), |ctl| {
        let reply = ctl.adapter.pause_next_replace_reply();
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), FIRST_FIXED);
        ctl.trigger(Trigger::Fix);
        reply.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.label(), "1 fixed");
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_new_selection_starts_a_fix_of_that_passage() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_field_selection(Some(13..TEXT.len()));
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests()[1].text, &TEXT[13..]);
    });
}

#[test]
fn repeating_fix_cannot_read_a_password_or_blocklisted_field() {
    for password in [true, false] {
        session(field(TEXT), each_second([first()]), |ctl| {
            ctl.trigger(Trigger::Fix);
            let mut other = field(TEXT);
            if password {
                other.is_password = true;
            } else {
                other.app.id = "keepassxc".into();
            }
            ctl.adapter.set_focused_field(Some(other));
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            assert_eq!(ctl.adapter.read_count(), 1);
            assert_eq!(ctl.adapter.replace_count(), 0);
            assert!(ctl.corrector.requests()[0].cancelled);
        });
    }
}

#[test]
fn repeating_fix_does_not_extend_undo_or_suppress_a_fix_at_expiry() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.clock.advance(3 * SECOND);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        // The trigger reaches the loop before it polls the timer.
        ctl.clock.advance(SECOND);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 2);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn typing_or_switching_fields_starts_a_fresh_fix_even_before_the_watch_event() {
    for completed in [false, true] {
        for switch in [false, true] {
            session(field(TEXT), each_second([first(), second()]), |ctl| {
                ctl.trigger(Trigger::Fix);
                ctl.next_part();
                if completed {
                    ctl.next_part();
                }
                let input = if switch {
                    let same = ctl.text();
                    ctl.adapter.set_focused_field(Some(field(&same)));
                    same
                } else {
                    ctl.adapter.set_field_text(TYPED);
                    TYPED.to_owned()
                };
                ctl.trigger(Trigger::Fix);
                let requests = ctl.corrector.requests();
                assert_eq!(requests.len(), 2);
                assert_eq!(requests[0].cancelled, !completed);
                assert_eq!(requests[1].text, input);
                assert!(!ctl.adapter.press_key(CaughtKey::Undo));
            });
        }
    }
}

#[test]
fn one_failed_sentence_of_three_keeps_the_other_two_and_says_so() {
    let parts = each_second([first(), Err(CorrectionError::InvalidOutput), third()]);
    session(field(TEXT), parts, |ctl| {
        ctl.trigger(Trigger::Fix);
        for _ in 0..3 {
            ctl.next_part();
        }
        assert_eq!(ctl.text(), "We were late. He dont mind. They were tired.");
        assert_eq!(ctl.label(), format!("2 fixed · {PARTIAL}"));
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_failed_sentence_is_never_reported_as_nothing_to_fix() {
    let parts = each_second([Ok(vec![]), Err(CorrectionError::InvalidOutput), Ok(vec![])]);
    for trigger in [Trigger::Fix, Trigger::Review] {
        session(field(TEXT), parts.clone(), |ctl| {
            ctl.trigger(trigger);
            for _ in 0..3 {
                ctl.next_part();
            }
            assert_eq!(ctl.label(), PARTIAL);
        });
    }
    // Nothing could be checked at all: say why.
    let parts = each_second([Err(CorrectionError::Unavailable)]);
    for trigger in [Trigger::Fix, Trigger::Review] {
        session(field(TEXT), parts.clone(), |ctl| {
            ctl.trigger(trigger);
            ctl.next_part();
            assert!(matches!(
                ctl.last(),
                SurfaceState::Error {
                    error: SurfaceError::Correction(CorrectionError::Unavailable),
                    ..
                }
            ));
        });
    }
}

#[test]
fn parts_in_reverse_order_never_write_to_the_wrong_place() {
    session(field(TEXT), each_second([third(), first()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.next_part();
        assert_eq!(ctl.text(), "We was late. He dont mind. They were tired.");
        assert_eq!(ctl.label(), format!("1 fixed · {PARTIAL}"));
    });
    // Inside one part the order does not matter.
    let both = Ok(vec![
        Correction::new(32..35, "were"),
        Correction::new(3..6, "were"),
    ]);
    session(field(TEXT), each_second([both]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        assert_eq!(ctl.text(), "We were late. He dont mind. They were tired.");
    });
}

#[test]
fn a_run_that_takes_too_long_keeps_what_it_did() {
    let parts = vec![(SECOND, first()), (60 * SECOND, second())];
    session(field(TEXT), parts, |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.clock.advance(30 * SECOND);
        (ctl.settle)();
        assert_eq!(ctl.label(), format!("1 fixed · {PARTIAL}"));
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_write_the_app_only_half_applied_ends_the_run() {
    let both = Ok(vec![
        Correction::new(3..6, "were"),
        Correction::new(16..20, "doesn't"),
    ]);
    session(field(TEXT), each_second([both, third()]), |ctl| {
        ctl.trigger(Trigger::Fix);
        ctl.adapter.limit_next_replace(1);
        ctl.next_part();
        assert_eq!(ctl.label(), "1 fixed · Stopped early");
        ctl.next_part();
        assert_eq!(ctl.adapter.replace_count(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn review_shows_the_first_card_while_the_rest_is_checked() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            ctl.trigger(Trigger::Review);
            assert!(matches!(ctl.last(), SurfaceState::Busy { .. }));
            ctl.next_part();
            let card = ctl.card();
            assert_eq!((card.index, card.total), (0, 1));
            assert_eq!((card.from.as_str(), card.to.as_str()), ("was", "were"));

            // The count grows on the same card, so a key or click still answers it.
            ctl.send(Command::SurfaceDrawn(card.frame));
            ctl.next_part();
            assert_eq!((ctl.card().index, ctl.card().total), (0, 2));
            assert_eq!(ctl.card().frame, card.frame);
            ctl.press(CaughtKey::Enter);
            assert_eq!(ctl.text(), "We were late. He dont mind. They was tired.");

            ctl.next_part();
            assert_eq!((ctl.card().index, ctl.card().total), (1, 3));
            ctl.answer(CaughtKey::ShiftEnter);
            ctl.answer(CaughtKey::Enter);
            assert_eq!(ctl.text(), "We were late. He dont mind. They were tired.");
            assert_eq!(ctl.label(), "2 fixed · 1 skipped");
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
        },
    );
}

#[test]
fn an_answer_faster_than_the_model_waits_for_the_next_step() {
    session(
        field(TEXT),
        each_second([first(), Ok(vec![]), third()]),
        |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.next_part();
            ctl.answer(CaughtKey::Enter);
            assert!(matches!(ctl.last(), SurfaceState::Busy { .. }));
            let (keys, _) = ctl.adapter.key_lease().unwrap();
            assert_eq!(keys, [CaughtKey::Escape], "Enter belongs to the app");

            ctl.next_part();
            assert!(matches!(ctl.last(), SurfaceState::Busy { .. }));
            ctl.next_part();
            assert_eq!((ctl.card().index, ctl.card().total), (1, 2));
            ctl.answer(CaughtKey::Enter);
            assert_eq!(ctl.label(), "2 fixed");
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
        },
    );
}

#[test]
fn review_ends_with_its_result_when_the_rest_is_clean_or_failed() {
    for (rest, label) in [
        (Ok(vec![]), "1 fixed".to_owned()),
        (
            Err(CorrectionError::InvalidOutput),
            format!("1 fixed · {PARTIAL}"),
        ),
    ] {
        // Answered before the check ended.
        session(field(TEXT), each_second([first(), rest.clone()]), |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.next_part();
            ctl.answer(CaughtKey::Enter);
            ctl.next_part();
            assert_eq!(ctl.label(), label);
        });
        // Answered after it.
        session(field(TEXT), each_second([first(), rest]), |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.next_part();
            ctl.next_part();
            ctl.answer(CaughtKey::Enter);
            assert_eq!(ctl.label(), label);
        });
    }
}

#[test]
fn escape_closes_a_review_that_waits_and_keeps_what_was_accepted() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.next_part();
        ctl.answer(CaughtKey::Enter);
        ctl.press(CaughtKey::Escape);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(ctl.corrector.requests()[0].cancelled);
        ctl.next_part();
        assert_eq!(ctl.text(), "We were late. He dont mind. They was tired.");
    });
}

#[test]
fn without_key_catching_a_press_between_cards_starts_no_fix() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, each_second([first(), second()]), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.next_part();
        let frame = ctl.card().frame;
        ctl.send(Command::SurfaceDrawn(frame));
        ctl.trigger(Trigger::Fix);
        assert!(matches!(ctl.last(), SurfaceState::Busy { .. }));
        // A double press: the next card is not there yet.
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.corrector.requests().len(), 1);
        ctl.next_part();
        assert_eq!((ctl.card().index, ctl.card().total), (1, 2));
        assert_eq!(ctl.text(), "We were late. He dont mind. They was tired.");
    });
}

#[test]
fn always_on_counts_every_part_and_a_failed_one_hides_no_others() {
    let parts = each_second([first(), Err(CorrectionError::InvalidOutput), third()]);
    session(field(TEXT), parts, |ctl| {
        ctl.send(Command::ConfigChanged(
            Config::default().with_always_on(true),
        ));
        ctl.adapter.signal_focus_change();
        (ctl.settle)();
        for _ in 0..5 {
            ctl.next_part();
        }
        assert!(
            matches!(ctl.last(), SurfaceState::ToFix { count: 2, .. }),
            "{:?}",
            ctl.last()
        );
        assert_eq!(ctl.adapter.replace_count(), 0);
        let notices = ctl.surfaces.lock().unwrap().len();
        assert_eq!(notices, 1, "one capsule, once the count is final");
    });
}

/// Inject an input from inside a single poll, after Core checked for keys but
/// before it has seen the result. No timers or thread scheduling are involved.
#[derive(Clone, Copy)]
enum During {
    Key,
    Command,
    NewTrigger,
    NonCancelling,
    Later,
    Focus,
    SeveralEvents,
    TextChanged,
    FocusLost,
}

const FIRST_FIXED: &str = "We were late. He dont mind. They was tired.";
const TYPED: &str = "I typed something else.";

struct InputOnResult {
    platform: FakePlatformAdapter,
    commands: mpsc::UnboundedSender<Command>,
    during: During,
}
impl Corrector for InputOnResult {
    fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
        unreachable!()
    }
    fn prepare(&self, _: String, _: Flow) -> CorrectionRequest<'_> {
        use std::task::Poll;
        let mut n = 0;
        let parts = futures::stream::poll_fn(move |cx| {
            n += 1;
            let later = matches!(self.during, During::Later);
            if later && n == 1 {
                return Poll::Ready(Some(first()));
            }
            if later && n == 2 {
                // The check peeks once after the first write to see if the stream ended.
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let result_poll = if later { 3 } else { 1 };
            if n > result_poll {
                return Poll::Ready(None);
            }
            if later {
                assert_eq!(self.platform.field_text().unwrap(), FIRST_FIXED);
            }
            match self.during {
                During::Command => self
                    .commands
                    .unbounded_send(Command::CaughtKey(CaughtKey::Escape))
                    .unwrap(),
                During::NewTrigger => self
                    .commands
                    .unbounded_send(Command::Trigger(Trigger::Rewrite))
                    .unwrap(),
                During::NonCancelling | During::SeveralEvents => {
                    let config = Config {
                        sounds: false,
                        ..Config::default()
                    };
                    self.commands
                        .unbounded_send(Command::ConfigChanged(config))
                        .unwrap();
                    if matches!(self.during, During::SeveralEvents) {
                        self.platform.signal_focus_change();
                        assert!(self.platform.press_key(CaughtKey::Escape));
                    }
                }
                During::Focus => self.platform.signal_focus_change(),
                During::TextChanged => self.platform.set_field_text(TYPED),
                During::FocusLost => self.platform.set_focused_field(Some(field(TYPED))),
                During::Key | During::Later => {
                    assert!(self.platform.press_key(CaughtKey::Escape));
                }
            }
            Poll::Ready(Some(if later { second() } else { first() }))
        });
        CorrectionRequest {
            source: self.source(),
            parts: Box::pin(parts),
        }
    }
}
fn run_during(during: During, how: Trigger) -> (FakePlatformAdapter, Vec<SurfaceState>) {
    let platform = FakePlatformAdapter::new(field(TEXT));
    let (commands, inbox) = mpsc::unbounded();
    let mut core = Core::new(
        platform.clone(),
        InputOnResult {
            platform: platform.clone(),
            commands: commands.clone(),
            during,
        },
        FakeClock::default(),
    );
    let mut shown = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |s| shown.push(s)));
        commands.unbounded_send(Command::Trigger(how)).unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        if matches!(during, During::Later) {
            assert_eq!(platform.field_text().unwrap(), FIRST_FIXED);
            assert_eq!(platform.replace_count(), 1);
            assert!(platform.press_key(CaughtKey::Undo));
            assert!(run.as_mut().now_or_never().is_none());
        }
    }
    (platform, shown)
}

#[test]
fn during_lookup_escape_before_first_write() {
    let (p, _) = run_during(During::Key, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TEXT);
    assert_eq!(p.replace_count(), 0);
}
#[test]
fn during_lookup_close_before_review() {
    let (p, shown) = run_during(During::Key, Trigger::Review);
    assert_eq!(p.replace_count(), 0);
    assert!(
        !shown
            .iter()
            .any(|s| matches!(s, SurfaceState::Review { .. }))
    );
}
#[test]
fn during_lookup_cancel_command() {
    let (p, _) = run_during(During::Command, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TEXT);
    assert_eq!(p.replace_count(), 0);
}
#[test]
fn during_lookup_new_trigger_takes_priority() {
    let (p, _) = run_during(During::NewTrigger, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TEXT);
    assert_eq!(p.replace_count(), 0);
}
#[test]
fn during_lookup_keep_a_result_across_settings_refresh() {
    let (p, _) = run_during(During::NonCancelling, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), FIRST_FIXED);
    assert_eq!(p.replace_count(), 1);
}
#[test]
fn during_lookup_cancel_later_part_keeps_undo() {
    let (p, _) = run_during(During::Later, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TEXT);
}

#[test]
fn during_lookup_unrelated_focus_keeps_the_result() {
    let (_, shown) = run_during(During::Focus, Trigger::Review);
    assert!(matches!(shown.last(), Some(SurfaceState::Review { .. })));
}

#[test]
fn during_lookup_escape_still_wins_after_unrelated_events() {
    let (p, _) = run_during(During::SeveralEvents, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TEXT);
    assert_eq!(p.replace_count(), 0);
}

#[test]
fn during_lookup_changed_text_still_blocks_the_write() {
    let (p, shown) = run_during(During::TextChanged, Trigger::Fix);
    assert_eq!(p.field_text().unwrap(), TYPED);
    assert!(matches!(
        shown.last(),
        Some(SurfaceState::Notice {
            notice: Notice::TextChanged,
            ..
        })
    ));
}

#[test]
fn during_lookup_lost_focus_still_blocks_the_card() {
    let (p, shown) = run_during(During::FocusLost, Trigger::Review);
    assert_eq!(p.field_text().unwrap(), TYPED);
    assert!(
        !shown
            .iter()
            .any(|s| matches!(s, SurfaceState::Review { .. }))
    );
}

fn labs() -> Config {
    Config {
        peek_before_fix: true,
        ..Config::default()
    }
}

#[test]
fn peek_waits_for_the_whole_batch_and_the_drawn_frame_then_writes_once() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            assert!(!Config::default().peek_before_fix);
            ctl.send(Command::ConfigChanged(labs()));
            ctl.adapter.set_bind_label(Trigger::Fix, "Alt+F");
            ctl.trigger(Trigger::Fix);
            for _ in 0..2 {
                ctl.next_part();
                ctl.trigger(Trigger::Fix);
                assert!(matches!(ctl.last(), SurfaceState::Busy { .. }));
                assert_eq!(ctl.adapter.replace_count(), 0);
            }
            ctl.next_part();
            let SurfaceState::Peek {
                frame,
                changes,
                card,
                ..
            } = ctl.last()
            else {
                panic!("expected preview, got {:?}", ctl.last());
            };
            assert_eq!((card.rows, card.more), (3, 0));
            assert_eq!(
                changes
                    .iter()
                    .map(|edit| (edit.before.as_str(), edit.after.as_str()))
                    .collect::<Vec<_>>(),
                [("was", "were"), ("dont", "doesn't"), ("was", "were")]
            );
            assert!(
                ctl.last()
                    .capsule_label()
                    .unwrap()
                    .contains("3 to fix · Alt+F apply")
            );
            assert!(!format!("{:?}", ctl.last()).contains("dont"));
            ctl.send(Command::SurfaceDrawn(gram_core::SurfaceFrame::new()));
            ctl.next_part();
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.adapter.replace_count(), 0);
            ctl.send(Command::SurfaceDrawn(frame));
            ctl.clock.advance(Duration::from_millis(249));
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.text(), TEXT);
            assert_eq!(ctl.adapter.replace_count(), 0);
            ctl.send(Command::SurfaceDrawn(frame));
            ctl.clock.advance(Duration::from_millis(1));
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.text(), FIXED);
            assert_eq!(ctl.adapter.replace_count(), 1);
            assert_eq!(ctl.corrector.requests().len(), 1);
            assert_eq!(ctl.label(), "3 fixed");
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
            assert_eq!(ctl.adapter.replace_count(), 2);
        },
    );
}

fn open_peek(ctl: &mut Ctl<'_>) {
    ctl.send(Command::ConfigChanged(labs()));
    ctl.trigger(Trigger::Fix);
    ctl.next_part();
    let SurfaceState::Peek { frame, .. } = ctl.last() else {
        panic!("expected preview, got {:?}", ctl.last());
    };
    ctl.send(Command::SurfaceDrawn(frame));
    ctl.clock.advance(Duration::from_millis(250));
}

#[test]
fn theme_reload_preserves_the_peek_guard_unless_labs_is_disabled() {
    session(field(TEXT), each_second([first()]), |ctl| {
        ctl.send(Command::ConfigChanged(labs()));
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        let preview = ctl.last();
        let SurfaceState::Peek { frame, .. } = preview else {
            panic!("expected preview");
        };
        ctl.send(Command::SurfaceDrawn(frame));
        ctl.clock.advance(Duration::from_millis(249));
        ctl.send(Command::ConfigChanged(Config {
            theme: gram_core::SurfaceTheme::Graphite,
            ..labs()
        }));
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.last(), preview);
        assert_eq!(ctl.adapter.replace_count(), 0);
        ctl.clock.advance(Duration::from_millis(1));
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.adapter.replace_count(), 1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
    session(field(TEXT), each_second([first()]), |ctl| {
        open_peek(ctl);
        ctl.send(Command::ConfigChanged(Config {
            theme: gram_core::SurfaceTheme::Ember,
            ..Config::default()
        }));
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
}

#[test]
fn changing_fix_mode_stops_pending_edits_and_keeps_undo_for_finished_parts() {
    for written in [false, true] {
        session(field(TEXT), each_second([first(), second()]), |ctl| {
            ctl.trigger(Trigger::Fix);
            if written {
                ctl.next_part();
            }
            ctl.send(Command::ConfigChanged(Config {
                instant_spelling_only_fix: true,
                ..Config::default()
            }));
            ctl.next_part();
            assert_eq!(ctl.adapter.replace_count(), usize::from(written));
            if written {
                ctl.press(CaughtKey::Undo);
            }
            assert_eq!(ctl.text(), TEXT);
        });
    }
}

#[test]
fn peek_dismisses_quietly_and_releases_keys_without_writing() {
    for case in [
        "type",
        "escape",
        "focus",
        "silent focus",
        "selection",
        "block",
        "disable",
        "instant",
        "timeout",
    ] {
        session(field(TEXT), each_second([first()]), |ctl| {
            open_peek(ctl);
            match case {
                "type" => ctl.adapter.set_field_text("writing more"),
                "escape" => ctl.press(CaughtKey::Escape),
                "focus" => ctl.adapter.set_focused_field(None),
                "silent focus" => {
                    ctl.adapter.lose_focus_without_event();
                    ctl.next_part();
                }
                "selection" => {
                    ctl.adapter.set_field_selection(Some(1..5));
                    ctl.trigger(Trigger::Fix);
                }
                "block" => {
                    let mut config = labs();
                    config.blocklist.insert("fake-editor".into());
                    ctl.send(Command::ConfigChanged(config));
                }
                "disable" => ctl.send(Command::ConfigChanged(Config::default())),
                "instant" => ctl.send(Command::ConfigChanged(Config {
                    instant_spelling_only_fix: true,
                    ..labs()
                })),
                "timeout" => ctl.clock.advance(Duration::from_secs(61)),
                _ => unreachable!(),
            }
            (ctl.settle)();
            assert_eq!(ctl.last(), SurfaceState::Idle, "{case}");
            assert_eq!(ctl.adapter.replace_count(), 0, "{case}");
            assert!(!ctl.adapter.press_key(CaughtKey::Escape));
        });
    }
}

#[test]
fn peek_never_reads_passwords_or_blocklisted_apps() {
    for password in [true, false] {
        let mut target = field(TEXT);
        target.is_password = password;
        if !password {
            target.app.id = "keepassxc".into();
        }
        session(target, each_second([first()]), |ctl| {
            ctl.send(Command::ConfigChanged(labs()));
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            assert_eq!(ctl.adapter.read_count(), 0);
            assert!(ctl.corrector.requests().is_empty());
            assert_eq!(ctl.adapter.replace_count(), 0);
        });
    }
}

#[test]
fn peek_never_offers_a_clipped_batch() {
    let mut unplaced = field(TEXT);
    unplaced.geometry = None;
    for (target, part) in [
        (unplaced, first()),
        (
            field(TEXT),
            Ok(vec![Correction::new(0..TEXT.len(), "short")]),
        ),
        (
            field(TEXT),
            Ok((0..25).map(|i| Correction::new(i..i + 1, "X")).collect()),
        ),
    ] {
        session(target, each_second([part]), |ctl| {
            ctl.send(Command::ConfigChanged(labs()));
            ctl.trigger(Trigger::Fix);
            ctl.next_part();
            assert!(ctl.label().contains("Review"));
            assert_eq!(ctl.adapter.replace_count(), 0);
            assert!(!ctl.adapter.press_key(CaughtKey::Escape));
        });
    }
}

#[test]
fn peek_honors_the_selection_and_review_can_replace_it() {
    let mut target = field(TEXT);
    target.selection = Some(13..TEXT.len());
    let part = Ok(vec![
        Correction::new(3..7, "doesn't"),
        Correction::new(19..22, "were"),
    ]);
    session(target, each_second([part]), |ctl| {
        open_peek(ctl);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "We was late. He doesn't mind. They were tired.");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
    session(field(TEXT), each_second([first()]), |ctl| {
        open_peek(ctl);
        ctl.trigger(Trigger::Review);
        ctl.next_part();
        assert_eq!(ctl.card().index, 0);
        assert_eq!(ctl.adapter.replace_count(), 0);
        ctl.answer(CaughtKey::Enter);
        assert_eq!(ctl.adapter.replace_count(), 1);
    });
}

#[test]
fn peek_drops_a_cold_check_when_the_writer_keeps_typing() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.send(Command::ConfigChanged(labs()));
        ctl.trigger(Trigger::Fix);
        ctl.next_part();
        ctl.adapter.set_field_text("new input");
        ctl.next_part();
        assert_eq!(ctl.text(), "new input");
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(ctl.corrector.requests()[0].cancelled);
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
}

#[test]
fn peek_snapshot_guard_catches_typing_during_the_write() {
    session(field(TEXT), each_second([first()]), |ctl| {
        open_peek(ctl);
        let release = ctl.adapter.hold_next_replace();
        ctl.trigger(Trigger::Fix);
        ctl.adapter.set_field_text("keep this edit");
        release.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.text(), "keep this edit");
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn peek_with_no_key_capture_still_dismisses_on_text_and_does_not_offer_escape() {
    let mut target = field(TEXT);
    target.can_catch_keys = false;
    session(target, each_second([first()]), |ctl| {
        open_peek(ctl);
        assert!(
            ctl.last()
                .capsule_label()
                .unwrap()
                .contains("type to dismiss")
        );
        assert!(ctl.adapter.key_lease().is_none());
        ctl.send(Command::Invalidated(gram_core::Invalidation::Text));
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
}

#[test]
fn peek_only_offers_the_unprotected_part_of_a_selection() {
    let mut target = field("only teh mesage@example.test");
    target.selection = Some(5..15);
    let proposals = Ok(vec![
        Correction::new(0..3, "the"),
        Correction::new(4..10, "message"),
    ]);
    session(target, each_second([proposals]), |ctl| {
        open_peek(ctl);
        assert_eq!(ctl.label(), "1 to fix");
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "only the mesage@example.test");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "only teh mesage@example.test");
    });
}

#[test]
fn peek_does_not_change_review_from_idle() {
    session(field(TEXT), each_second([first(), second()]), |ctl| {
        ctl.send(Command::ConfigChanged(labs()));
        ctl.trigger(Trigger::Review);
        ctl.next_part();
        ctl.answer(CaughtKey::Enter);
        assert_eq!(ctl.text(), "We were late. He dont mind. They was tired.");
        ctl.next_part();
        ctl.answer(CaughtKey::ShiftEnter);
        assert_eq!(ctl.label(), "1 fixed · 1 skipped");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

fn card_labs() -> Config {
    Config {
        click_to_revert: true,
        pre_checked_checklist: true,
        ..Config::default()
    }
}

impl Ctl<'_> {
    fn draw_changes(&mut self) -> gram_core::SurfaceFrame {
        let frame = match self.last() {
            SurfaceState::Peek { frame, .. } => frame,
            SurfaceState::Applied {
                card: Some(card), ..
            } => card.revert.unwrap(),
            state => panic!("missing change card: {state:?}"),
        };
        self.send(Command::SurfaceDrawn(frame));
        frame
    }

    fn click_change(&mut self, row: usize) {
        let frame = self.draw_changes();
        self.send(Command::ChangeRow { frame, row });
    }

    fn start_card(&mut self, checklist: bool) {
        self.send(Command::ConfigChanged(Config {
            pre_checked_checklist: checklist,
            ..card_labs()
        }));
        self.trigger(Trigger::Fix);
        self.next_part();
    }
}

fn batch() -> Vec<TimedPart> {
    each_second([Ok([first(), second(), third()]
        .into_iter()
        .flat_map(Result::unwrap)
        .collect())])
}

#[test]
fn checklist_only_writes_the_checked_rows_once_after_the_new_frame_is_drawn() {
    session(field(TEXT), batch(), |ctl| {
        ctl.start_card(true);
        let SurfaceState::Peek { frame, checked, .. } = ctl.last() else {
            panic!()
        };
        assert_eq!(checked.unwrap(), [true; 3]);
        ctl.send(Command::ChangeRow { frame, row: 1 });
        assert_eq!(ctl.label(), "3 to fix");
        ctl.click_change(1);
        ctl.send(Command::ChangeRow { frame, row: 1 });
        assert_eq!(ctl.label(), "2 to fix");
        ctl.click_change(0);
        ctl.click_change(0);
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.adapter.replace_count(), 0);
        ctl.draw_changes();
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert_eq!(ctl.text(), "We were late. He dont mind. They were tired.");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.adapter.replace_count(), 2);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn checklist_with_no_selection_or_stale_input_never_writes() {
    for case in ["none", "text", "focus", "selection", "disabled"] {
        session(field(TEXT), batch(), |ctl| {
            ctl.start_card(true);
            ctl.click_change(0);
            if case == "none" {
                ctl.click_change(1);
                ctl.click_change(2);
            }
            ctl.draw_changes();
            ctl.next_part();
            match case {
                "text" | "focus" => {
                    let resume = ctl.adapter.pause_next_read();
                    ctl.trigger(Trigger::Fix);
                    if case == "text" {
                        ctl.adapter.set_field_text("new typing");
                    } else {
                        ctl.adapter.lose_focus_without_event();
                    }
                    resume.send(()).unwrap();
                    (ctl.settle)();
                }
                "selection" => ctl.adapter.set_field_selection(Some(1..4)),
                "disabled" => ctl.send(Command::ConfigChanged(labs())),
                _ => {}
            }
            if matches!(case, "none" | "selection") {
                ctl.trigger(Trigger::Fix);
            }
            assert_eq!(ctl.adapter.replace_count(), 0, "{case}");
            assert_eq!(ctl.last(), SurfaceState::Idle, "{case}");
        });
    }
}

#[test]
fn revert_one_then_another_rebases_the_remaining_batch_undo() {
    session(
        field(TEXT),
        each_second([first(), second(), third()]),
        |ctl| {
            ctl.start_card(false);
            ctl.next_part();
            ctl.next_part();
            assert_eq!(ctl.text(), FIXED);
            let SurfaceState::Applied {
                card: Some(card), ..
            } = ctl.last()
            else {
                panic!()
            };
            let frame = card.revert.unwrap();
            ctl.send(Command::ChangeRow { frame, row: 0 });
            assert_eq!(ctl.adapter.replace_count(), 3);
            ctl.clock.advance(SECOND * 5);
            ctl.click_change(0);
            assert_eq!(ctl.text(), "We was late. He doesn't mind. They were tired.");
            ctl.send(Command::ChangeRow { frame, row: 0 });
            assert_eq!(ctl.label(), "2 fixed");
            ctl.click_change(1);
            assert_eq!(ctl.text(), "We was late. He doesn't mind. They was tired.");
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), TEXT);
            assert_eq!(ctl.adapter.replace_count(), 6);
        },
    );
}

#[test]
fn revert_refuses_changed_text_focus_and_expired_or_disabled_cards() {
    for case in ["text", "focus", "expires", "slow read", "disable", "race"] {
        session(field(TEXT), batch(), |ctl| {
            ctl.start_card(false);
            let frame = ctl.draw_changes();
            let held = match case {
                "text" => {
                    ctl.adapter.set_field_text("new typing");
                    None
                }
                "focus" => {
                    ctl.adapter.lose_focus_without_event();
                    None
                }
                "expires" => {
                    ctl.clock.advance(SECOND * 7);
                    None
                }
                "disable" => {
                    ctl.send(Command::ConfigChanged(Config::default()));
                    None
                }
                "race" => Some(ctl.adapter.hold_next_replace()),
                _ => Some(ctl.adapter.pause_next_read()),
            };
            ctl.send(Command::ChangeRow { frame, row: 1 });
            if let Some(held) = held {
                if case == "race" {
                    ctl.adapter.set_field_text("new typing");
                } else {
                    ctl.clock.advance(SECOND * 7);
                }
                held.send(()).unwrap();
                (ctl.settle)();
            }
            assert_eq!(
                ctl.adapter.replace_count(),
                1 + usize::from(case == "race"),
                "{case}"
            );
            if matches!(case, "race" | "text") {
                assert_eq!(ctl.text(), "new typing");
            }
        });
    }
}

#[test]
fn reverting_does_not_restart_the_seven_second_window() {
    session(field(TEXT), batch(), |ctl| {
        ctl.start_card(false);
        ctl.clock.advance(SECOND * 6);
        ctl.click_change(1);
        let frame = ctl.draw_changes();
        ctl.clock.advance(SECOND);
        ctl.send(Command::ChangeRow { frame, row: 0 });
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.adapter.replace_count(), 2);
        assert_eq!(ctl.text(), "We were late. He dont mind. They were tired.");
    });
}

#[test]
fn checklist_and_revert_keep_linked_edits_together_and_release_the_last_undo() {
    let parts = each_second([Ok(vec![
        Correction::new(0..1, "an"),
        Correction::new(2..6, "apple"),
        Correction::new(6..6, "!"),
    ])]);
    session(field("a aple"), parts, |ctl| {
        ctl.start_card(true);
        assert_eq!(ctl.label(), "2 to fix");
        ctl.click_change(1);
        ctl.draw_changes();
        ctl.next_part();
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "an apple");
        ctl.click_change(0);
        assert_eq!(ctl.text(), "a aple");
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}

#[test]
fn reverting_a_deletion_in_a_selection_shifts_the_remaining_unicode_edits() {
    let text = "前: aßé?!";
    let mut target = field(text);
    target.selection = Some("前: ".len()..text.len());
    let parts = each_second([Ok(vec![
        Correction::new(0..1, ""),
        Correction::new(1..3, ""),
        Correction::new(5..5, "λ"),
    ])]);
    session(target, parts, |ctl| {
        ctl.start_card(false);
        assert_eq!(ctl.text(), "前: éλ?!");
        ctl.click_change(0);
        assert_eq!(ctl.text(), "前: aéλ?!");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), text);
    });
}

#[test]
fn clipped_snapshots_never_offer_interactive_rows() {
    let mut target = field(TEXT);
    target.read_limit = Some(12);
    session(target.clone(), each_second([first()]), |ctl| {
        ctl.start_card(true);
        assert!(matches!(
            ctl.last(),
            SurfaceState::Notice {
                notice: Notice::PartialCheck,
                ..
            }
        ));
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
    session(target, each_second([first()]), |ctl| {
        ctl.start_card(false);
        assert!(
            matches!(ctl.last(), SurfaceState::Applied { card: Some(card), .. } if card.revert.is_none())
        );
    });
}

#[test]
fn an_unconfirmed_revert_drops_the_batch_and_rejects_replayed_clicks() {
    session(field(TEXT), batch(), |ctl| {
        ctl.start_card(false);
        let frame = ctl.draw_changes();
        ctl.adapter
            .fail_next_replace_after(0, PlatformError::Changed);
        ctl.click_change(1);
        assert!(matches!(
            ctl.last(),
            SurfaceState::Notice {
                notice: Notice::UndoUnverified,
                ..
            }
        ));
        ctl.send(Command::ChangeRow { frame, row: 1 });
        assert_eq!(ctl.adapter.replace_count(), 2);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
    });
}
