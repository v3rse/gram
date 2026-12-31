//! Review at the core seam (GRAM-35): accept, skip and stop one Correction at a time.

use std::{
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{FutureExt, channel::mpsc};
use gram_core::platform::{FieldGeometry, PlatformError, ScreenRect};
use gram_core::testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter};
use gram_core::{
    CaughtKey, Chord, Clock, Command, Config, Core, Correction, CorrectionError, Corrector, Notice,
    Passage, ReviewAction, ReviewCard, ReviewMark, SurfaceError, SurfaceFrame, SurfaceState,
    Trigger, review_steps,
};

const SECOND: Duration = Duration::from_secs(1);

fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

/// A wide field with room for every surface.
fn field(text: &str) -> FakeField {
    let mut field = FakeField::new(text);
    let bounds = rect(40.0, 300.0, 900.0, 40.0);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: rect(0.0, 0.0, 1000.0, 600.0),
        work_area: rect(0.0, 0.0, 1000.0, 600.0),
    });
    field
}

/// Drives one core. Every action settles the run loop before it returns.
struct Ctl<'a> {
    commands: &'a mpsc::UnboundedSender<Command>,
    settle: &'a mut dyn FnMut(),
    adapter: FakePlatformAdapter,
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

    /// The shell draws the card now showing and reports it.
    fn draw(&mut self) {
        let frame = self.card().frame;
        self.send(Command::SurfaceDrawn(frame));
    }

    /// Press a key the way the add-on would: the app sees it unless gram caught it. An answer
    /// key comes after the user saw the card, so the card is drawn first.
    fn press(&mut self, key: CaughtKey) {
        if matches!(key, CaughtKey::Enter | CaughtKey::ShiftEnter)
            && matches!(self.last(), SurfaceState::Review { .. })
        {
            self.draw();
        }
        assert!(self.adapter.press_key(key), "{key:?} should be caught");
        (self.settle)();
    }

    fn advance(&mut self, time: Duration) {
        self.clock.advance(time);
        (self.settle)();
    }

    fn text(&self) -> String {
        self.adapter.field_text().unwrap()
    }

    fn last(&self) -> SurfaceState {
        self.surfaces.lock().unwrap().last().unwrap().clone()
    }

    fn card(&self) -> ReviewCard {
        match self.last() {
            SurfaceState::Review { card, .. } => card,
            other => panic!("expected Review, got {other:?}"),
        }
    }

    fn click(&mut self, action: ReviewAction) {
        let frame = self.card().frame;
        self.send(Command::ReviewAction { frame, action });
    }
}

fn session(
    field: FakeField,
    corrections: impl IntoIterator<Item = Correction>,
    script: impl FnOnce(&mut Ctl<'_>),
) -> Vec<SurfaceState> {
    let adapter = FakePlatformAdapter::new(field);
    session_on(adapter, corrections, script)
}

fn session_on(
    adapter: FakePlatformAdapter,
    corrections: impl IntoIterator<Item = Correction>,
    script: impl FnOnce(&mut Ctl<'_>),
) -> Vec<SurfaceState> {
    session_with_corrector(adapter, FakeCorrector::new(corrections), script)
}

fn session_with_corrector(
    adapter: FakePlatformAdapter,
    corrector: impl Corrector,
    script: impl FnOnce(&mut Ctl<'_>),
) -> Vec<SurfaceState> {
    let clock = FakeClock::default();
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    {
        let log = surfaces.clone();
        let mut run = pin!(core.run(inbox, move |surface| log.lock().unwrap().push(surface)));
        let mut settle = || assert!(run.as_mut().now_or_never().is_none());
        let mut ctl = Ctl {
            commands: &commands,
            settle: &mut settle,
            adapter,
            clock,
            surfaces: surfaces.clone(),
        };
        script(&mut ctl);
    }
    Arc::try_unwrap(surfaces).unwrap().into_inner().unwrap()
}

const TEXT: &str = "teh dog is runing and the cat sleeep";

fn three() -> [Correction; 3] {
    [
        Correction::new(0..3, "the"),
        Correction::new(11..17, "running"),
        Correction::new(30..36, "sleep"),
    ]
}

#[test]
fn review_shows_one_correction_at_a_time_and_changes_nothing_yet() {
    let surfaces = session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let card = ctl.card();
        assert_eq!((card.index, card.total), (0, 3));
        assert_eq!((card.from.as_str(), card.to.as_str()), ("teh", "the"));
        assert_eq!(
            card.marks,
            [
                ReviewMark::Pending,
                ReviewMark::Pending,
                ReviewMark::Pending
            ]
        );
        assert_eq!(ctl.last().label().as_deref(), Some("Review 1/3"));
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Review { .. }
        ]
    ));
}

#[test]
fn the_card_shows_a_line_of_context_around_the_change() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let context = ctl.card().context;
        assert_eq!(context.before, "");
        assert_eq!(context.after, " dog is runing and the cat s…");
        ctl.press(CaughtKey::ShiftEnter);
        let context = ctl.card().context;
        assert_eq!(context.before, "teh dog is ");
        assert_eq!(context.after, " and the cat sleeep");
    });
}

#[test]
fn context_stays_on_one_line() {
    session(
        field("teh\ndog\tis here"),
        [Correction::new(0..3, "the")],
        |ctl| {
            ctl.trigger(Trigger::Review);
            assert_eq!(ctl.card().context.after, " dog is here");
        },
    );
}

#[test]
fn the_card_hangs_from_the_capsule_and_lines_up_with_the_field() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let SurfaceState::Review { placement, card } = ctl.last() else {
            panic!("expected Review");
        };
        assert_eq!(
            card.rect.right(),
            940.0 - gram_core::ORB_RESERVE,
            "card shifts left by orb + halo reserve from field right edge"
        );
        assert_eq!(card.rect.width, 380.0);
        assert!(card.rect.height >= 80.0);
        // More room above the field (300 px) than below (260 px): the card opens upward.
        assert!(placement.card_slot.above);
        assert!(card.rect.bottom() <= placement.capsule.y);
        assert!(card.rect.y >= 0.0);
    });
}

#[test]
fn enter_accepts_the_correction_and_it_lands_at_once() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        let card = ctl.card();
        assert_eq!((card.index, card.from.as_str()), (1, "runing"));
        assert_eq!(
            card.marks,
            [
                ReviewMark::Accepted,
                ReviewMark::Pending,
                ReviewMark::Pending
            ]
        );
        assert_eq!(ctl.last().label().as_deref(), Some("Review 2/3"));
    });
}

#[test]
fn shift_enter_skips_without_touching_the_field() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::ShiftEnter);
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 0);
        let card = ctl.card();
        assert_eq!((card.index, card.from.as_str()), (1, "runing"));
        assert_eq!(
            card.marks,
            [
                ReviewMark::Skipped,
                ReviewMark::Pending,
                ReviewMark::Pending
            ]
        );
    });
}

#[test]
fn later_ranges_follow_earlier_ones_that_changed_the_text_length() {
    let corrections = [
        Correction::new(0..3, "there"),
        Correction::new(11..17, "run"),
        Correction::new(30..36, "sleeps and sleeps"),
    ];
    session(field(TEXT), corrections, |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.card().from, "sleeep");
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "there dog is run and the cat sleeps and sleeps");
    });
}

#[test]
fn every_accepted_correction_is_its_own_guarded_replace() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.adapter.replace_count(), 2);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleep");
    });
}

#[test]
fn the_final_card_lists_only_accepted_changes_and_counts_skipped() {
    let surfaces = session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("2 fixed · 1 skipped · Ctrl+Z undo")
        );
    });
    let Some(SurfaceState::Applied {
        changes,
        skipped,
        card: Some(card),
        ..
    }) = surfaces.last()
    else {
        panic!("expected the Apply card, got {:?}", surfaces.last());
    };
    assert_eq!(*skipped, 1);
    let pairs: Vec<_> = changes
        .iter()
        .map(|change| (change.before.as_str(), change.after.as_str()))
        .collect();
    assert_eq!(pairs, [("teh", "the"), ("sleeep", "sleep")]);
    assert_eq!(card.rows, 2);
}

#[test]
fn a_finished_review_uses_the_platform_undo_label() {
    let adapter = FakePlatformAdapter::new(field(TEXT));
    adapter.set_undo_label("Cmd+Z");
    session_on(adapter, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("2 fixed · 1 skipped · Cmd+Z undo")
        );
    });
}

#[test]
fn accepting_everything_reads_like_apply() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        for _ in 0..3 {
            ctl.press(CaughtKey::Enter);
        }
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("3 fixed · Ctrl+Z undo")
        );
        assert_eq!(ctl.text(), "the dog is running and the cat sleep");
    });
}

#[test]
fn skipping_everything_changes_nothing_and_says_so() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        for _ in 0..3 {
            ctl.press(CaughtKey::ShiftEnter);
        }
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("No changes · 3 skipped")
        );
        // Nothing to undo, and the keys are back with the app.
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        assert!(!ctl.adapter.press_key(CaughtKey::Enter));
    });
}

#[test]
fn esc_stops_review_and_keeps_what_was_accepted() {
    let surfaces = session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Escape);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        // No further changes, and every key goes back to the app.
        ctl.advance(10 * SECOND);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        for key in [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape] {
            assert!(!ctl.adapter.press_key(key));
        }
    });
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn ctrl_z_within_four_seconds_undoes_every_accepted_correction_in_one_step() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleep");

        ctl.advance(Duration::from_millis(3900));
        // Editors that accept one span keep their single replacement.
        ctl.adapter.limit_next_replace(1);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn undo_after_a_length_changing_review_restores_the_original_text() {
    let corrections = [
        Correction::new(0..3, "there"),
        Correction::new(11..17, "run"),
        Correction::new(30..36, "sleeps and sleeps"),
    ];
    session(field(TEXT), corrections, |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn review_undo_keeps_paragraph_breaks_and_inline_objects_out_of_the_edits() {
    for gap in [
        "\n\n",
        "\n\n\n",
        "\n\u{feff}\n\n",
        "\n\u{200b}\n\n",
        "\n\u{a0} \u{a0}\n",
        " \u{fffc} ",
    ] {
        for (middle, word) in [(CaughtKey::Enter, "these"), (CaughtKey::ShiftEnter, "teh")] {
            let passage = format!("runing teh{gap}sleeep");
            let original = format!("🐾 {passage} here!");
            let mut editor = field(&original);
            editor.block_editor = true;
            let start = "🐾 ".len();
            editor.selection = Some(start..start + passage.len());
            let end = passage.len();
            let edits = [
                Correction::new(0..6, "running"),
                Correction::new(7..10, "these"),
                Correction::new(end - 6..end, "sleep"),
                Correction::new(end..end, "."),
            ];
            session(editor, edits, |ctl| {
                ctl.trigger(Trigger::Review);
                for key in [CaughtKey::Enter, middle, CaughtKey::Enter, CaughtKey::Enter] {
                    ctl.press(key);
                }
                assert_eq!(ctl.text(), format!("🐾 running {word}{gap}sleep. here!"));
                ctl.adapter.set_field_selection(Some(0.."🐾".len()));
                let writes = ctl.adapter.replace_count();
                ctl.press(CaughtKey::Undo);
                assert_eq!(ctl.text(), original);
                assert_eq!(ctl.adapter.replace_count(), writes + 1);
                assert_eq!(ctl.last(), SurfaceState::Idle);
            });
        }
    }
}

#[test]
fn review_undo_restores_adjacent_deletions_in_order() {
    let mut editor = field("Hello,?! world.");
    editor.block_editor = true;
    let edits = [Correction::new(5..6, ""), Correction::new(6..7, "")];
    session(editor, edits, |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "Hello! world.");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "Hello,?! world.");
    });
}

fn reviewed_blocks(script: impl FnOnce(&mut Ctl<'_>)) {
    let mut editor = field("runing\n\nsleeep");
    editor.block_editor = true;
    let edits = [
        Correction::new(0..6, "running"),
        Correction::new(8..14, "sleep"),
    ];
    session(editor, edits, |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "running\n\nsleep");
        script(ctl);
    });
}

#[test]
fn review_undo_reports_an_interrupted_batch_once() {
    for unconfirmed in [false, true] {
        reviewed_blocks(|ctl| {
            if unconfirmed {
                ctl.adapter
                    .fail_next_replace_after(0, PlatformError::Changed);
            } else {
                ctl.adapter.limit_next_replace(1);
            }
            ctl.press(CaughtKey::Undo);
            if unconfirmed {
                assert_eq!(
                    ctl.last().label().as_deref(),
                    Some("Undo could not be verified.")
                );
            } else {
                assert_eq!(ctl.text(), "runing\n\nsleep");
                assert_eq!(ctl.last().label().as_deref(), Some("Undo partly applied."));
            }
            ctl.send(Command::CaughtKey(CaughtKey::Undo));
            assert_eq!(ctl.adapter.replace_count(), 3);
        });
    }
}

#[test]
fn review_undo_rechecks_the_original_editor_and_all_its_text() {
    for switch in [false, true] {
        reviewed_blocks(|ctl| {
            let resume = ctl.adapter.hold_next_replace();
            ctl.press(CaughtKey::Undo);
            if switch {
                ctl.adapter
                    .set_focused_field(Some(field("running\n\nsleep")));
            } else {
                ctl.adapter.set_field_text("running\nnew\nsleep");
            }
            let newer = ctl.text();
            resume.send(()).unwrap();
            (ctl.settle)();
            assert_eq!(ctl.text(), newer);
            assert_eq!(ctl.adapter.replace_count(), 3);
            if switch {
                // The queued focus event also clears feedback for the old field.
                assert_eq!(ctl.last(), SurfaceState::Idle);
            } else {
                assert_eq!(
                    ctl.last().label().as_deref(),
                    Some("Undo skipped. Text changed.")
                );
            }
        });
    }
}

#[test]
fn fix_and_review_preserve_the_apostrophe_across_a_missing_space() {
    let original = "We were staying.i’ve been here.";
    let mut passage = Passage::new(original.into(), Default::default());
    let request = passage.next_request().unwrap();
    let edits = passage
        .answer(&request, "We were staying. I've been here.")
        .unwrap();
    for trigger in [Trigger::Fix, Trigger::Review] {
        session(field(original), edits.clone(), |ctl| {
            ctl.trigger(trigger);
            if trigger == Trigger::Review {
                assert!(ctl.card().to.contains("I’ve"));
                ctl.press(CaughtKey::Enter);
            }
            assert_eq!(ctl.text(), "We were staying. I’ve been here.");
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), original);
        });
    }
}

#[test]
fn review_can_skip_the_capital_after_a_blank_block_in_a_selection() {
    check_selected_paragraphs(
        "The rain stopped.\n\u{feff}\ni’ve packed teh bags.",
        "The rain stopped.\n\nI've packed the bags.",
    );
    check_selected_paragraphs(
        "The train arrived.\n\u{200b}\n\n\u{feff}\ni’ve found teh platform.",
        "The train arrived.\n\nI've found the platform.",
    );
}

fn check_selected_paragraphs(selected: &str, answer: &str) {
    let prefix = "🙂 Keep this. ";
    let original = format!("{prefix}{selected} Keep this too.");
    let mut passage = Passage::new(selected.into(), Default::default());
    let first = passage.next_request().unwrap();
    assert!(passage.answer(&first, &first.input).unwrap().is_empty());
    let second = passage.next_request().unwrap();
    let edits = passage.answer(&second, answer).unwrap();
    for trigger in [Trigger::Fix, Trigger::Review] {
        let mut editor = field(&original);
        editor.selection = Some(prefix.len()..prefix.len() + selected.len());
        session(editor, edits.clone(), |ctl| {
            ctl.trigger(trigger);
            let mut expected = original.replace("teh", "the");
            if trigger == Trigger::Review {
                assert_eq!(ctl.card().from, "i’ve");
                assert_eq!(ctl.card().to, "I’ve");
                ctl.press(CaughtKey::ShiftEnter);
                assert_eq!(ctl.card().from, "teh");
                ctl.press(CaughtKey::Enter);
            } else {
                expected = expected.replace("i’ve", "I’ve");
            }
            assert_eq!(ctl.text(), expected);
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), original);
        });
    }
}

#[test]
fn a_shifted_word_split_is_one_choice_in_review_and_fix() {
    let original = "At the café 🥐 we chek howoftn shes bakng.";
    let answer = "At the café 🥐 we check how often she’s baking.";
    let independent = "At the café 🥐 we check howoftn shes bakng.";
    for protected in [false, true] {
        let dictionary = protected.then(|| "bakng".to_owned()).into_iter().collect();
        let mut passage = Passage::new(original.into(), Arc::new(dictionary));
        let request = passage.next_request().unwrap();
        let edits = passage.answer(&request, answer).unwrap();
        let expected = if protected { independent } else { answer };
        session(field(original), edits.clone(), |ctl| {
            ctl.trigger(Trigger::Fix);
            assert_eq!(ctl.text(), expected);
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), original);
        });
        session(field(original), edits.clone(), |ctl| {
            ctl.trigger(Trigger::Review);
            assert_eq!(ctl.card().total, if protected { 1 } else { 2 });
            ctl.press(CaughtKey::Enter);
            assert_eq!(ctl.text(), independent);
            if !protected {
                let card = ctl.card();
                assert_eq!(card.from, "howoftn shes bakng");
                assert_eq!(card.to, "how often she’s baking");
                ctl.press(CaughtKey::ShiftEnter);
                assert_eq!(ctl.text(), independent);
            }
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), original);
        });
        if !protected {
            session(field(original), edits, |ctl| {
                ctl.trigger(Trigger::Review);
                ctl.press(CaughtKey::ShiftEnter);
                ctl.press(CaughtKey::Enter);
                assert_eq!(ctl.text(), "At the café 🥐 we chek how often she’s baking.");
                assert_eq!(ctl.adapter.replace_count(), 1);
                ctl.press(CaughtKey::Undo);
                assert_eq!(ctl.text(), original);
            });
        }
    }
}

#[test]
fn review_keeps_a_split_and_a_merge_together_between_independent_fixes() {
    let original = "They gaev eachother note books yesterdy.";
    let answer = "They gave each other notebooks yesterday.";
    let mut passage = Passage::new(original.into(), Default::default());
    let request = passage.next_request().unwrap();
    let edits = passage.answer(&request, answer).unwrap();
    session(field(original), edits, |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().total, 3);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.card().from, "eachother note books");
        assert_eq!(ctl.card().to, "each other notebooks");
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "They gave eachother note books yesterday.");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), original);
    });
}

#[test]
fn undo_leaves_the_text_around_the_accepted_span_alone() {
    // The first and last Corrections are skipped; only the middle one is accepted.
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        assert_eq!(ctl.text(), "teh dog is running and the cat sleeep");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn undo_is_refused_when_the_text_changed_since() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        ctl.adapter.set_field_text("something else entirely");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "something else entirely");
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("Undo skipped. Text changed.")
        );
    });
}

#[test]
fn ctrl_z_goes_back_to_the_app_after_four_seconds() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::ShiftEnter);
        ctl.press(CaughtKey::Enter);
        ctl.advance(4 * SECOND);
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleep");
    });
}

#[test]
fn review_keys_are_enter_shift_enter_and_esc_only() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let (keys, _) = ctl.adapter.key_lease().expect("Review catches keys");
        assert_eq!(
            keys,
            [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape]
        );
        assert!(!ctl.adapter.press_key(CaughtKey::Tab));
        assert!(!ctl.adapter.press_key(CaughtKey::Undo));
        let keys = ctl.card().keys;
        assert_eq!(
            (
                keys.accept.as_str(),
                keys.skip.as_str(),
                keys.stop.as_deref()
            ),
            ("Enter", "Shift+Enter", Some("Esc"))
        );
    });
}

#[test]
fn caught_keys_carry_a_real_lease_that_each_step_renews() {
    session(field(TEXT), three(), |ctl| {
        let start = ctl.clock.now();
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let (_, deadline) = ctl.adapter.key_lease().unwrap();
        assert_eq!(deadline, Some(start + Duration::from_secs(60)));

        ctl.advance(50 * SECOND);
        ctl.press(CaughtKey::ShiftEnter);
        // The next card renews the lease once it is on screen.
        ctl.draw();
        let (_, deadline) = ctl.adapter.key_lease().unwrap();
        assert_eq!(deadline, Some(start + Duration::from_secs(110)));
    });
}

#[test]
fn review_ends_when_the_user_leaves_it_alone_past_the_lease() {
    let surfaces = session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.advance(59 * SECOND);
        assert!(matches!(ctl.last(), SurfaceState::Review { .. }));
        ctl.advance(SECOND);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert!(!ctl.adapter.press_key(CaughtKey::Enter));
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
    });
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn the_busy_orb_keeps_esc_on_a_lease_too() {
    use gram_core::testing::TimedCorrection;
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field(TEXT));
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: 5 * SECOND,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    commands
        .unbounded_send(Command::Trigger(Trigger::Review))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let (keys, deadline) = adapter.key_lease().expect("Esc is caught under the orb");
    assert_eq!(keys, [CaughtKey::Escape]);
    assert!(deadline.is_some());
}

#[test]
fn the_undo_cue_leaves_when_key_capture_cannot_be_restored() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        for _ in 0..3 {
            ctl.press(CaughtKey::Enter);
        }
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("3 fixed · Ctrl+Z undo")
        );

        ctl.adapter.set_can_catch_keys(false);
        ctl.adapter.drop_key_capture();
        ctl.advance(Duration::ZERO);

        assert_eq!(ctl.last().capsule_label().as_deref(), Some("3 fixed"));
        ctl.advance(4 * SECOND);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn the_undo_cue_returns_when_key_capture_is_restored() {
    let surfaces = session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        for _ in 0..3 {
            ctl.press(CaughtKey::Enter);
        }
        ctl.adapter.drop_key_capture();
        ctl.advance(Duration::ZERO);

        assert!(ctl.adapter.key_lease().is_some(), "caught again");
    });
    let cues: Vec<_> = surfaces
        .iter()
        .filter_map(|surface| match surface {
            SurfaceState::Applied { undo_key, .. } => Some(undo_key.is_some()),
            _ => None,
        })
        .collect();
    // Shown, held, lost, held again.
    assert_eq!(cues, [false, true, false, true]);
}

#[test]
fn without_key_catching_the_trigger_keys_accept_and_skip() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert!(ctl.adapter.key_lease().is_none(), "nothing to catch");
        let keys = ctl.card().keys;
        assert_eq!(
            (keys.accept.as_str(), keys.skip.as_str(), keys.stop),
            ("Super+.", "Super+Shift+.", None)
        );

        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(ctl.card().index, 1);

        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(ctl.card().index, 2);

        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleep");
        // gram holds no undo key here, so the capsule offers none.
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("2 fixed · 1 skipped")
        );
    });
}

#[test]
fn the_fallback_card_shows_the_keys_the_platform_reports() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    let adapter = FakePlatformAdapter::new(no_catch);
    adapter.set_bind_label(Trigger::Fix, "Super+,");
    adapter.set_bind_label(Trigger::Review, "Super+Shift+,");
    session_on(adapter, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let keys = ctl.card().keys;
        assert_eq!(
            (keys.accept.as_str(), keys.skip.as_str()),
            ("Super+,", "Super+Shift+,")
        );
    });
}

#[test]
fn the_fallback_card_shows_the_configured_keys_when_the_platform_reports_none() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        let mut config = Config::default();
        config
            .hotkeys
            .set(Trigger::Fix, Chord::parse("Super+Alt+G").unwrap());
        ctl.send(Command::ConfigChanged(config));
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().keys.accept, "Super+Alt+G");
        assert_eq!(ctl.card().keys.skip, "Super+Shift+.");
    });
}

#[test]
fn the_fallback_still_ends_by_itself_and_leaves_the_text_alone() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.advance(60 * SECOND);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.text(), TEXT);
    });
}

/// A Qt5 field: gram cannot catch keys there, so the shortcuts answer Review.
fn no_catch() -> FakePlatformAdapter {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    let adapter = FakePlatformAdapter::new(no_catch);
    adapter.set_bind_label(Trigger::Rewrite, "Super+Alt+.");
    adapter
}

/// The interval within which a second Rewrite press belongs to the one that closed Review.
const DOUBLE_PRESS: Duration = Duration::from_millis(500);

#[test]
fn without_key_catching_the_rewrite_shortcut_closes_review() {
    let adapter = no_catch();
    let surfaces = session_on(adapter, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().keys.stop.as_deref(), Some("Super+Alt+."));
        ctl.draw();
        ctl.trigger(Trigger::Fix);
        ctl.draw();
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.trigger(Trigger::Rewrite);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        // What was accepted stays, and nothing else changes.
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(ctl.adapter.replace_count(), 1);
    });
    // No Rewrite started from that press: nothing follows the close.
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn a_rewrite_shortcut_the_system_does_not_use_is_not_shown_on_close() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        // Configured, but not live: the platform reports no bind.
        let mut config = Config::default();
        config
            .hotkeys
            .set(Trigger::Rewrite, Chord::parse("Super+Alt+R").unwrap());
        ctl.send(Command::ConfigChanged(config));
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().keys.stop, None);
    });
}

#[test]
fn the_rewrite_shortcut_does_not_close_a_card_that_is_not_drawn() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let first = ctl.card().frame;
        ctl.trigger(Trigger::Rewrite);
        assert_eq!(ctl.card().frame, first, "the card stays, no Rewrite starts");

        ctl.draw();
        ctl.trigger(Trigger::Fix);
        // The next card is not on screen yet.
        let second = ctl.card().frame;
        ctl.trigger(Trigger::Rewrite);
        assert_eq!(ctl.card().frame, second);

        ctl.draw();
        ctl.trigger(Trigger::Rewrite);
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
    });
}

#[test]
fn a_rewrite_press_queued_during_a_write_does_not_close_the_next_card() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let resume = ctl.adapter.pause_next_replace_reply();
        ctl.trigger(Trigger::Fix);
        ctl.trigger(Trigger::Rewrite);
        resume.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.card().index, 1);
    });
}

#[test]
fn a_second_fast_rewrite_press_does_not_start_a_rewrite() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.trigger(Trigger::Rewrite);
        let closed = ctl.surfaces.lock().unwrap().len();

        // Each press of the run holds the next one off too.
        for _ in 0..3 {
            ctl.advance(DOUBLE_PRESS - Duration::from_millis(1));
            ctl.trigger(Trigger::Rewrite);
        }
        assert_eq!(ctl.surfaces.lock().unwrap().len(), closed);

        ctl.advance(DOUBLE_PRESS);
        ctl.trigger(Trigger::Rewrite);
        assert!(
            ctl.surfaces.lock().unwrap().len() > closed,
            "a later press is a Rewrite again"
        );
    });
}

#[test]
fn the_other_shortcuts_work_at_once_after_the_rewrite_shortcut_closed_review() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.trigger(Trigger::Rewrite);
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().index, 0);
    });
}

#[test]
fn another_shortcut_ends_the_hold_on_the_rewrite_shortcut() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.trigger(Trigger::Rewrite);
        // A new Review within the interval, then focus moves and Rewrite is pressed.
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let mut next = field(TEXT);
        next.can_catch_keys = false;
        ctl.adapter.set_focused_field(Some(next));
        let before = ctl.surfaces.lock().unwrap().len();
        ctl.trigger(Trigger::Rewrite);
        let after = ctl.surfaces.lock().unwrap()[before..].to_vec();
        assert!(after.len() > 1, "the Rewrite was held: {after:?}");
    });
}

#[test]
fn a_rewrite_press_at_the_lease_deadline_is_a_fresh_rewrite_not_an_answer() {
    let surfaces = session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.clock.advance(60 * SECOND);
        ctl.trigger(Trigger::Rewrite);
        assert_eq!(ctl.text(), TEXT);
    });
    // The old card is cleared for the new request, not closed by it.
    assert!(surfaces.contains(&SurfaceState::Busy { placement: None }));
    assert_ne!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn a_rewrite_queued_ahead_of_the_focus_event_does_not_close_the_old_card() {
    session_on(no_catch(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let mut next = field(TEXT);
        next.can_catch_keys = false;
        ctl.adapter.set_focused_field(Some(next));
        let before = ctl.surfaces.lock().unwrap().len();
        ctl.trigger(Trigger::Rewrite);
        let after = ctl.surfaces.lock().unwrap()[before..].to_vec();
        // The same rule as a Fix: the old card is gone, and the press is a new request.
        assert_eq!(after.first(), Some(&SurfaceState::Busy { placement: None }));
        assert!(!after.contains(&SurfaceState::Idle), "{after:?}");
    });
}

#[test]
fn where_keys_are_caught_the_rewrite_shortcut_still_starts_a_rewrite() {
    let adapter = FakePlatformAdapter::new(field(TEXT));
    adapter.set_bind_label(Trigger::Rewrite, "Super+Alt+.");
    let surfaces = session_on(adapter, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().keys.stop, None);
        ctl.draw();
        assert_eq!(ctl.card().keys.stop.as_deref(), Some("Esc"));
        ctl.trigger(Trigger::Rewrite);
        assert!(!matches!(ctl.last(), SurfaceState::Review { .. }));
    });
    assert!(surfaces.contains(&SurfaceState::Busy { placement: None }));
    assert_ne!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn a_new_trigger_key_still_starts_a_fix_where_keys_are_caught() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.trigger(Trigger::Fix);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("3 fixed · Ctrl+Z undo")
        );
        assert_eq!(ctl.text(), "the dog is running and the cat sleep");
    });
}

#[test]
fn review_pressed_again_starts_over_where_keys_are_caught() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.trigger(Trigger::Review);
        let card = ctl.card();
        assert_eq!((card.index, card.total), (0, 2));
        assert_eq!(
            card.from, "runing",
            "the accepted Correction is not offered again"
        );
    });
}

#[test]
fn accept_refuses_to_write_after_the_text_changed() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.adapter
            .set_field_text("teh dog is runing and the cat sleeep!");
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "teh dog is runing and the cat sleeep!");
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("Text changed. Press again.")
        );
        // The notice released the keys.
        assert!(!ctl.adapter.press_key(CaughtKey::Enter));
    });
}

#[test]
fn losing_focus_ends_review_without_further_changes() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.press(CaughtKey::Enter);
        ctl.adapter.set_focused_field(Some(field("other field")));
        ctl.advance(Duration::from_millis(1));
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.adapter.field_text().as_deref(), Some("other field"));
    });
}

#[test]
fn silent_focus_loss_dismisses_review_and_invalidates_its_drawn_card() {
    let mut fixture = field(TEXT);
    fixture.can_catch_keys = false;
    let mut moved = fixture.geometry.unwrap();
    moved.bounds.as_mut().unwrap().y += 50.0;
    moved.visible_bounds = moved.bounds;
    session(fixture, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.adapter.set_field_geometry(moved);
        ctl.advance(Duration::from_millis(100));
        assert!(matches!(ctl.last(), SurfaceState::Review { .. }));
        ctl.draw();
        let frame = ctl.card().frame;

        ctl.adapter.lose_focus_without_event();
        ctl.advance(Duration::from_millis(100));
        assert_eq!(ctl.last(), SurfaceState::Idle);

        ctl.adapter.set_focused_field(Some(field(TEXT)));
        ctl.send(Command::ReviewAction {
            frame,
            action: ReviewAction::Accept,
        });
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 0);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
}

#[test]
fn a_clean_field_says_nothing_to_fix() {
    session(field("all good here"), [], |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.last().label().as_deref(), Some("Nothing to fix"));
        assert!(ctl.adapter.key_lease().is_none());
    });
}

#[test]
fn review_covers_the_selection_when_there_is_one() {
    let mut selected = field("teh start, then runing here");
    selected.selection = Some(11..27);
    // Offsets are relative to the selected passage "then runing here".
    session(selected, [Correction::new(5..11, "running")], |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.card().total, 1);
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "teh start, then running here");
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "teh start, then runing here");
    });
}

#[test]
fn narrow_card_opens_without_orb_through_command() {
    let mut f = field(TEXT);
    let area = rect(0.0, 0.0, 900.0, 600.0);
    let bounds = rect(0.0, 100.0, 200.0, 24.0);
    f.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: area,
        work_area: area,
    });
    session(f, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert!(
            matches!(ctl.last(), SurfaceState::Review { placement, .. } if placement.orb.is_none())
        );
    });
}

#[test]
fn review_opens_by_a_thin_anchor_near_the_left_edge() {
    let display = rect(0.0, 25.0, 1680.0, 1000.0);
    for (x, has_bounds) in [(627.0, true), (627.0, false), (114.0, true), (114.0, false)] {
        let line = rect(x, 150.0, 1.0, 18.0);
        let mut f = field(TEXT);
        f.geometry = Some(FieldGeometry {
            bounds: has_bounds.then_some(line),
            visible_bounds: Some(line),
            caret: (!has_bounds).then_some(line),
            window: display,
            work_area: display,
        });
        session(f, three(), |ctl| {
            ctl.trigger(Trigger::Review);
            let card = ctl.card();
            assert!(card.rect.width >= 188.0);
            assert_eq!(card.rect.intersection(display), Some(card.rect));
            assert!(card.rect.y >= line.bottom());
            if x == 627.0 {
                assert_eq!(card.rect.width, 380.0);
            }
            ctl.draw();
            ctl.click(ReviewAction::Skip);
            assert_eq!(ctl.card().index, 1);
            assert_eq!(ctl.adapter.replace_count(), 0);
            ctl.draw();
            ctl.click(ReviewAction::Accept);
            assert_eq!(ctl.adapter.replace_count(), 1);
            assert_eq!(ctl.text(), "teh dog is running and the cat sleeep");
        });
    }
}

#[test]
fn review_fits_an_offset_work_area_and_keeps_keys_when_it_cannot_fit() {
    let window = rect(-250.0, -180.0, 250.0, 600.0);
    let line = rect(-216.0, 360.0, 1.0, 18.0);
    for (width, bounds, fits) in [
        (188.0, line, true),
        (187.0, line, false),
        (188.0, rect(-216.0, window.y, 1.0, window.height), false),
    ] {
        let work_area = ScreenRect { width, ..window };
        let mut f = field(TEXT);
        f.geometry = Some(FieldGeometry {
            bounds: Some(bounds),
            visible_bounds: Some(bounds),
            caret: None,
            window,
            work_area,
        });
        session(f, three(), |ctl| {
            ctl.trigger(Trigger::Review);
            if fits {
                let card = ctl.card();
                assert_eq!(card.rect.width, width);
                assert_eq!(card.rect.intersection(work_area), Some(card.rect));
                assert!(card.rect.bottom() <= line.y);
            } else {
                assert_eq!(
                    ctl.last().label().as_deref(),
                    Some("No room for the Review card")
                );
                assert!(ctl.adapter.key_lease().is_none());
            }
            assert_eq!(ctl.adapter.replace_count(), 0);
        });
    }
}

#[test]
fn a_field_with_no_room_for_the_card_gets_a_notice_and_keeps_its_keys() {
    let mut cramped = field(TEXT);
    let tight = rect(0.0, 0.0, 400.0, 70.0);
    cramped.geometry = Some(FieldGeometry {
        bounds: Some(rect(10.0, 30.0, 380.0, 20.0)),
        visible_bounds: Some(rect(10.0, 30.0, 380.0, 20.0)),
        caret: None,
        window: tight,
        work_area: tight,
    });
    session(cramped, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("No room for the Review card")
        );
        assert!(ctl.adapter.key_lease().is_none());
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn an_unplaced_field_gets_a_notice_and_keeps_its_keys() {
    session(FakeField::new(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert!(matches!(
            ctl.last(),
            SurfaceState::Notice {
                notice: Notice::NoReviewCard,
                ..
            }
        ));
        assert!(ctl.adapter.key_lease().is_none());
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn a_blocked_app_shows_off_in_and_nothing_is_read() {
    let mut blocked = field(TEXT);
    blocked.app.id = "org.keepassxc.KeePassXC".into();
    blocked.app.name = "org.keepassxc.KeePassXC".into();
    let adapter = FakePlatformAdapter::new(blocked);
    session_on(adapter.clone(), three(), |ctl| {
        ctl.send(Command::ConfigChanged(Config::default()));
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.last().label().as_deref(), Some("off in KeePassXC"));
    });
    assert_eq!(adapter.read_count(), 0);
}

#[test]
fn a_password_field_is_never_read() {
    let mut password = field(TEXT);
    password.is_password = true;
    let adapter = FakePlatformAdapter::new(password);
    session_on(adapter.clone(), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        assert_eq!(ctl.last(), SurfaceState::Idle);
    });
    assert_eq!(adapter.read_count(), 0);
}

#[test]
fn a_correction_engine_failure_shows_an_error_and_changes_nothing() {
    use gram_core::testing::TimedCorrection;
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field(TEXT));
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::ZERO,
            result: Err(CorrectionError::Unavailable),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock);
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
        Some(SurfaceState::Error {
            error: SurfaceError::Correction(CorrectionError::Unavailable),
            ..
        })
    ));
    assert_eq!(adapter.field_text().as_deref(), Some(TEXT));
}

#[test]
fn overlapping_corrections_are_refused_as_invalid_output() {
    session(
        field(TEXT),
        [Correction::new(0..5, "the d"), Correction::new(3..8, "x")],
        |ctl| {
            ctl.trigger(Trigger::Review);
            assert!(matches!(
                ctl.last(),
                SurfaceState::Error {
                    error: SurfaceError::Correction(CorrectionError::InvalidOutput),
                    ..
                }
            ));
            assert_eq!(ctl.text(), TEXT);
        },
    );
}

#[test]
fn an_insertion_shows_nothing_as_the_old_text() {
    session(
        field("I went to store"),
        [Correction::new(10..10, "the ")],
        |ctl| {
            ctl.trigger(Trigger::Review);
            let card = ctl.card();
            assert_eq!((card.from.as_str(), card.to.as_str()), ("", "the "));
            ctl.press(CaughtKey::Enter);
            assert_eq!(ctl.text(), "I went to the store");
        },
    );
}

#[test]
fn the_card_never_prints_field_text_in_debug_output() {
    session(
        field("secret teh text"),
        [Correction::new(7..10, "the")],
        |ctl| {
            ctl.trigger(Trigger::Review);
            let shown = format!("{:?}", ctl.last());
            assert!(!shown.contains("secret"));
            assert!(!shown.contains("teh"));
        },
    );
}

// Corrections that depend on each other (ADR 0002, spec story 21). The findings from real
// engine output are in docs/review-dependencies.md; these pin the rule they led to.

fn steps(passage: &str, corrections: Vec<Correction>) -> Vec<(std::ops::Range<usize>, String)> {
    review_steps(passage, corrections)
        .unwrap()
        .into_iter()
        .map(|step| (step.range, step.replacement))
        .collect()
}

#[test]
fn an_article_and_the_word_after_it_form_one_step() {
    // "a aple" → "an apple" is two Corrections. Accepting only the spelling would leave "a apple".
    let passage = "I saw a aple today";
    let steps = steps(
        passage,
        vec![Correction::new(8..13, "apple"), Correction::new(6..7, "an")],
    );
    assert_eq!(steps, [(6..13, "an apple".to_owned())]);
}

#[test]
fn a_capital_article_links_the_same_way() {
    let steps = steps(
        "A olde frend",
        vec![Correction::new(0..1, "An"), Correction::new(2..6, "old")],
    );
    assert_eq!(steps, [(0..6, "An old".to_owned())]);
}

#[test]
fn only_the_word_right_after_the_article_joins_it() {
    let passage = "a aple and a banan";
    let steps = steps(
        passage,
        vec![
            Correction::new(0..1, "an"),
            Correction::new(2..6, "apple"),
            Correction::new(13..18, "banana"),
        ],
    );
    // The second "a" is already right, so "banana" has no article change to join.
    assert_eq!(
        steps,
        [(0..6, "an apple".to_owned()), (13..18, "banana".to_owned())]
    );
}

#[test]
fn an_article_change_alone_stays_alone() {
    let steps = steps(
        "a hour later and teh end",
        vec![Correction::new(0..1, "an"), Correction::new(20..23, "the")],
    );
    assert_eq!(steps, [(0..1, "an".to_owned()), (20..23, "the".to_owned())]);
}

#[test]
fn independent_neighbours_stay_separate() {
    let passage = "She go and buy it";
    let steps = steps(
        passage,
        vec![
            Correction::new(4..6, "goes"),
            Correction::new(11..14, "buys"),
        ],
    );
    assert_eq!(steps.len(), 2);
}

#[test]
fn a_correction_that_changes_nothing_is_not_a_step() {
    assert!(steps("same", vec![Correction::new(0..4, "same")]).is_empty());
}

#[test]
fn review_asks_once_about_an_article_and_its_word_and_writes_them_together() {
    let mut text = field("I saw a aple today and teh end");
    text.selection = None;
    let corrections = [
        Correction::new(6..7, "an"),
        Correction::new(8..12, "apple"),
        Correction::new(26..29, "the"),
    ];
    session(text, corrections, |ctl| {
        ctl.trigger(Trigger::Review);
        let card = ctl.card();
        assert_eq!(card.total, 2, "the pair is one step");
        assert_eq!(
            (card.from.as_str(), card.to.as_str()),
            ("a aple", "an apple")
        );
        assert_eq!(ctl.last().label().as_deref(), Some("Review 1/2"));

        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "I saw an apple today and teh end");
        assert_eq!(
            ctl.adapter.replace_count(),
            1,
            "one guarded replace for the pair"
        );
        ctl.press(CaughtKey::ShiftEnter);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("1 fixed · 1 skipped · Ctrl+Z undo")
        );
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), "I saw a aple today and teh end");
    });
}

#[test]
fn skipping_the_pair_leaves_both_words_as_they_were() {
    session(
        field("I saw a aple today"),
        [Correction::new(6..7, "an"), Correction::new(8..12, "apple")],
        |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.press(CaughtKey::ShiftEnter);
            assert_eq!(ctl.text(), "I saw a aple today");
            assert_eq!(ctl.adapter.replace_count(), 0);
        },
    );
}

#[test]
fn a_case_change_of_a_is_not_an_article_pair() {
    // "a → A" is not an a/an change, so the spelling fix after it stays its own step.
    let steps = steps(
        "a aple",
        vec![Correction::new(0..1, "A"), Correction::new(2..6, "apple")],
    );
    assert_eq!(steps, [(0..1, "A".to_owned()), (2..6, "apple".to_owned())]);
}

#[test]
fn an_article_does_not_join_a_deletion_next_to_it() {
    // "a, apple" → "an apple": dropping the comma is not a spelling Correction of the word.
    let steps = steps(
        "a, apple",
        vec![Correction::new(0..1, "an"), Correction::new(1..2, "")],
    );
    assert_eq!(steps, [(0..1, "an".to_owned()), (1..2, String::new())]);
}

#[test]
fn an_article_does_not_join_punctuation_or_a_non_word_replacement() {
    let steps = steps(
        "a aple",
        vec![Correction::new(0..1, "an"), Correction::new(2..6, "")],
    );
    assert_eq!(steps.len(), 2);
    let steps = self::steps(
        "a ,",
        vec![Correction::new(0..1, "an"), Correction::new(2..3, ".")],
    );
    assert_eq!(steps.len(), 2);
}

/// Runs a core and records the key lease the platform holds at the moment each surface is
/// emitted. The script's last argument names the frame of the card now showing.
fn leases_at_emit(
    field: FakeField,
    script: impl FnOnce(&FakePlatformAdapter, &mut dyn FnMut(Command), &dyn Fn() -> SurfaceFrame),
) -> Vec<(SurfaceState, Option<Vec<CaughtKey>>)> {
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(adapter.clone(), FakeCorrector::new(three()), clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let log = Arc::new(Mutex::new(Vec::new()));
    {
        let (seen, probe) = (log.clone(), adapter.clone());
        let mut run = pin!(core.run(inbox, move |surface| {
            let keys = probe.key_lease().map(|(keys, _)| keys);
            seen.lock().unwrap().push((surface, keys));
        }));
        let mut send = |command| {
            commands.unbounded_send(command).unwrap();
            assert!(run.as_mut().now_or_never().is_none());
        };
        let card_frame = || {
            log.lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|(surface, _): &(SurfaceState, _)| match surface {
                    SurfaceState::Review { card, .. } => Some(card.frame),
                    _ => None,
                })
                .expect("a card to draw")
        };
        script(&adapter, &mut send, &card_frame);
    }
    Arc::try_unwrap(log).unwrap().into_inner().unwrap()
}

#[test]
fn review_catches_enter_only_after_its_card_is_shown() {
    let log = leases_at_emit(field(TEXT), |adapter, send, frame| {
        send(Command::Trigger(Trigger::Review));
        // The card is up but not drawn: the app still gets Enter.
        assert!(!adapter.press_key(CaughtKey::Enter));
        send(Command::SurfaceDrawn(frame()));
        send(Command::CaughtKey(CaughtKey::Enter));
    });
    let cards: Vec<_> = log
        .iter()
        .filter(|(surface, _)| matches!(surface, SurfaceState::Review { .. }))
        .collect();
    assert_eq!(cards.len(), 3); // First draw, captured hints, then the next step.
    // The first card goes up before Enter is caught. The next step's card replaces the
    // one the user just answered, whose keys are still held.
    let keys = cards[0].1.as_deref().unwrap_or_default();
    assert!(
        !keys.contains(&CaughtKey::Enter),
        "Enter was caught before the card showed: {keys:?}"
    );
    let (_, keys) = log.last().unwrap();
    assert_eq!(
        keys.as_deref(),
        Some(&[CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape][..]),
        "the card's keys are caught once it shows"
    );
    // The orb's keys never include the answers.
    for (surface, keys) in &log {
        if matches!(surface, SurfaceState::Busy { .. }) {
            assert_eq!(
                keys.as_deref().unwrap_or(&[CaughtKey::Escape]),
                [CaughtKey::Escape]
            );
        }
    }
}

#[test]
fn a_trigger_ready_at_the_lease_deadline_does_not_answer_the_old_step() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    let surfaces = session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        // The 60 s timer and the trigger are both ready when the loop next runs.
        ctl.clock.advance(60 * SECOND);
        ctl.trigger(Trigger::Review);
        // Timer first: the old card is gone, so the trigger starts a new Review.
        assert_eq!(ctl.card().index, 0, "the old card was answered");
        assert_eq!(ctl.text(), TEXT);
    });
    // The dismissal clears the card; it is not an outcome for the Review that follows.
    assert!(surfaces.contains(&SurfaceState::Busy { placement: None }));
}

#[test]
fn a_fix_trigger_after_the_lease_is_a_fresh_fix_not_an_answer() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.clock.advance(60 * SECOND);
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.last().capsule_label().as_deref(), Some("3 fixed"));
        assert_eq!(ctl.text(), "the dog is running and the cat sleep");
    });
}

enum Act {
    Send(Command),
    Advance(Duration),
}

/// A core whose Corrections arrive 5 s after each request. The script gets the platform
/// and an `act` that settles the run loop.
fn slow_review(
    first: FakeField,
    script: impl FnOnce(&FakePlatformAdapter, &mut dyn FnMut(Act)),
) -> Vec<SurfaceState> {
    use gram_core::testing::TimedCorrection;
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(first);
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        three()
            .into_iter()
            .enumerate()
            .map(|(index, correction)| TimedCorrection {
                after: if index == 0 {
                    5 * SECOND
                } else {
                    Duration::ZERO
                },
                result: Ok(correction),
            }),
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let log = Arc::new(Mutex::new(Vec::new()));
    {
        let seen = log.clone();
        let mut run = pin!(core.run(inbox, move |surface| seen.lock().unwrap().push(surface)));
        let mut act = |act| {
            match act {
                Act::Send(command) => commands.unbounded_send(command).unwrap(),
                Act::Advance(time) => clock.advance(time),
            }
            assert!(run.as_mut().now_or_never().is_none());
        };
        script(&adapter, &mut act);
    }
    Arc::try_unwrap(log).unwrap().into_inner().unwrap()
}

#[test]
fn focus_moving_during_the_check_leaves_no_card_for_the_old_field() {
    let mut old = field(TEXT);
    old.can_catch_keys = false;
    let surfaces = slow_review(old, |adapter, act| {
        act(Act::Send(Command::Trigger(Trigger::Review)));
        adapter.set_focused_field(Some(field(TEXT)));
        act(Act::Advance(5 * SECOND));
        // The next Fix belongs to the new field, not to a stale card.
        act(Act::Send(Command::Trigger(Trigger::Fix)));
        act(Act::Advance(5 * SECOND));
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("the dog is running and the cat sleep")
        );
    });
    assert!(
        !surfaces
            .iter()
            .any(|surface| matches!(surface, SurfaceState::Review { .. })),
        "a card opened for the old field: {surfaces:?}"
    );
    assert!(surfaces.contains(&SurfaceState::Idle));
}

#[test]
fn losing_the_field_during_the_check_ends_review_quietly() {
    let surfaces = slow_review(field(TEXT), |adapter, act| {
        act(Act::Send(Command::Trigger(Trigger::Review)));
        adapter.set_focused_field(None);
        act(Act::Advance(5 * SECOND));
    });
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
    assert!(
        !surfaces
            .iter()
            .any(|surface| matches!(surface, SurfaceState::Review { .. }))
    );
}

#[test]
fn a_focus_event_from_another_object_does_not_cancel_the_check() {
    let surfaces = slow_review(field(TEXT), |adapter, act| {
        act(Act::Send(Command::Trigger(Trigger::Review)));
        adapter.signal_focus_change();
        act(Act::Advance(5 * SECOND));
    });
    assert!(matches!(surfaces.last(), Some(SurfaceState::Review { .. })));
}

/// A waiting `gram trigger fix` takes the first Idle it sees as "Cannot access this field".
/// The Idle that dismisses an old card must not come after that Fix has started.
#[test]
fn a_fix_at_the_lease_deadline_is_not_answered_by_the_old_cards_dismissal() {
    for catches_keys in [true, false] {
        let mut field = field(TEXT);
        field.can_catch_keys = catches_keys;
        session(field, three(), |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.clock.advance(60 * SECOND);
            let before = ctl.surfaces.lock().unwrap().len();
            ctl.trigger(Trigger::Fix);
            let after = ctl.surfaces.lock().unwrap()[before..].to_vec();
            assert!(
                !after.contains(&SurfaceState::Idle),
                "catches_keys={catches_keys}: {after:?}"
            );
            assert_eq!(after.first(), Some(&SurfaceState::Busy { placement: None }));
            assert_eq!(
                ctl.last().capsule_label().as_deref(),
                Some(if catches_keys {
                    "3 fixed · Ctrl+Z undo"
                } else {
                    "3 fixed"
                })
            );
        });
    }
}

#[test]
fn enter_goes_to_the_app_until_the_shell_has_drawn_the_card() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let card = ctl.card();
        // Only the busy orb's Esc is held while the card is queued.
        let (keys, _) = ctl.adapter.key_lease().expect("Esc under the orb");
        assert_eq!(keys, [CaughtKey::Escape]);
        assert!(!ctl.adapter.press_key(CaughtKey::Enter));
        assert!(!ctl.adapter.press_key(CaughtKey::ShiftEnter));
        // A report for some other card arms nothing.
        ctl.send(Command::SurfaceDrawn(SurfaceFrame::new()));
        assert!(!ctl.adapter.press_key(CaughtKey::Enter));

        ctl.send(Command::SurfaceDrawn(card.frame));
        let (keys, _) = ctl.adapter.key_lease().unwrap();
        assert_eq!(
            keys,
            [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape]
        );
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
    });
}

#[test]
fn the_next_card_waits_for_its_own_draw_before_enter_answers_it() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let first = ctl.card().frame;
        ctl.draw();
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.card().index, 1);
        // The first card's keys are still held, but the second card is not drawn yet.
        assert!(ctl.adapter.press_key(CaughtKey::Enter));
        (ctl.settle)();
        assert_eq!(ctl.card().index, 1, "answered a card that was not drawn");
        ctl.send(Command::SurfaceDrawn(first));
        assert!(ctl.adapter.press_key(CaughtKey::Enter));
        (ctl.settle)();
        assert_eq!(ctl.card().index, 1, "a draw of the old card answered");

        ctl.draw();
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.card().index, 2);
    });
}

#[test]
fn focus_moving_during_the_key_check_leaves_no_fallback_card() {
    let adapter = FakePlatformAdapter::new(field(TEXT));
    let resume = adapter.pause_next_can_catch_keys();
    let surfaces = session_on(adapter, three(), |ctl| {
        // The core is waiting on the key check when focus moves.
        ctl.trigger(Trigger::Review);
        ctl.adapter.set_focused_field(Some(field(TEXT)));
        resume.send(()).unwrap();
        (ctl.settle)();
        assert_eq!(ctl.last(), SurfaceState::Idle);
        // The next Fix belongs to the new field, not to a card for the old one.
        ctl.trigger(Trigger::Fix);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("3 fixed · Ctrl+Z undo")
        );
        assert_eq!(ctl.text(), "the dog is running and the cat sleep");
    });
    assert!(
        !surfaces
            .iter()
            .any(|surface| matches!(surface, SurfaceState::Review { .. })),
        "a card opened for the old field: {surfaces:?}"
    );
}

#[test]
fn a_fix_queued_ahead_of_the_focus_event_does_not_answer_the_old_card() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        // Focus has moved, but its event is behind the trigger in the queue.
        let mut next = field(TEXT);
        next.can_catch_keys = false;
        ctl.adapter.set_focused_field(Some(next));
        let before = ctl.surfaces.lock().unwrap().len();
        ctl.trigger(Trigger::Fix);
        let after = ctl.surfaces.lock().unwrap()[before..].to_vec();
        assert!(!after.contains(&SurfaceState::Idle), "{after:?}");
        assert_eq!(ctl.last().capsule_label().as_deref(), Some("3 fixed"));
        assert_eq!(ctl.text(), "the dog is running and the cat sleep");
    });
}

#[test]
fn an_unrelated_focus_event_does_not_cancel_the_review_card_or_undo() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.adapter.signal_focus_change();
        (ctl.settle)();
        assert!(matches!(ctl.last(), SurfaceState::Review { .. }));

        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Enter);
        ctl.press(CaughtKey::Enter);
        assert!(matches!(ctl.last(), SurfaceState::Applied { .. }));

        ctl.adapter.signal_focus_change();
        (ctl.settle)();
        assert!(matches!(ctl.last(), SurfaceState::Applied { .. }));
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn key_capture_restart_re_arms_review_keys_when_available() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        let focus = ctl.adapter.pause_next_focus_reply();
        let capture = ctl.adapter.pause_next_catch_keys();
        ctl.adapter.drop_key_capture();
        (ctl.settle)();
        assert!(
            !ctl.card().keys.captured,
            "Return advertised during focus lookup"
        );
        drop(focus);
        (ctl.settle)();
        assert!(
            !ctl.card().keys.captured,
            "Return advertised before capture succeeded"
        );
        drop(capture);
        (ctl.settle)();
        assert!(ctl.card().keys.captured);
        let (keys, _) = ctl.adapter.key_lease().expect("Review keys re-armed");
        assert_eq!(
            keys,
            [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape]
        );
        ctl.press(CaughtKey::Enter);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
    });
}

#[test]
fn key_capture_exit_switches_an_open_review_card_to_fallback_keys() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.adapter.set_can_catch_keys(false);
        ctl.adapter.drop_key_capture();
        (ctl.settle)();
        assert!(ctl.adapter.key_lease().is_none());
        let keys = ctl.card().keys;
        assert_eq!(
            (keys.accept.as_str(), keys.skip.as_str(), keys.stop),
            ("Super+.", "Super+Shift+.", None)
        );
        ctl.trigger(Trigger::Fix);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
    });
}

#[test]
fn review_buttons_follow_the_same_path_as_keys_including_drawn_guard_and_summary() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        // Before SurfaceDrawn, button clicks do nothing.
        ctl.click(ReviewAction::Accept);
        ctl.click(ReviewAction::Skip);
        ctl.click(ReviewAction::Close);
        assert_eq!(ctl.card().index, 0);
        assert_eq!(ctl.text(), TEXT);

        // Once drawn, Accept writes via the guarded replace and Skip advances.
        ctl.draw();
        ctl.click(ReviewAction::Accept);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(ctl.adapter.replace_count(), 1);

        ctl.draw();
        ctl.click(ReviewAction::Skip);
        assert_eq!(ctl.card().index, 2);
        assert_eq!(ctl.adapter.replace_count(), 1);

        // Final step produces the Applied summary and arms Ctrl+Z undo.
        ctl.draw();
        ctl.click(ReviewAction::Accept);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleep");
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("2 fixed · 1 skipped · Ctrl+Z undo")
        );
        ctl.press(CaughtKey::Undo);
        assert_eq!(ctl.text(), TEXT);
    });
}

#[test]
fn review_close_button_ends_review_and_keeps_accepted_changes() {
    for catches_keys in [true, false] {
        let mut field = field(TEXT);
        field.can_catch_keys = catches_keys;
        session(field, three(), |ctl| {
            ctl.trigger(Trigger::Review);
            ctl.draw();
            ctl.click(ReviewAction::Accept);
            assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");

            ctl.draw();
            ctl.click(ReviewAction::Close);
            assert_eq!(ctl.last(), SurfaceState::Idle);
            assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
            assert!(ctl.adapter.key_lease().is_none());
        });
    }
}

#[test]
fn review_accept_button_refuses_to_write_when_text_changed_or_field_closed() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.adapter
            .set_field_text("teh dog is runing and the cat sleeep!");
        ctl.click(ReviewAction::Accept);
        assert_eq!(ctl.text(), "teh dog is runing and the cat sleeep!");
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("Text changed. Press again.")
        );
        assert!(ctl.adapter.key_lease().is_none());
    });

    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        ctl.draw();
        ctl.adapter.lose_focus_without_event();
        ctl.click(ReviewAction::Accept);
        assert_eq!(
            ctl.last().label().as_deref(),
            Some("Text changed. Press again.")
        );
        assert_eq!(ctl.adapter.replace_count(), 1);
        assert!(ctl.adapter.key_lease().is_none());
    });
}

#[test]
fn review_buttons_work_when_keys_cannot_be_caught_and_keep_trigger_shortcuts() {
    let mut no_catch = field(TEXT);
    no_catch.can_catch_keys = false;
    session(no_catch, three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let keys = ctl.card().keys;
        assert_eq!(
            (keys.accept.as_str(), keys.skip.as_str(), keys.stop),
            ("Super+.", "Super+Shift+.", None)
        );
        ctl.draw();
        ctl.click(ReviewAction::Accept);
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        ctl.draw();
        ctl.click(ReviewAction::Skip);
        ctl.draw();
        ctl.click(ReviewAction::Skip);
        assert_eq!(
            ctl.last().capsule_label().as_deref(),
            Some("1 fixed · 2 skipped")
        );
    });
}

#[test]
fn double_clicking_a_review_button_never_answers_the_next_card() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let first = ctl.card().frame;
        ctl.draw();
        // Two clicks on the first card arrive back-to-back with its frame identity.
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Accept,
        });
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Accept,
        });
        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(
            ctl.card().index,
            1,
            "double click must not skip/accept card 2"
        );

        // Even after card 2 is drawn, a stale click carrying card 1's identity is ignored.
        ctl.draw();
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Skip,
        });
        assert_eq!(ctl.card().index, 1);

        // A genuine click on card 2 still answers card 2.
        ctl.click(ReviewAction::Skip);
        assert_eq!(ctl.card().index, 2);
    });
}

#[test]
fn clicking_while_a_review_write_is_in_flight_does_not_answer_the_next_card() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let first = ctl.card().frame;
        ctl.draw();

        let resume = ctl.adapter.pause_next_replace_reply();
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Accept,
        });
        // Additional clicks queued while the guarded write is running carry card 1's frame
        // (or even a mismatched frame) and must not advance past card 2 once the write finishes.
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Accept,
        });
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Close,
        });
        resume.send(()).unwrap();
        (ctl.settle)();

        assert_eq!(ctl.text(), "the dog is runing and the cat sleeep");
        assert_eq!(ctl.card().index, 1);
    });
}

#[test]
fn review_button_click_at_or_after_lease_deadline_does_not_answer_card() {
    session(field(TEXT), three(), |ctl| {
        ctl.trigger(Trigger::Review);
        let first = ctl.card().frame;
        ctl.draw();
        ctl.clock.advance(60 * SECOND);
        ctl.send(Command::ReviewAction {
            frame: first,
            action: ReviewAction::Accept,
        });
        assert_eq!(ctl.last(), SurfaceState::Idle);
        assert_eq!(ctl.text(), TEXT);
        assert_eq!(ctl.adapter.replace_count(), 0);
    });
}

#[test]
fn fix_and_review_leave_cut_words_and_protected_fragments_alone() {
    for text in [
        "🙂 https://example.test/mesage",
        "🙂 mesage@example.test",
        "🙂 @jane.mesage",
        "🙂 `mesage`",
        "🙂 some_mesage",
        "🙂 mesage-suffix",
        "🙂 émesage",
        "🙂 mesage\u{301}",
        "🙂 mesage2",
    ] {
        for trigger in [Trigger::Fix, Trigger::Review] {
            let start = text.find("mesage").unwrap();
            let mut selected = field(text);
            selected.selection = Some(start..start + 6);
            session(selected, [Correction::new(0..6, "message")], |ctl| {
                ctl.send(Command::ConfigChanged(Config {
                    dictionary: ["mesage2".to_string()].into(),
                    ..Config::default()
                }));
                ctl.trigger(trigger);
                assert!(!matches!(ctl.last(), SurfaceState::Review { .. }), "{text}");
                assert_eq!(ctl.adapter.replace_count(), 0, "{text}");
                assert_eq!(ctl.text(), text);
            });
        }
    }
}

#[test]
fn fix_and_review_keep_a_typo_between_two_cut_spans_and_undo_it() {
    let text = "🙂 https://example.test/mesage and teh mesage@example.test";
    let selected_text = "mesage and teh mesage";
    let start = text.find(selected_text).unwrap();
    for trigger in [Trigger::Fix, Trigger::Review] {
        let mut selected = field(text);
        selected.selection = Some(start..start + selected_text.len());
        let edits = [
            Correction::new(0..6, "Message"),
            Correction::new(11..14, "the"),
            Correction::new(15..21, "message"),
        ];
        session(selected, edits, |ctl| {
            ctl.trigger(trigger);
            if matches!(trigger, Trigger::Review) {
                assert_eq!(ctl.card().from, "teh");
                ctl.press(CaughtKey::Enter);
            }
            assert_eq!(ctl.text(), text.replace("teh", "the"));
            ctl.press(CaughtKey::Undo);
            assert_eq!(ctl.text(), text);
        });
    }
}

#[test]
fn a_cut_word_holds_its_linked_article_and_boundary_insertion() {
    for trigger in [Trigger::Fix, Trigger::Review] {
        let text = "Pick a aple-scented candle.";
        let mut selected = field(text);
        selected.selection = Some(5..11);
        session(
            selected,
            [
                Correction::new(0..1, "an"),
                Correction::new(2..6, "apple"),
                Correction::new(6..6, "!"),
            ],
            |ctl| {
                ctl.trigger(trigger);
                assert!(!matches!(ctl.last(), SurfaceState::Review { .. }));
                assert_eq!(ctl.adapter.replace_count(), 0);
                assert_eq!(ctl.text(), text);
            },
        );
    }
}
