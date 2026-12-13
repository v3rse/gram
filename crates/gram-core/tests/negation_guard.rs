//! Guards against adding, removing, or swapping negations in automatic Corrections.

use std::{
    collections::HashSet,
    pin::pin,
    sync::{Arc, Mutex},
};

use futures::{FutureExt, TryStreamExt, channel::mpsc, executor::block_on};
use gram_core::platform::{FieldGeometry, ScreenRect};
use gram_core::testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter};
use gram_core::{
    CaughtKey, Command, Config, Core, Correction, CorrectionEngine, CorrectionError,
    CorrectionPipeline, Corrector, Pause, SurfaceState, Trigger, diff_llm_corrections,
};

fn apply(original: &str, edits: &[Correction]) -> String {
    let mut out = original.to_owned();
    for edit in edits.iter().rev() {
        out.replace_range(edit.range.clone(), &edit.replacement);
    }
    out
}

fn corrected(original: &str, model: &str) -> String {
    let edits = diff_llm_corrections(original, model, &HashSet::new())
        .unwrap_or_else(|error| panic!("{original:?} -> {model:?}: {error:?}"));
    apply(original, &edits)
}

#[track_caller]
fn assert_llm_unchanged(cases: &[(&str, &str)]) {
    for (original, model) in cases {
        match diff_llm_corrections(original, model, &HashSet::new()) {
            Ok(edits) => assert_eq!(
                apply(original, &edits),
                *original,
                "expected no applied change for {original:?} -> {model:?}, got {edits:?}"
            ),
            Err(CorrectionError::InvalidOutput) => {}
            Err(other) => panic!("unexpected error {other:?} for {original:?} -> {model:?}"),
        }
    }
}

#[track_caller]
fn assert_llm_accepted(cases: &[(&str, &str)]) {
    for (original, model) in cases {
        assert_eq!(
            corrected(original, model),
            *model,
            "expected safe fix to apply for {original:?} -> {model:?}"
        );
    }
}

#[test]
fn llm_refuses_adding_or_removing_not_while_keeping_adjacent_and_sentence_fixes() {
    // Primary failure from #173.
    assert_llm_unchanged(&[
        (
            "Please do not deploy this today.",
            "Please deploy this today.",
        ),
        (
            "Please do not deploy this today.",
            "Please do deploy this today.",
        ),
        (
            "Please deploy this today.",
            "Please do not deploy this today.",
        ),
        ("Please note this today.", "Please not this today."),
        ("Please do not note this.", "Please do note this."),
        ("I am not able to go.", "I am notable to go."),
        ("It is notable today.", "It is not able today."),
    ]);

    // Paired positive controls: typo next to `not`, safe fix elsewhere, and capitalization.
    assert_llm_accepted(&[
        (
            "Please do not deply this today.",
            "Please do not deploy this today.",
        ),
        ("not today.", "Not today."),
        ("Please note teh date.", "Please note the date."),
        ("I can not deploy today.", "I cannot deploy today."),
        ("I cannot deploy today.", "I can not deploy today."),
    ]);

    assert_eq!(
        corrected(
            "Please do not deploy this today, and check teh logs.",
            "Please deploy this today, and check the logs."
        ),
        "Please do not deploy this today, and check the logs."
    );
}

#[test]
fn llm_protects_contractions_across_apostrophe_variants_while_allowing_apostrophe_fixes() {
    assert_llm_unchanged(&[
        ("I don't deploy today.", "I do deploy today."),
        ("I don’t deploy today.", "I do deploy today."),
        ("I dont deploy today.", "I do deploy today."),
        ("I can't deploy today.", "I can deploy today."),
        ("I can’t deploy today.", "I can deploy today."),
        ("I cant deploy today.", "I can deploy today."),
        ("I won't deploy today.", "I will deploy today."),
        ("I wont deploy today.", "I will deploy today."),
        ("I wont to go today.", "I want to go today."),
        ("It isn't ready.", "It is ready."),
        ("It isnt ready.", "It is ready."),
        ("They aren't ready.", "They are ready."),
        ("They arent ready.", "They are ready."),
        ("It wasn't ready.", "It was ready."),
        ("It wasnt ready.", "It was ready."),
        ("They weren't ready.", "They were ready."),
        ("They werent ready.", "They were ready."),
        ("We didn't ship it.", "We did ship it."),
        ("We didnt ship it.", "We did ship it."),
        ("She doesn't know.", "She does know."),
        ("She doesnt know.", "She does know."),
        ("We haven't shipped.", "We have shipped."),
        ("We havent shipped.", "We have shipped."),
        ("She hasn't shipped.", "She has shipped."),
        ("She hasnt shipped.", "She has shipped."),
        ("We hadn't shipped.", "We had shipped."),
        ("We hadnt shipped.", "We had shipped."),
        ("We couldn't ship it.", "We could ship it."),
        ("We couldnt ship it.", "We could ship it."),
        ("We wouldn't ship it.", "We would ship it."),
        ("We wouldnt ship it.", "We would ship it."),
        ("We shouldn't ship it.", "We should ship it."),
        ("We shouldnt ship it.", "We should ship it."),
        ("We mustn't ship it.", "We must ship it."),
        ("We mustnt ship it.", "We must ship it."),
        ("We needn't worry.", "We need worry."),
        ("We neednt worry.", "We need worry."),
        ("It ain't ready.", "It is ready."),
        ("It aint ready.", "It is ready."),
        ("We shan't deploy.", "We shall deploy."),
        ("We shant deploy.", "We shall deploy."),
        ("We mightn't go.", "We might go."),
        ("We oughtn't go.", "We ought go."),
        ("We daren't go.", "We dare go."),
        // Adding negation where none existed.
        ("I do deploy today.", "I don't deploy today."),
        ("I can deploy today.", "I can't deploy today."),
        ("I can deploy today.", "I cant deploy today."),
        ("I will deploy today.", "I won't deploy today."),
        ("It is ready.", "It isn't ready."),
        ("We were ready.", "We weren't ready."),
    ]);

    // Paired positive controls: apostrophe restoration, curly/straight quotes, agreement.
    assert_llm_accepted(&[
        ("dont", "don't"),
        ("cant", "can't"),
        ("I dont know.", "I don't know."),
        ("I dont know.", "I don’t know."),
        ("I don´t know him.", "I don't know him."),
        ("I don‘t know him.", "I don't know him."),
        ("I donʼt know him.", "I don't know him."),
        ("I don t know him.", "I don't know him."),
        ("I don;t know him.", "I don't know him."),
        ("I cant wait.", "I can't wait."),
        ("I wont wait.", "I won't wait."),
        ("Dont deploy this.", "Don't deploy this."),
        ("Cant deploy this.", "Can't deploy this."),
        ("Wont deploy this.", "Won't deploy this."),
        ("She do'nt know.", "She don't know."),
        ("I ca'nt wait.", "I can't wait."),
        ("It isnt ready.", "It isn't ready."),
        ("They arent ready.", "They aren't ready."),
        ("We didnt ship.", "We didn't ship."),
        ("She doesnt care.", "She doesn't care."),
        ("She dont care.", "She doesn't care."),
        ("He don't know.", "He doesn't know."),
        ("We wasn't ready.", "We weren't ready."),
        ("I can't deploy.", "I cannot deploy."),
        ("I cannot deploy.", "I can't deploy."),
        ("I do nto agree with this.", "I do not agree with this."),
        ("I do ont agree with this.", "I do not agree with this."),
        ("I do nott agree with this.", "I do not agree with this."),
        ("I couldent see it.", "I couldn't see it."),
        ("I shouldent do it.", "I shouldn't do it."),
        ("It wasent ready.", "It wasn't ready."),
        ("I havnt finished.", "I haven't finished."),
        ("It dosent work.", "It doesn't work."),
        ("It doesent work.", "It doesn't work."),
        ("It dosnt work.", "It doesn't work."),
        ("I didint see it.", "I didn't see it."),
        ("I cannt go.", "I can't go."),
        ("I cnat go.", "I can't go."),
        ("I dotn know.", "I don't know."),
        ("I dnt know.", "I don't know."),
        ("I wasn ready.", "I wasn't ready."),
        ("I put it ont he table.", "I put it on the table."),
        ("He walked nto the room.", "He walked into the room."),
        ("The ghosts haunts me.", "The ghosts haunt me."),
        (
            "They were notching the wood.",
            "They were notching the woods.",
        ),
        (
            "She stepped hardily forward.",
            "She stepped hardily forwards.",
        ),
        ("I couldn't've done it.", "I could not have done it."),
        (
            "I think nobody's home today.",
            "I think nobody is home today.",
        ),
    ]);

    assert_llm_unchanged(&[
        (
            "I think nothing's broken today.",
            "I think something's broken today.",
        ),
        (
            "I think nobody's home today.",
            "I think somebody's home today.",
        ),
        ("I couldn't've done it.", "I could've done it."),
        ("I could've done it.", "I couldn't've done it."),
        ("I don´t know him.", "I do know him."),
        ("I don‘t know him.", "I do know him."),
        ("I donʼt know him.", "I do know him."),
        ("I don`t know him.", "I do know him."),
        ("I don t know him.", "I do know him."),
        ("I don;t know him.", "I do know him."),
        ("I do nto agree with this.", "I do agree with this."),
        ("I do ont agree with this.", "I do agree with this."),
        ("I do nott agree with this.", "I do agree with this."),
        ("I havnt finished.", "I have finished."),
        ("It dosent work.", "It does work."),
        ("It doesent work.", "It does work."),
        ("It dosnt work.", "It does work."),
        ("I didint see it.", "I did see it."),
        ("I cannt go.", "I can go."),
        ("I couldent see it.", "I could see it."),
        ("I shouldent do it.", "I should do it."),
        ("It wasent ready.", "It was ready."),
    ]);
}

#[test]
fn llm_protects_all_negation_words_while_allowing_matching_safe_edits() {
    assert_llm_unchanged(&[
        ("I cannot deploy.", "I can deploy."),
        ("I can deploy.", "I cannot deploy."),
        ("I canot deploy.", "I can deploy."),
        ("I never deploy on Fridays.", "I deploy on Fridays."),
        ("I never deploy on Fridays.", "I ever deploy on Fridays."),
        ("I never deploy on Fridays.", "I do not deploy on Fridays."),
        ("I ever deploy on Fridays.", "I never deploy on Fridays."),
        ("There is no time.", "There is time."),
        ("There is no time.", "There is any time."),
        ("There is any time.", "There is no time."),
        ("Neither Ada nor Bob came.", "Either Ada or Bob came."),
        ("She likes tea or coffee.", "She likes tea nor coffee."),
        ("She likes either plan.", "She likes neither plan."),
        ("None of them passed.", "One of them passed."),
        ("None of them passed.", "Some of them passed."),
        ("One of them passed.", "None of them passed."),
        ("Nothing changed today.", "Anything changed today."),
        ("Nothing changed today.", "Something changed today."),
        ("Nothing changed today.", "Nobody changed today."),
        ("Anything changed today.", "Nothing changed today."),
        ("Nobody called today.", "Anybody called today."),
        ("Somebody called today.", "Nobody called today."),
        ("Ship without tests.", "Ship with tests."),
        ("Ship with tests.", "Ship without tests."),
        ("It hardly works.", "It works."),
        ("It hardly works.", "It hard works."),
        ("It works hard.", "It works hardly."),
        ("I nver saw it.", "I saw it."),
        ("I came wihout a coat.", "I came with a coat."),
        ("I came with out a coat.", "I came with a coat."),
        ("I went nowhere today.", "I went somewhere today."),
        ("I went somewhere today.", "I went nowhere today."),
        ("I have nowhere to go.", "I have somewhere to go."),
        ("I went nowere today.", "I went somewhere today."),
        ("I haven't been to the haven.", "I have been to the haven."),
        ("The cannon fired.", "The cannot fired."),
    ]);

    assert_llm_accepted(&[
        ("I canot deploy.", "I cannot deploy."),
        ("I nevr deploy on Fridays.", "I never deploy on Fridays."),
        ("I nver saw it.", "I never saw it."),
        ("I nevar saw it.", "I never saw it."),
        ("I neever saw it.", "I never saw it."),
        ("I niver saw it.", "I never saw it."),
        ("I went nowere today.", "I went nowhere today."),
        ("noone was ready.", "no one was ready."),
        ("I know teh answer.", "I know the answer."),
        ("It is now ready.", "It is now ready."),
        ("I like niether option.", "I like neither option."),
        ("Neither Ada or Bob came.", "Neither Ada nor Bob came."),
        ("I saw nothign today.", "I saw nothing today."),
        ("I saw nobdy today.", "I saw nobody today."),
        ("Ship wihtout tests.", "Ship without tests."),
        ("I came wihout a coat.", "I came without a coat."),
        ("I came with out a coat.", "I came without a coat."),
        ("It is no where near ready.", "It is nowhere near ready."),
        ("We shipped never the less.", "We shipped nevertheless."),
        ("We shipped none the less.", "We shipped nonetheless."),
        ("It harldy works.", "It hardly works."),
        ("One of teh tests passed.", "One of the tests passed."),
        ("Ship with teh tests.", "Ship with the tests."),
        ("He was noting teh change.", "He was noting the change."),
    ]);
}

#[test]
fn llm_never_auto_fixes_double_negatives_or_cross_clause_negation_swaps() {
    assert_llm_unchanged(&[
        ("I don't have no money.", "I don't have any money."),
        ("I don't have no money.", "I have no money."),
        ("I never said nothing.", "I never said anything."),
        ("Nobody didn't call.", "Nobody called."),
        (
            "They can't do nothing without help.",
            "They can't do anything without help.",
        ),
        (
            "Please don't deploy, and do not restart.",
            "Please deploy, and do not restart.",
        ),
    ]);

    // Double negative stays untouched while a nearby spelling fix still applies.
    assert_eq!(
        corrected(
            "I don't have no mony today.",
            "I don't have any money today."
        ),
        "I don't have no money today."
    );

    // Moving a negation across clauses keeps total count equal at sentence level,
    // so both the deletion and insertion must be refused while the safe fix stays.
    assert_eq!(
        corrected(
            "Please do not deploy today, and ship teh fix.",
            "Please deploy today, and do not ship the fix."
        ),
        "Please do not deploy today, and ship the fix."
    );

    // Paired positive control: fixing contractions & typos inside a double negative.
    assert_llm_accepted(&[
        ("I dont have no mony today.", "I don't have no money today."),
        (
            "They cant do nothing wihtout help.",
            "They can't do nothing without help.",
        ),
    ]);

    // Refusing a negation edit must also drop dependent verb-form changes in the same clause
    // (including coordinated verbs), while keeping independent fixes and later subjects.
    assert_llm_unchanged(&[
        ("She don't never go home.", "She never goes home."),
        ("She don't ever go home.", "She never goes home."),
        ("She don't hardly know him.", "She hardly knows him."),
        (
            "She don't never cook or clean.",
            "She never cooks or cleans.",
        ),
        (
            "She don't never cook or really clean.",
            "She never cooks or really cleans.",
        ),
        (
            "She don't never go home and eat.",
            "She never goes home and eats.",
        ),
        ("He don't hardly eat or sleep.", "He hardly eats or sleeps."),
        (
            "They don't never helps or listens.",
            "They never help or listen.",
        ),
        ("He doesn't go home.", "He goes home."),
        ("He didn't go home.", "He went home."),
        ("She isn't running today.", "She runs today."),
        ("He can't swim well.", "He swims well."),
    ]);
    assert_eq!(
        corrected(
            "She don't never go home but he do.",
            "She never goes home but he does."
        ),
        "She don't never go home but he does."
    );
    assert_eq!(
        corrected(
            "I don't know nothing that happend.",
            "I don't know nothing that happened."
        ),
        "I don't know nothing that happened."
    );
    assert_eq!(
        corrected(
            "I don't have no idea what he want.",
            "I don't have no idea what he wants."
        ),
        "I don't have no idea what he wants."
    );
    assert_eq!(
        corrected(
            "She don't never go home, check teh mony.",
            "She never goes home, check the money."
        ),
        "She don't never go home, check the money."
    );
    assert_eq!(
        corrected(
            "She don't have no mony to spend today.",
            "She has no money to spend today."
        ),
        "She don't have no money to spend today."
    );
    assert_eq!(
        corrected(
            "She don't like writting, check teh mony.",
            "She likes writing, check the money."
        ),
        "She don't like writting, check the money."
    );
    assert_eq!(
        corrected(
            "She don't deply code, check teh logs.",
            "She deploys code, check the logs."
        ),
        "She don't deply code, check the logs."
    );
}

#[test]
fn fast_pipeline_refuses_negation_edits_and_preserves_safe_edits() {
    let text = "Please do not deply this today.";
    let not_span = text.find(" not").unwrap()..text.find(" not").unwrap() + 4;
    let deply_span = text.find("deply").unwrap()..text.find("deply").unwrap() + 5;

    let grammar = FakeCorrector::new(vec![
        Correction::new(not_span.clone(), ""),
        Correction::new(deply_span.clone(), "deploy"),
    ]);
    let pipeline = CorrectionPipeline::new(grammar, FakeCorrector::new([]));
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(edits, vec![Correction::new(deply_span, "deploy")]);
    assert_eq!(apply(text, &edits), "Please do not deploy this today.");
}

#[test]
fn fast_pipeline_blocks_partial_contraction_deletion_and_allows_apostrophe_fix() {
    // Partial-word deletion of `n't` inside `don't`.
    let text = "I don't deploy, and I cant wait.";
    let nt_start = text.find("n't").unwrap();
    let cant_start = text.find("cant").unwrap();
    let grammar = FakeCorrector::new(vec![Correction::new(nt_start..nt_start + 3, "")]);
    let spelling = FakeCorrector::new(vec![Correction::new(cant_start..cant_start + 4, "can't")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(
        edits,
        vec![Correction::new(cant_start..cant_start + 4, "can't")]
    );
    assert_eq!(apply(text, &edits), "I don't deploy, and I can't wait.");
}

#[test]
fn fast_pipeline_refused_negation_does_not_block_safe_spelling_on_same_word() {
    // Grammar proposes dropping `cant` -> `can` (refused), spelling proposes `cant` -> `can't` (allowed).
    let text = "I cant deploy.";
    let cant = 2..6;
    let grammar = FakeCorrector::new(vec![Correction::new(cant.clone(), "can")]);
    let spelling = FakeCorrector::new(vec![Correction::new(cant.clone(), "can't")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(edits, vec![Correction::new(cant, "can't")]);
}

#[test]
fn fast_pipeline_refuses_negation_in_followup_pass() {
    let text = "I do not deply.";
    let deply = text.find("deply").unwrap()..text.find("deply").unwrap() + 5;
    let not_span = text.find(" not").unwrap()..text.find(" not").unwrap() + 4;

    struct FollowUpDropsNot(std::ops::Range<usize>);
    impl gram_core::Corrector for FollowUpDropsNot {
        fn correct<'a>(&'a self, input: &'a str) -> gram_core::CorrectionStream<'a> {
            let edits = if input.contains("deploy") {
                vec![Correction::new(self.0.clone(), "")]
            } else {
                vec![]
            };
            Box::pin(futures::stream::iter(edits.into_iter().map(Ok)))
        }
    }

    let grammar = FollowUpDropsNot(not_span);
    let spelling = FakeCorrector::new(vec![Correction::new(deply.clone(), "deploy")]);
    let pipeline = CorrectionPipeline::new(grammar, spelling);
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(edits, vec![Correction::new(deply, "deploy")]);
}

fn placed_field(text: &str) -> FakeField {
    let bounds = ScreenRect {
        x: 40.0,
        y: 300.0,
        width: 900.0,
        height: 40.0,
    };
    let mut field = FakeField::new(text);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 600.0,
        },
        work_area: ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 600.0,
        },
    });
    field
}

#[test]
fn core_fix_review_and_always_on_protect_negation_and_preserve_undo() {
    // 1. Fix through Core with LLM diff output: negation refused, safe fix applied, Undo restores original.
    let original = "Please do not deploy this today, check teh logs.";
    let model = "Please deploy this today, check the logs.";
    let edits = diff_llm_corrections(original, model, &HashSet::new()).unwrap();
    assert_eq!(edits.len(), 1);

    let adapter = FakePlatformAdapter::new(placed_field(original));
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(edits.clone()),
        FakeClock::default(),
    );
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let recorded = Arc::clone(&surfaces);
        let mut runner =
            pin!(core.run(inbox, move |surface| recorded.lock().unwrap().push(surface)));
        assert!(runner.as_mut().now_or_never().is_none());
        {
            let surfaces = surfaces.lock().unwrap();
            assert!(
                matches!(surfaces.last(), Some(SurfaceState::Applied { .. })),
                "{surfaces:?}"
            );
        }
        assert_eq!(
            adapter.field_text().as_deref(),
            Some("Please do not deploy this today, check the logs.")
        );
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(runner.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some(original));
    }

    // 2. Always-on counts only the safe fix (1, never 2), and stays quiet when only a negation edit exists.
    let only_negation = "Please do not deploy this today.";
    let only_negation_edits =
        diff_llm_corrections(only_negation, "Please deploy this today.", &HashSet::new()).unwrap();
    assert!(only_negation_edits.is_empty());

    let adapter = FakePlatformAdapter::new(placed_field(only_negation));
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(only_negation_edits),
        clock.clone(),
    );
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::ConfigChanged(
            Config::default().with_always_on(true),
        ))
        .unwrap();
    {
        let recorded = Arc::clone(&surfaces);
        let mut runner =
            pin!(core.run(inbox, move |surface| recorded.lock().unwrap().push(surface)));
        assert!(runner.as_mut().now_or_never().is_none());
        adapter.set_field_text(only_negation);
        assert!(runner.as_mut().now_or_never().is_none());
        clock.advance(Pause::default().duration());
        assert!(runner.as_mut().now_or_never().is_none());
        assert!(
            !surfaces
                .lock()
                .unwrap()
                .iter()
                .any(|s| matches!(s, SurfaceState::ToFix { .. })),
            "Always-on should stay quiet when only negation edits exist"
        );
    }

    let adapter = FakePlatformAdapter::new(placed_field(original));
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(edits.clone()),
        clock.clone(),
    );
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::ConfigChanged(
            Config::default().with_always_on(true),
        ))
        .unwrap();
    {
        let recorded = Arc::clone(&surfaces);
        let mut runner =
            pin!(core.run(inbox, move |surface| recorded.lock().unwrap().push(surface)));
        assert!(runner.as_mut().now_or_never().is_none());
        adapter.set_field_text(original);
        assert!(runner.as_mut().now_or_never().is_none());
        clock.advance(Pause::default().duration());
        assert!(runner.as_mut().now_or_never().is_none());
        {
            let surfaces = surfaces.lock().unwrap();
            assert!(
                matches!(surfaces.last(), Some(SurfaceState::ToFix { count: 1, .. })),
                "{surfaces:?}"
            );
        }
    }

    // 3. Review only offers the safe fix and preserves Undo.
    let adapter = FakePlatformAdapter::new(placed_field(original));
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new(edits),
        FakeClock::default(),
    );
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Review))
        .unwrap();
    let recorded = Arc::clone(&surfaces);
    let mut runner = pin!(core.run(inbox, move |surface| recorded.lock().unwrap().push(surface)));
    assert!(runner.as_mut().now_or_never().is_none());
    let frame = {
        let surfaces = surfaces.lock().unwrap();
        let Some(SurfaceState::Review { card, .. }) = surfaces.last() else {
            panic!("expected Review card, got {surfaces:?}");
        };
        assert_eq!(card.total, 1);
        assert_eq!(card.from, "teh");
        assert_eq!(card.to, "the");
        card.frame
    };
    commands
        .unbounded_send(Command::SurfaceDrawn(frame))
        .unwrap();
    assert!(runner.as_mut().now_or_never().is_none());
    assert!(adapter.press_key(CaughtKey::Enter));
    assert!(runner.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("Please do not deploy this today, check the logs.")
    );
    assert!(adapter.press_key(CaughtKey::Undo));
    assert!(runner.as_mut().now_or_never().is_none());
    assert_eq!(adapter.field_text().as_deref(), Some(original));
}

#[test]
fn core_fix_with_fast_pipeline_protects_negation_and_preserves_undo() {
    let original = "Please do not deploy this today, check teh logs.";
    let not_span = original.find(" not").unwrap()..original.find(" not").unwrap() + 4;
    let teh_span = original.find("teh").unwrap()..original.find("teh").unwrap() + 3;
    let pipeline = CorrectionPipeline::new(
        FakeCorrector::new(vec![
            Correction::new(not_span, ""),
            Correction::new(teh_span, "the"),
        ]),
        FakeCorrector::new([]),
    );
    let adapter = FakePlatformAdapter::new(placed_field(original));
    let mut core = Core::new(adapter.clone(), pipeline, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    let mut runner = pin!(core.run(inbox, |_| {}));
    assert!(runner.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("Please do not deploy this today, check the logs.")
    );
    assert!(adapter.press_key(CaughtKey::Undo));
    assert!(runner.as_mut().now_or_never().is_none());
    assert_eq!(adapter.field_text().as_deref(), Some(original));
}

#[test]
fn fast_pipeline_drops_coordinated_dependent_verb_changes_but_keeps_new_subject_fixes() {
    let text = "She don't never cook or clean, but he do.";
    let dont = text.find("don't ").unwrap()..text.find("don't ").unwrap() + 6;
    let cook = text.find("cook").unwrap()..text.find("cook").unwrap() + 4;
    let clean = text.find("clean").unwrap()..text.find("clean").unwrap() + 5;
    let do_verb = text.rfind("do").unwrap()..text.rfind("do").unwrap() + 2;

    let grammar = FakeCorrector::new(vec![
        Correction::new(dont, ""),
        Correction::new(cook, "cooks"),
        Correction::new(clean, "cleans"),
        Correction::new(do_verb.clone(), "does"),
    ]);
    let pipeline = CorrectionPipeline::new(grammar, FakeCorrector::new([]));
    let edits: Vec<_> = block_on(pipeline.correct(text).try_collect()).unwrap();
    assert_eq!(edits, vec![Correction::new(do_verb, "does")]);
    assert_eq!(
        apply(text, &edits),
        "She don't never cook or clean, but he does."
    );
}

#[test]
fn correction_engine_all_variants_are_accounted_for() {
    // Exhaustive check so adding a new CorrectionEngine forces reviewing negation coverage.
    let covered = |engine: CorrectionEngine| match engine {
        CorrectionEngine::Fast => true,
        CorrectionEngine::LocalLlm => true,
        CorrectionEngine::Provider => true,
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => true,
    };
    for engine in CorrectionEngine::ALL {
        assert!(covered(engine));
    }
}
