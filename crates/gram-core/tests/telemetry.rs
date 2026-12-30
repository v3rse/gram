use std::{
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::{
    CaughtKey, Command, Config, Core, Correction, RewriteStream, Rewriter, SurfaceState, Tone,
    Trigger,
    logline::{Kind, ReplaceReason},
    platform::{FieldGeometry, PlatformError, ScreenRect},
    telemetry::{EditorKind, Event, Flow, ModelTier, Outcome, Recorder},
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};

fn recording() -> (Recorder, Arc<Mutex<Vec<Event>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let record = events.clone();
    (
        Recorder::new(move |_| {
            let sink = record.clone();
            Some((
                ModelTier::Balanced,
                Box::new(move |event| sink.lock().unwrap().push(event)),
            ))
        }),
        events,
    )
}

fn field() -> FakeField {
    let mut field = FakeField::new("teh passage");
    field.app.id = "org.mozilla.firefox".into();
    let area = ScreenRect {
        x: 0.,
        y: 0.,
        width: 900.,
        height: 600.,
    };
    let bounds = ScreenRect {
        x: 150.,
        y: 140.,
        width: 480.,
        height: 24.,
    };
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: area,
        work_area: area,
    });
    field
}

struct Draft;
impl Rewriter for Draft {
    fn rewrite(&self, _: String, _: Tone) -> RewriteStream<'_> {
        stream::iter([Ok("A shorter draft".into())]).boxed()
    }
}

#[test]
fn one_result_per_manual_flow_and_a_separate_undo() {
    for (trigger, flow) in [
        (Trigger::Fix, Flow::Fix),
        (Trigger::Review, Flow::Review),
        (Trigger::Rewrite, Flow::Rewrite),
    ] {
        let (recorder, events) = recording();
        let mut sample = field();
        if trigger == Trigger::Rewrite {
            sample.selection = Some(0..sample.text.len());
        }
        let adapter = FakePlatformAdapter::new(sample);
        let mut core = Core::new(
            adapter.clone(),
            FakeCorrector::new([Correction::new(0..3, "the")]),
            FakeClock::default(),
        )
        .with_telemetry(recorder)
        .with_rewriter(Draft);
        let (tx, rx) = mpsc::unbounded();
        let card = Mutex::new(None);
        let mut run = pin!(core.run(rx, |state| match state {
            SurfaceState::Review { card: shown, .. } => *card.lock().unwrap() = Some(shown.frame),
            SurfaceState::Rewrite { card: shown, .. } => *card.lock().unwrap() = Some(shown.frame),
            _ => {}
        }));
        tx.unbounded_send(Command::Trigger(trigger)).unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        if trigger != Trigger::Fix {
            tx.unbounded_send(Command::SurfaceDrawn(card.lock().unwrap().unwrap()))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
            assert!(adapter.press_key(CaughtKey::Enter));
            assert!(run.as_mut().now_or_never().is_none());
        }
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].flow, flow);
        assert_eq!(events[1].flow, Flow::Undo);
        for event in events.iter() {
            assert_eq!(event.editor_kind, EditorKind::WebGecko);
            assert_eq!(event.outcome, Outcome::Ok);
            assert_eq!(event.edit_count, 1);
        }
    }
}

#[test]
fn unconfirmed_write_keeps_its_reason_even_when_the_card_reports_an_error() {
    let (recorder, events) = recording();
    let adapter = FakePlatformAdapter::new(field());
    adapter.fail_next_replace_after(0, PlatformError::AccessDenied);
    let mut core = Core::new(
        adapter,
        FakeCorrector::new([Correction::new(0..3, "the")]),
        FakeClock::default(),
    )
    .with_telemetry(recorder);
    let (tx, rx) = mpsc::unbounded();
    tx.unbounded_send(Command::Trigger(Trigger::Fix)).unwrap();
    assert!(core.run(rx, |_| {}).now_or_never().is_none());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, Outcome::Unconfirmed);
    assert_eq!(events[0].reason, Some(ReplaceReason::AccessDenied));
    assert_eq!(
        events[0].kind,
        Some(Kind::Platform(PlatformError::AccessDenied))
    );
}

#[test]
fn quiet_hints_count_checks_without_writing() {
    let (recorder, events) = recording();
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field());
    let mut core =
        Core::new(adapter.clone(), FakeCorrector::new([]), clock.clone()).with_telemetry(recorder);
    let (tx, rx) = mpsc::unbounded();
    let mut run = pin!(core.run(rx, |_| {}));
    tx.unbounded_send(Command::ConfigChanged(
        Config::default().with_always_on(true),
    ))
    .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    adapter.set_field_text("a new passage");
    assert!(run.as_mut().now_or_never().is_none());
    clock.advance(Duration::from_secs(1));
    assert!(run.as_mut().now_or_never().is_none());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].flow, Flow::AlwaysOnHint);
    assert_eq!(events[0].outcome, Outcome::NothingToFix);
}

#[test]
fn setup_practice_never_records_a_trigger() {
    for trigger in Trigger::ALL {
        let (recorder, events) = recording();
        let mut sample = field();
        sample.is_setup_practice = true;
        let mut core = Core::new(
            FakePlatformAdapter::new(sample),
            FakeCorrector::new([]),
            FakeClock::default(),
        )
        .with_spelling_corrector(FakeCorrector::new([]))
        .with_telemetry(recorder);
        let (tx, rx) = mpsc::unbounded();
        tx.unbounded_send(Command::Trigger(trigger)).unwrap();
        assert!(core.run(rx, |_| {}).now_or_never().is_none());
        assert!(events.lock().unwrap().is_empty(), "{trigger:?}");
    }
}

#[test]
fn cancelled_focus_lookup_is_not_a_quiet_hint_check() {
    let (recorder, events) = recording();
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(field());
    let mut core =
        Core::new(adapter.clone(), FakeCorrector::new([]), clock.clone()).with_telemetry(recorder);
    let (tx, rx) = mpsc::unbounded();
    let mut run = pin!(core.run(rx, |_| {}));
    tx.unbounded_send(Command::ConfigChanged(
        Config::default().with_always_on(true),
    ))
    .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let paused = adapter.pause_next_focus_reply();
    adapter.set_field_text("typing");
    assert!(run.as_mut().now_or_never().is_none());
    clock.advance(Duration::from_secs(1));
    assert!(run.as_mut().now_or_never().is_none());
    adapter.set_field_text("typing again");
    assert!(run.as_mut().now_or_never().is_none());
    assert!(paused.is_canceled());
    assert!(events.lock().unwrap().is_empty());
}
