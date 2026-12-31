use std::{pin::pin, sync::Mutex, time::Duration};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::{
    CaughtKey, Clock, Command, Core, RewriteAction, RewriteStream, Rewriter, SurfaceFrame,
    SurfaceState, Tone, Trigger,
    platform::{FieldGeometry, ScreenRect},
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter},
};

fn placed(text: &str) -> FakeField {
    let area = ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 900.0,
        height: 600.0,
    };
    let bounds = ScreenRect {
        x: 150.0,
        y: 140.0,
        width: 480.0,
        height: 24.0,
    };
    let mut field = FakeField::new(text);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: area,
        work_area: area,
    });
    field
}

struct SelectedPassage;

impl Rewriter for SelectedPassage {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        assert_eq!(text, "really long");
        assert_eq!(tone, Tone::Concise);
        stream::iter([Ok("Too".into()), Ok(" verbose".into())]).boxed()
    }
}

#[test]
fn narrow_card_opens_without_orb_through_command() {
    let mut field = placed("This is really long!");
    field.selection = Some(8..19);
    let bounds = ScreenRect {
        x: 0.0,
        y: 100.0,
        width: 200.0,
        height: 24.0,
    };
    let geometry = field.geometry.as_mut().unwrap();
    geometry.bounds = Some(bounds);
    geometry.visible_bounds = Some(bounds);
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let mut core = Core::new(adapter, FakeCorrector::scripted(clock.clone(), []), clock)
        .with_rewriter(SelectedPassage);
    let (send, receive) = mpsc::unbounded();
    let surfaces = Mutex::new(Vec::new());
    let mut run = pin!(core.run(receive, |state| surfaces.lock().unwrap().push(state)));
    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(surfaces.lock().unwrap().iter().any(
        |state| matches!(state, SurfaceState::Rewrite { placement, .. } if placement.orb.is_none())
    ));
}

#[test]
fn previews_each_chunk_then_replaces_only_the_selection_and_can_undo() {
    let mut field = placed("This is really long!");
    field.selection = Some(8..19);
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::scripted(clock.clone(), []),
        clock.clone(),
    )
    .with_rewriter(SelectedPassage);
    let (send, receive) = mpsc::unbounded();
    let surfaces = Mutex::new(Vec::new());
    let mut run = pin!(core.run(receive, |state| surfaces.lock().unwrap().push(state)));

    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("This is really long!")
    );
    let previews: Vec<_> = surfaces
        .lock()
        .unwrap()
        .iter()
        .filter_map(|state| match state {
            SurfaceState::Rewrite {
                card, streaming, ..
            } => Some((card.text.clone(), *streaming)),
            _ => None,
        })
        .collect();
    assert_eq!(
        previews,
        [
            ("".into(), true),
            ("Too".into(), true),
            ("Too verbose".into(), true),
            ("Too verbose".into(), false)
        ]
    );

    send.unbounded_send(Command::SurfaceDrawn(rewrite_frame(&surfaces)))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(adapter.press_key(CaughtKey::Enter));
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("This is Too verbose!")
    );
    assert_eq!(
        surfaces
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .capsule_label()
            .as_deref(),
        Some("Rewritten · Ctrl+Z undo")
    );
    clock.advance(Duration::from_millis(3999));
    assert!(adapter.press_key(CaughtKey::Undo));
    assert!(run.as_mut().now_or_never().is_none());
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("This is really long!")
    );
}

#[test]
fn the_rewritten_cue_uses_the_platform_undo_label() {
    let mut field = placed("This is really long!");
    field.selection = Some(8..19);
    let adapter = FakePlatformAdapter::new(field);
    adapter.set_undo_label("Cmd+Z");
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::scripted(clock.clone(), []),
        clock.clone(),
    )
    .with_rewriter(SelectedPassage);
    let (send, receive) = mpsc::unbounded();
    let surfaces = Mutex::new(Vec::new());
    let mut run = pin!(core.run(receive, |state| surfaces.lock().unwrap().push(state)));

    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    send.unbounded_send(Command::SurfaceDrawn(rewrite_frame(&surfaces)))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(adapter.press_key(CaughtKey::Enter));
    assert!(run.as_mut().now_or_never().is_none());

    assert_eq!(
        surfaces
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .capsule_label()
            .as_deref(),
        Some("Rewritten · Cmd+Z undo")
    );
}

impl<F> Rewriter for FakeRewrite<F>
where
    F: Fn(String, Tone) -> RewriteStream<'static> + Send + Sync,
{
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        (self.0)(text, tone)
    }
}

struct FakeRewrite<F>(F);

fn rewrite_frame(surfaces: &Mutex<Vec<SurfaceState>>) -> SurfaceFrame {
    match surfaces.lock().unwrap().last().unwrap() {
        SurfaceState::Rewrite { card, .. } => card.frame,
        _ => panic!("expected a Rewrite card"),
    }
}

fn run_with(
    adapter: &FakePlatformAdapter,
    clock: &FakeClock,
    rewriter: impl Rewriter + 'static,
    mut script: impl FnMut(&mut dyn FnMut(Option<Command>), &Mutex<Vec<SurfaceState>>),
) {
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::scripted(clock.clone(), []),
        clock.clone(),
    )
    .with_rewriter(rewriter);
    let (send, receive) = mpsc::unbounded();
    let surfaces = Mutex::new(Vec::new());
    let mut run = pin!(core.run(receive, |state| surfaces.lock().unwrap().push(state)));
    script(
        &mut |command| {
            if let Some(command) = command {
                send.unbounded_send(command).unwrap();
            }
            assert!(run.as_mut().now_or_never().is_none());
        },
        &surfaces,
    );
}

#[test]
fn without_pre_edit_capture_only_the_drawn_final_page_can_be_accepted() {
    let mut field = placed("This is really long!");
    field.selection = Some(8..19);
    field.can_catch_keys = false;
    field.geometry.as_mut().unwrap().window.height = 280.0;
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let revised = "Shorter words ".repeat(120);
    let output = revised.clone();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |passage, _| {
            assert_eq!(passage, "really long");
            stream::iter([Ok(output.clone())]).boxed()
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let first = rewrite_frame(surfaces);
            let pages = match surfaces.lock().unwrap().last().unwrap() {
                SurfaceState::Rewrite {
                    card,
                    streaming: false,
                    ..
                } => {
                    assert!(!card.catches_keys);
                    assert_eq!(card.page, 1);
                    card.pages
                }
                other => panic!("expected a completed preview, got {other:?}"),
            };
            assert!(pages > 1);
            let click = |frame, action| Some(Command::RewriteAction { frame, action });
            step(click(first, RewriteAction::NextPage));
            assert_eq!(rewrite_frame(surfaces), first, "first page is undrawn");
            step(Some(Command::SurfaceDrawn(first)));
            for key in [
                CaughtKey::Enter,
                CaughtKey::ShiftEnter,
                CaughtKey::Escape,
                CaughtKey::Tab,
            ] {
                assert!(!adapter.press_key(key));
            }
            step(click(first, RewriteAction::Accept));
            assert_eq!(adapter.replace_count(), 0, "first page cannot accept");
            for page in 2..=pages {
                let prev = rewrite_frame(surfaces);
                step(click(prev, RewriteAction::NextPage));
                let next = rewrite_frame(surfaces);
                assert_ne!(prev, next);
                step(click(prev, RewriteAction::NextPage));
                step(click(next, RewriteAction::Accept));
                assert!(
                    matches!(surfaces.lock().unwrap().last(), Some(SurfaceState::Rewrite { card, .. }) if card.page == page)
                );
                assert_eq!(adapter.replace_count(), 0, "the current page is undrawn");
                step(Some(Command::SurfaceDrawn(next)));
            }
            let last = rewrite_frame(surfaces);
            step(click(first, RewriteAction::Accept));
            assert_eq!(adapter.replace_count(), 0, "the old page is stale");
            step(click(last, RewriteAction::Accept));
            step(click(last, RewriteAction::Accept));
            assert_eq!(adapter.replace_count(), 1);
            assert_eq!(adapter.field_text().unwrap(), format!("This is {revised}!"));
        },
    );
}

#[test]
fn pointer_answers_respect_dismissal_focus_selection_and_preview_expiry() {
    for action in ["dismiss", "focus", "selection", "expiry"] {
        let mut field = placed("This is really long!");
        field.selection = Some(8..19);
        field.can_catch_keys = false;
        let adapter = FakePlatformAdapter::new(field);
        let clock = FakeClock::default();
        run_with(&adapter, &clock, SelectedPassage, |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let frame = rewrite_frame(surfaces);
            step(Some(Command::SurfaceDrawn(frame)));
            match action {
                "dismiss" => step(Some(Command::RewriteAction {
                    frame,
                    action: RewriteAction::Dismiss,
                })),
                "focus" => adapter.set_focused_field(Some(placed("Another field"))),
                "selection" => adapter.set_field_selection(Some(0..4)),
                "expiry" => clock.advance(Duration::from_secs(60)),
                _ => unreachable!(),
            }
            // The command can be processed before a pending focus notification or timer.
            step(Some(Command::RewriteAction {
                frame,
                action: RewriteAction::Accept,
            }));
            assert_eq!(adapter.replace_count(), usize::from(action == "selection"));
            assert_eq!(
                adapter.field_text().as_deref(),
                Some(if action == "focus" {
                    "Another field"
                } else {
                    "This is really long!"
                }),
            );
            let states = surfaces.lock().unwrap();
            if action == "selection" {
                assert!(matches!(
                    states.last(),
                    Some(SurfaceState::Notice {
                        notice: gram_core::Notice::TextChanged,
                        ..
                    })
                ));
            } else {
                assert_eq!(states.last(), Some(&SurfaceState::Idle));
            }
        });
    }
}

#[test]
fn a_long_preview_shows_every_page_before_enter_can_replace() {
    let mut field = placed("Original");
    let geometry = field.geometry.as_mut().unwrap();
    geometry.window.height = 280.0;
    let adapter = FakePlatformAdapter::new(field);
    let clock = FakeClock::default();
    let revised = "This is a longer line.\n".repeat(12);
    let output = revised.clone();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, _| stream::iter([Ok(output.clone())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let pages = match surfaces.lock().unwrap().last().unwrap() {
                SurfaceState::Rewrite {
                    card,
                    streaming: false,
                    ..
                } => {
                    assert_eq!(card.page, 1);
                    card.pages
                }
                _ => panic!("expected a completed Rewrite preview"),
            };
            assert!(pages > 1);
            let first = rewrite_frame(surfaces);
            step(Some(Command::SurfaceDrawn(first)));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Original"));
            for _ in 0..pages {
                assert!(adapter.press_key(CaughtKey::ShiftEnter));
            }
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.replace_count(), 0);
            step(Some(Command::SurfaceDrawn(first)));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.replace_count(), 0);
            for page in 2..=pages {
                assert!(matches!(surfaces.lock().unwrap().last().unwrap(),
                SurfaceState::Rewrite { card, .. } if card.page == page && card.pages == pages));
                assert!(adapter.press_key(CaughtKey::Enter));
                step(None);
                assert_eq!(adapter.replace_count(), 0);
                step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
                if page < pages {
                    assert!(adapter.press_key(CaughtKey::ShiftEnter));
                    step(None);
                }
            }
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some(revised.as_str()));
            assert!(!adapter.press_key(CaughtKey::ShiftEnter));
        },
    );
}

#[test]
fn enter_is_caught_without_replacing_during_streaming_and_tone_changes() {
    let adapter = FakePlatformAdapter::new(placed("Draft chat message"));
    let clock = FakeClock::default();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| {
            stream::iter([Ok("Partial preview".into())])
                .chain(stream::pending())
                .boxed()
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(!adapter.press_key(CaughtKey::Enter));
            assert!(!adapter.press_key(CaughtKey::Escape));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert!(adapter.press_key(CaughtKey::Tab));
            step(None);
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.replace_count(), 0);
            assert_eq!(adapter.field_text().as_deref(), Some("Draft chat message"));
        },
    );
}

#[test]
fn first_tab_survives_completion_before_the_first_draw_report() {
    first_tab_at_completion(true);
}

#[test]
fn first_tab_survives_completion_before_the_first_capture_reply() {
    first_tab_at_completion(false);
}

fn first_tab_at_completion(during_draw: bool) {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(move |_, tone: Tone| match pending.lock().unwrap().take() {
            Some(stream) => stream.boxed(),
            None => stream::iter([Ok(tone.label().to_owned())]).boxed(),
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let first = rewrite_frame(surfaces);
            assert!(!adapter.press_key(CaughtKey::Tab));
            let reply = adapter.pause_next_catch_reply();
            let renewal = (!during_draw).then(|| {
                step(Some(Command::SurfaceDrawn(first)));
                adapter.pause_next_catch_keys()
            });
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            assert_ne!(rewrite_frame(surfaces), first);
            if during_draw {
                step(Some(Command::SurfaceDrawn(first)));
            }
            // The picker is on screen. The completed text is not drawn yet.
            let enter = adapter.press_key(CaughtKey::Enter);
            assert!(adapter.press_key(CaughtKey::Tab));
            assert!(enter);
            drop((reply, renewal));
            step(None);
            assert_eq!(adapter.replace_count(), 0);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, .. }) if card.tone == Tone::Friendly));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.replace_count(), 1);
            assert!(!adapter.press_key(CaughtKey::Tab));
        },
    );
}

#[test]
fn an_enter_queued_while_streaming_cannot_accept_a_later_draw() {
    delayed_enter(EnterTiming::Streaming);
}

#[test]
fn an_enter_queued_on_renewal_cannot_accept_a_later_draw() {
    delayed_enter(EnterTiming::Renewing);
}

#[test]
fn enter_after_draw_still_needs_confirmation_if_the_streaming_reply_is_pending() {
    delayed_enter(EnterTiming::AfterDraw);
}

#[test]
fn an_enter_caught_during_recovery_before_completion_cannot_accept_a_later_draw() {
    delayed_enter(EnterTiming::Recovering);
}

enum EnterTiming {
    Streaming,
    Recovering,
    Renewing,
    AfterDraw,
}

fn delayed_enter(when: EnterTiming) {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(move |_, _| pending.lock().unwrap().take().unwrap().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let streaming = rewrite_frame(surfaces);
            let mut reply = matches!(when, EnterTiming::Streaming | EnterTiming::AfterDraw)
                .then(|| adapter.pause_next_catch_reply());
            step(Some(Command::SurfaceDrawn(streaming)));
            match when {
                EnterTiming::Streaming => assert!(adapter.press_key(CaughtKey::Enter)),
                EnterTiming::Recovering => {
                    adapter.drop_key_capture();
                    reply = Some(adapter.pause_next_catch_reply());
                    step(None);
                    assert!(adapter.press_key(CaughtKey::Enter));
                }
                EnterTiming::Renewing => reply = Some(adapter.pause_next_catch_reply()),
                EnterTiming::AfterDraw => {}
            }
            chunks
                .unbounded_send(Ok("Unapproved rewrite".into()))
                .unwrap();
            chunks.close_channel();
            step(None);
            let ready = rewrite_frame(surfaces);
            assert_ne!(streaming, ready);
            if matches!(when, EnterTiming::Renewing) {
                assert!(adapter.press_key(CaughtKey::Enter));
            }
            step(Some(Command::SurfaceDrawn(ready)));
            if matches!(when, EnterTiming::AfterDraw) {
                assert!(adapter.press_key(CaughtKey::Enter));
            }
            assert_eq!(adapter.replace_count(), 0);
            drop(reply);
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Draft"));
            assert_eq!(adapter.replace_count(), 0);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, .. }) if card.catches_keys));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.replace_count(), 1);
            assert!(!adapter.press_key(CaughtKey::Enter));
        },
    );
}

#[test]
fn recovery_still_checking_focus_at_the_final_draw_accepts_the_first_enter() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(move |_, _| pending.lock().unwrap().take().unwrap().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            let final_frame = rewrite_frame(surfaces);
            let focus = adapter.pause_next_focus_reply();
            let reply = adapter.pause_next_catch_reply();
            adapter.drop_key_capture();
            step(None);
            assert!(adapter.key_lease().is_none());
            step(Some(Command::SurfaceDrawn(final_frame)));
            assert!(!adapter.press_key(CaughtKey::Enter));
            drop(focus);
            step(None);
            assert!(adapter.press_key(CaughtKey::Enter));
            assert_eq!(adapter.replace_count(), 0);
            drop(reply);
            step(None);
            assert_eq!(adapter.replace_count(), 1);
            assert_eq!(adapter.field_text().as_deref(), Some("Ready"));
            assert!(!adapter.press_key(CaughtKey::Enter));
        },
    );
}

#[test]
fn a_closed_streaming_lease_rechecks_focus_once_for_the_completed_preview() {
    for outcome in ["renew", "focus", "dismiss", "deadline", "unavailable"] {
        expired_recovery_lease(outcome);
    }
}

fn expired_recovery_lease(outcome: &str) {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let clock = FakeClock::default();
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, tone: Tone| match pending.lock().unwrap().take() {
            Some(stream) => stream.boxed(),
            None => stream::iter([Ok(tone.label().to_owned())]).boxed(),
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            clock.advance(Duration::from_secs(29));
            let reply = adapter.pause_next_catch_reply();
            adapter.drop_key_capture();
            step(None);
            assert!(adapter.key_lease().is_some());
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            let frame = rewrite_frame(surfaces);
            step(Some(Command::SurfaceDrawn(frame)));
            let deadline = clock.now() + Duration::from_secs(60);
            clock.advance(Duration::from_secs(2));
            assert!(adapter.key_lease().unwrap().1.unwrap() <= clock.now());
            adapter.drop_key_capture();

            // The streaming lease expired. The completed preview is still live.
            let focus = adapter.pause_next_focus_reply();
            drop(reply);
            step(None);
            assert!(!adapter.press_key(CaughtKey::Tab));
            match outcome {
                "renew" => {}
                "focus" => adapter.set_focused_field(Some(placed("Another field"))),
                "dismiss" => step(Some(Command::RewriteAction {
                    frame,
                    action: RewriteAction::Dismiss,
                })),
                "deadline" => clock.advance(deadline - clock.now()),
                "unavailable" => adapter.set_can_catch_keys(false),
                _ => unreachable!(),
            }
            step(None);
            let checks = adapter.focus_count();
            drop(focus);
            step(None);
            assert_eq!(adapter.replace_count(), 0);
            if outcome != "renew" {
                assert!(!adapter.press_key(CaughtKey::Tab));
                if outcome == "unavailable" {
                    assert_eq!(adapter.focus_count(), checks);
                    assert!(matches!(surfaces.lock().unwrap().last(),
                        Some(SurfaceState::Rewrite { card, .. }) if !card.catches_keys));
                } else {
                    assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
                }
                return;
            }
            assert_eq!(adapter.key_lease().unwrap().1, Some(deadline));
            assert!(adapter.press_key(CaughtKey::Tab));
            step(None);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, .. }) if card.tone == Tone::Friendly));
        },
    );
}

#[test]
fn first_tab_during_a_delayed_recovery_reply_survives_completion() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(move |_, tone: Tone| match pending.lock().unwrap().take() {
            Some(stream) => stream.boxed(),
            None => stream::iter([Ok(tone.label().to_owned())]).boxed(),
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            adapter.drop_key_capture();
            let reply = adapter.pause_next_catch_reply();
            step(None);
            assert!(adapter.press_key(CaughtKey::Tab));
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            drop(reply);
            step(None);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, .. }) if card.tone == Tone::Friendly));
            assert!(adapter.press_key(CaughtKey::Escape));
            step(None);
            assert!(!adapter.press_key(CaughtKey::Tab));
            assert_eq!(adapter.replace_count(), 0);
        },
    );
}

#[test]
fn closing_rewrite_during_recovery_releases_keys_without_waiting_for_the_reply() {
    for close in ["dismiss", "focus", "deadline"] {
        let adapter = FakePlatformAdapter::new(placed("Draft"));
        let clock = FakeClock::default();
        run_with(
            &adapter,
            &clock,
            FakeRewrite(|_, _| stream::iter([Ok("Ready".into())]).boxed()),
            |step, surfaces| {
                step(Some(Command::Trigger(Trigger::Rewrite)));
                let frame = rewrite_frame(surfaces);
                step(Some(Command::SurfaceDrawn(frame)));
                adapter.drop_key_capture();
                let reply = adapter.pause_next_catch_reply();
                step(None);
                assert!(adapter.press_key(CaughtKey::Enter));
                match close {
                    "dismiss" => step(Some(Command::RewriteAction {
                        frame,
                        action: RewriteAction::Dismiss,
                    })),
                    "focus" => adapter.set_focused_field(Some(placed("Another field"))),
                    "deadline" => clock.advance(Duration::from_secs(60)),
                    _ => unreachable!(),
                }
                step(None);
                assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
                assert!(!adapter.press_key(CaughtKey::Tab));
                drop(reply);
                step(None);
                assert_eq!(adapter.replace_count(), 0);
                assert!(!adapter.press_key(CaughtKey::Enter));
            },
        );
    }
}

#[test]
fn enter_caught_after_the_ready_page_draws_accepts_once_on_a_late_reply() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(|_, _| stream::iter([Ok("Ready".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let reply = adapter.pause_next_catch_reply();
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            assert_eq!(adapter.replace_count(), 0);
            drop(reply);
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Ready"));
            assert_eq!(adapter.replace_count(), 1);
            assert!(!adapter.press_key(CaughtKey::Enter));
        },
    );
}

#[test]
fn a_late_first_capture_reply_still_renews_for_the_completed_preview() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let clock = FakeClock::default();
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, _| pending.lock().unwrap().take().unwrap().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let reply = adapter.pause_next_catch_reply();
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            chunks.unbounded_send(Ok("Page\n".repeat(100))).unwrap();
            chunks.close_channel();
            step(None);
            drop(reply);
            step(None);
            let (keys, deadline) = adapter.key_lease().unwrap();
            assert!(keys.contains(&CaughtKey::ShiftEnter));
            assert_eq!(deadline, Some(clock.now() + Duration::from_secs(60)));
            assert!(adapter.press_key(CaughtKey::Escape));
            step(None);
            assert!(!adapter.press_key(CaughtKey::Tab));
        },
    );
}

#[test]
fn return_stays_caught_through_superseded_tone_renewals() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(|_, _| stream::pending().boxed()),
        |step, surfaces| {
            let hints = || {
                matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite {card, ..}) if card.catches_keys)
            };
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(!hints());
            let first = adapter.pause_next_catch_keys();
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(!hints());
            drop(first);
            step(None);
            assert!(hints());
            for _ in 0..3 {
                let pending = adapter.pause_next_catch_keys();
                assert!(adapter.press_key(CaughtKey::Tab));
                step(None);
                assert!(adapter.press_key(CaughtKey::Enter));
                let next = adapter.pause_next_catch_keys();
                step(Some(Command::Trigger(Trigger::Rewrite)));
                assert!(adapter.press_key(CaughtKey::Enter));
                drop((pending, next));
                step(None);
                assert!(hints());
                assert!(adapter.press_key(CaughtKey::Enter));
                step(None);
            }
            assert_eq!(adapter.replace_count(), 0);
        },
    );
}

#[test]
fn cycles_tones_with_both_keys_and_remembers_the_last_tone_in_other_apps() {
    let adapter = FakePlatformAdapter::new(placed("First app"));
    let clock = FakeClock::default();
    let requests = std::sync::Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |text, tone| {
            recorded.lock().unwrap().push((text, tone));
            stream::iter([Ok("Preview".into())]).boxed()
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Tab));
            step(None);
            assert!(adapter.press_key(CaughtKey::Tab));
            step(None);
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(adapter.press_key(CaughtKey::Escape));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("First app"));
            assert!(!adapter.press_key(CaughtKey::Tab));

            let mut other = placed("Second app");
            other.app.id = "another-editor".into();
            adapter.set_focused_field(Some(other));
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(matches!(surfaces.lock().unwrap().last().unwrap(),
            SurfaceState::Rewrite { card, .. } if card.tone == Tone::Friendly));
        },
    );
    let requests = requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|(text, tone)| (text.as_str(), *tone))
            .collect::<Vec<_>>(),
        [
            ("First app", Tone::Concise),
            ("First app", Tone::Friendly),
            ("First app", Tone::Formal),
            ("First app", Tone::Concise),
            ("First app", Tone::Friendly),
            ("Second app", Tone::Friendly),
        ]
    );
}

#[test]
fn caps_at_a_utf8_boundary_and_leaves_the_unread_suffix_in_place() {
    let prefix = "a".repeat(3999);
    let adapter = FakePlatformAdapter::new(placed(&format!("{prefix}é still here")));
    let clock = FakeClock::default();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |text, _| {
            assert_eq!(text, prefix);
            stream::iter([Ok("Shorter ".into())]).boxed()
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert!(matches!(surfaces.lock().unwrap().last().unwrap(),
            SurfaceState::Rewrite { card, .. } if card.capped));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(
                adapter.field_text().as_deref(),
                Some("Shorter é still here")
            );
            clock.advance(Duration::from_secs(4));
            step(None);
            assert!(!adapter.press_key(CaughtKey::Undo));
            assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
        },
    );
}

#[test]
fn shows_the_selected_providers_error_and_never_tries_another_request() {
    use gram_core::{RewriteError, SurfaceError};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    for (error, label) in [
        #[cfg(feature = "local-only")]
        (RewriteError::Unavailable, "Local model unavailable"),
        #[cfg(not(feature = "local-only"))]
        (RewriteError::Unavailable, "Rewrite provider unavailable"),
        (RewriteError::Timeout, "Rewrite timed out"),
        #[cfg(not(feature = "local-only"))]
        (RewriteError::Auth, "Rewrite authentication failed"),
        #[cfg(not(feature = "local-only"))]
        (
            RewriteError::KeyStore(gram_core::platform::PlatformError::KeyringLocked),
            "Your keyring is locked. Unlock it and try again.",
        ),
        (RewriteError::RateLimited, "Rewrite rate-limited"),
        (RewriteError::BadOutput, "Rewrite returned invalid text"),
    ] {
        let adapter = FakePlatformAdapter::new(placed("Original"));
        adapter.set_bind_label(Trigger::Rewrite, "Super+Alt+.");
        let clock = FakeClock::default();
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = requests.clone();
        run_with(
            &adapter,
            &clock,
            FakeRewrite(move |_, _| {
                counted.fetch_add(1, Ordering::Relaxed);
                stream::iter([Ok("Partial text".into()), Err(error)]).boxed()
            }),
            |step, surfaces| {
                step(Some(Command::Trigger(Trigger::Rewrite)));
                let states = surfaces.lock().unwrap();
                let state = states.last().unwrap();
                assert!(matches!(state,
                SurfaceState::Error { error: SurfaceError::Rewrite(shown), .. } if *shown == error));
                let expected = format!("{label} · Super+Alt+. retry");
                assert_eq!(state.capsule_label().as_deref(), Some(expected.as_str()));
                assert!(!adapter.press_key(CaughtKey::Enter));
            },
        );
        assert_eq!(requests.load(Ordering::Relaxed), 1);
        assert_eq!(adapter.replace_count(), 0);
    }
}

#[test]
fn escape_and_deadline_drop_a_stream_before_it_can_replace() {
    use gram_core::{RewriteError, SurfaceError};
    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    struct Cancellation(Arc<AtomicBool>);
    impl Drop for Cancellation {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    for expire in [false, true] {
        let adapter = FakePlatformAdapter::new(placed("Original"));
        let clock = FakeClock::default();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        run_with(
            &adapter,
            &clock,
            FakeRewrite(move |_, _| {
                let cancellation = Cancellation(flag.clone());
                stream::iter([Ok("Partial".into())])
                    .chain(stream::once(async move {
                        let _cancellation = cancellation;
                        pending().await
                    }))
                    .boxed()
            }),
            |step, surfaces| {
                let resume = adapter.pause_next_locate();
                step(Some(Command::Trigger(Trigger::Rewrite)));
                assert!(!adapter.press_key(CaughtKey::Escape));
                drop(resume);
                step(None);
                step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
                if expire {
                    clock.advance(Duration::from_secs(30));
                } else {
                    assert!(adapter.press_key(CaughtKey::Escape));
                }
                step(None);
                assert!(cancelled.load(Ordering::Relaxed));
                assert!(!adapter.press_key(CaughtKey::Tab));
                if expire {
                    assert!(matches!(
                        surfaces.lock().unwrap().last().unwrap(),
                        SurfaceState::Error {
                            error: SurfaceError::Rewrite(RewriteError::Timeout),
                            ..
                        }
                    ));
                } else {
                    assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
                }
            },
        );
        assert_eq!(adapter.field_text().as_deref(), Some("Original"));
        assert_eq!(adapter.replace_count(), 0);
    }
}

#[test]
fn enter_refuses_to_replace_new_typing_and_password_fields_are_never_read() {
    use gram_core::Notice;
    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::iter([Ok("Preview".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            adapter.set_field_text("Original plus new typing");
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(
                adapter.field_text().as_deref(),
                Some("Original plus new typing")
            );
            assert!(matches!(
                surfaces.lock().unwrap().last().unwrap(),
                SurfaceState::Notice {
                    notice: Notice::TextChanged,
                    ..
                }
            ));

            let mut password = placed("A fixture password");
            password.is_password = true;
            adapter.set_focused_field(Some(password));
            let reads = adapter.read_count();
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert_eq!(adapter.read_count(), reads);
            assert!(!adapter.press_key(CaughtKey::Enter));
        },
    );
}

#[test]
fn a_repress_keeps_the_card_up_and_cancels_the_request_it_replaces() {
    use std::{
        future::pending,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct Cancellation(Arc<AtomicUsize>);
    impl Drop for Cancellation {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    let cancelled = Arc::new(AtomicUsize::new(0));
    let counted = cancelled.clone();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, _| {
            let cancellation = Cancellation(counted.clone());
            stream::iter([Ok("Partial".into())])
                .chain(stream::once(async move {
                    let _cancellation = cancellation;
                    pending().await
                }))
                .boxed()
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let before = surfaces.lock().unwrap().len();
            step(Some(Command::Trigger(Trigger::Rewrite)));
            assert_eq!(cancelled.load(Ordering::Relaxed), 1);
            let states = surfaces.lock().unwrap();
            assert!(states[before..].iter().all(|state| matches!(
                state,
                SurfaceState::Rewrite {
                    streaming: true,
                    ..
                }
            )));
            assert!(matches!(states.last().unwrap(),
            SurfaceState::Rewrite { card, .. } if card.tone == Tone::Friendly));
        },
    );
}

#[test]
fn every_key_lease_has_a_deadline_so_a_hung_daemon_cannot_swallow_keys() {
    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    let start = clock.now();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::iter([Ok("Preview".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            let (keys, deadline) = adapter.key_lease().unwrap();
            assert_eq!(keys, [CaughtKey::Enter, CaughtKey::Tab, CaughtKey::Escape]);
            assert_eq!(deadline, Some(start + Duration::from_secs(60)));

            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            let (keys, deadline) = adapter.key_lease().unwrap();
            assert_eq!(keys, [CaughtKey::Undo]);
            assert_eq!(deadline, Some(start + Duration::from_secs(4)));
        },
    );

    let adapter = FakePlatformAdapter::new(placed("Original"));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::pending().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            let (keys, deadline) = adapter.key_lease().unwrap();
            assert_eq!(keys, [CaughtKey::Enter, CaughtKey::Tab, CaughtKey::Escape]);
            assert_eq!(deadline, Some(clock.now() + Duration::from_secs(30)));
        },
    );
}

#[test]
fn only_an_explicit_rewrite_reaches_the_rewrite_provider() {
    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    let requests = std::sync::Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |text, tone| {
            recorded.lock().unwrap().push((text, tone));
            stream::iter([Ok("Preview".into())]).boxed()
        }),
        |step, surfaces| {
            step(Some(Command::ConfigChanged(
                gram_core::Config::default().with_always_on(true),
            )));
            adapter.set_field_text("Updated draft");
            step(None);
            clock.advance(Duration::from_millis(700));
            step(None);
            assert_eq!(adapter.read_count(), 1, "Always-on checked the field");
            step(Some(Command::Trigger(Trigger::Fix)));
            step(Some(Command::Trigger(Trigger::Review)));
            assert!(requests.lock().unwrap().is_empty());

            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            adapter.set_field_text("Typing during Rewrite");
            step(None);
            let reads = adapter.read_count();
            clock.advance(Duration::from_millis(700));
            step(None);
            assert_eq!(adapter.read_count(), reads, "Always-on left Rewrite alone");
            assert!(matches!(
                surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { .. })
            ));
        },
    );
    assert_eq!(
        *requests.lock().unwrap(),
        [("Updated draft".into(), Tone::Concise)]
    );
    assert_eq!(adapter.replace_count(), 0);
}

#[test]
fn an_unrelated_focus_event_keeps_rewrite_and_undo_while_real_focus_loss_cancels() {
    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::iter([Ok("Revised".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            adapter.signal_focus_change();
            step(None);
            assert!(matches!(
                surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { .. })
            ));

            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Revised"));
            adapter.signal_focus_change();
            step(None);
            assert!(matches!(
                surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewritten { .. })
            ));
            assert!(adapter.press_key(CaughtKey::Undo));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Original"));
        },
    );

    let adapter = FakePlatformAdapter::new(placed("Original"));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::pending().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            adapter.set_focused_field(None);
            step(None);
            assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
        },
    );
}

#[test]
fn silent_focus_loss_dismisses_a_streaming_rewrite_and_drops_the_stream() {
    let mut fixture = placed("Original");
    fixture.can_catch_keys = false;
    let mut moved = fixture.geometry.unwrap();
    moved.bounds.as_mut().unwrap().y += 50.0;
    moved.visible_bounds = moved.bounds;
    let adapter = FakePlatformAdapter::new(fixture);
    let clock = FakeClock::default();
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    chunks.unbounded_send(Ok("Revised".into())).unwrap();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, _| pending.lock().unwrap().take().unwrap().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            adapter.set_field_geometry(moved);
            clock.advance(Duration::from_millis(100));
            step(None);
            assert!(matches!(
                surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite {
                    streaming: true,
                    ..
                })
            ));

            adapter.lose_focus_without_event();
            clock.advance(Duration::from_millis(100));
            step(None);
            assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
            assert!(chunks.is_closed());
            assert_eq!(adapter.replace_count(), 0);
        },
    );
}

#[test]
fn a_caught_escape_precedes_a_tone_command_queued_as_capture_returns() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let clock = FakeClock::default();
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::scripted(clock.clone(), []),
        clock,
    )
    .with_rewriter(FakeRewrite(|_, _| stream::pending().boxed()));
    let (send, receive) = mpsc::unbounded();
    let surfaces = Mutex::new(Vec::new());
    let mut switched = false;
    let mut run = pin!(core.run(receive, |state| {
        if matches!(&state, SurfaceState::Rewrite { card, .. } if card.catches_keys) && !switched {
            switched = true;
            send.unbounded_send(Command::Trigger(Trigger::Rewrite))
                .unwrap();
        }
        surfaces.lock().unwrap().push(state);
    }));
    send.unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let reply = adapter.pause_next_catch_reply();
    send.unbounded_send(Command::SurfaceDrawn(rewrite_frame(&surfaces)))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(adapter.press_key(CaughtKey::Escape));
    drop(reply);
    assert!(run.as_mut().now_or_never().is_none());
    assert!(surfaces.lock().unwrap().contains(&SurfaceState::Idle));
}

#[test]
fn a_closed_stream_with_an_early_return_never_advertises_capture() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(|_, _| stream::pending().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let reply = adapter.pause_next_catch_reply();
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            adapter.drop_key_capture();
            let _retry = adapter.pause_next_catch_keys();
            drop(reply);
            step(None);
            assert!(!surfaces.lock().unwrap().iter().any(|state| {
                matches!(state, SurfaceState::Rewrite { card, .. } if card.catches_keys)
            }));
            assert_eq!(adapter.replace_count(), 0);
        },
    );
}

#[test]
fn a_closed_capture_reply_never_publishes_rewrite_hints() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(|_, _| stream::iter([Ok("Ready".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            let reply = adapter.pause_next_catch_reply();
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.key_lease().is_some());
            adapter.drop_key_capture();
            let retry = adapter.pause_next_catch_reply();
            drop(reply);
            step(None);
            assert!(
                !surfaces.lock().unwrap().iter().any(|state| {
                    matches!(state, SurfaceState::Rewrite { card, .. } if card.catches_keys)
                }),
                "a dead subscription advertised Return"
            );
            // The replacement stream caught Esc before its reply reached Core.
            assert!(adapter.press_key(CaughtKey::Escape));
            drop(retry);
            step(None);
            assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
        },
    );
}

#[test]
fn a_transient_capture_failure_during_streaming_does_not_disable_the_ready_card() {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &FakeClock::default(),
        FakeRewrite(move |_, _| pending.lock().unwrap().take().unwrap().boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            adapter.set_can_catch_keys(false);
            adapter.drop_key_capture();
            step(None);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, .. }) if !card.catches_keys));
            adapter.set_can_catch_keys(true);
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Ready"));
        },
    );
}

#[test]
fn a_slow_rewrite_can_finish_and_renew_while_capture_recovery_is_pending() {
    finish_during_recovery(false);
}

#[test]
fn a_slow_rewrite_can_finish_while_recovery_is_checking_focus() {
    finish_during_recovery(true);
}

fn finish_during_recovery(checking_focus: bool) {
    let adapter = FakePlatformAdapter::new(placed("Draft"));
    let clock = FakeClock::default();
    let (chunks, pending) = mpsc::unbounded();
    let pending = Mutex::new(Some(pending));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(move |_, tone: Tone| match pending.lock().unwrap().take() {
            Some(stream) => stream.boxed(),
            None => stream::iter([Ok(tone.label().to_owned())]).boxed(),
        }),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            clock.advance(Duration::from_secs(29));
            let retry = if checking_focus {
                adapter.pause_next_focus_reply()
            } else {
                adapter.pause_next_catch_keys()
            };
            adapter.drop_key_capture();
            step(None);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, streaming: true, .. }) if !card.catches_keys));
            chunks.unbounded_send(Ok("Ready".into())).unwrap();
            chunks.close_channel();
            step(None);
            assert!(matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite { card, streaming: false, .. }) if card.catches_keys));
            drop(retry);
            assert_eq!(
                adapter.key_lease().unwrap().1,
                Some(clock.now() + Duration::from_secs(60))
            );
            clock.advance(Duration::from_secs(2));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Tab));
            step(None);
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(
                adapter.field_text().as_deref(),
                Some(Tone::Friendly.label())
            );
        },
    );
}

#[test]
fn key_capture_restart_re_arms_rewrite_keys_or_falls_back_to_clicks() {
    let adapter = FakePlatformAdapter::new(placed("Original"));
    let clock = FakeClock::default();
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::iter([Ok("Revised".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));

            let focus = adapter.pause_next_focus_reply();
            let capture = adapter.pause_next_catch_keys();
            adapter.drop_key_capture();
            step(None);
            let hints = || {
                matches!(surfaces.lock().unwrap().last(),
                Some(SurfaceState::Rewrite {card, ..}) if card.catches_keys)
            };
            assert!(!hints(), "Return advertised during focus lookup");
            drop(focus);
            step(None);
            assert!(!hints(), "Return advertised before capture succeeded");
            drop(capture);
            step(None);
            assert!(hints());
            assert!(adapter.key_lease().is_some());
            assert!(adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(adapter.field_text().as_deref(), Some("Revised"));
        },
    );

    let adapter = FakePlatformAdapter::new(placed("Original"));
    run_with(
        &adapter,
        &clock,
        FakeRewrite(|_, _| stream::iter([Ok("Revised".into())]).boxed()),
        |step, surfaces| {
            step(Some(Command::Trigger(Trigger::Rewrite)));
            step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));

            // Capture disappeared after draw. Drop the hints and require a fresh frame.
            let old = rewrite_frame(surfaces);
            adapter.set_can_catch_keys(false);
            adapter.drop_key_capture();
            step(None);
            let frame = rewrite_frame(surfaces);
            assert_ne!(frame, old);
            assert!(
                matches!(surfaces.lock().unwrap().last(), Some(SurfaceState::Rewrite {card, ..}) if !card.catches_keys)
            );
            step(Some(Command::SurfaceDrawn(frame)));
            step(Some(Command::RewriteAction {
                frame,
                action: RewriteAction::Accept,
            }));
            assert_eq!(adapter.field_text().as_deref(), Some("Revised"));
        },
    );
}

#[test]
fn tone_clicks_use_the_original_selection_and_only_the_current_drawn_frame() {
    for catches_keys in [true, false] {
        let mut field = placed("This is really long!");
        field.selection = Some(8..19);
        field.can_catch_keys = catches_keys;
        let adapter = FakePlatformAdapter::new(field);
        run_with(
            &adapter,
            &FakeClock::default(),
            FakeRewrite(|passage, tone: Tone| {
                assert_eq!(passage, "really long");
                stream::iter([Ok(tone.label().to_owned())]).boxed()
            }),
            |step, surfaces| {
                let click = |frame, action| Some(Command::RewriteAction { frame, action });
                step(Some(Command::Trigger(Trigger::Rewrite)));
                let mut frame = rewrite_frame(surfaces);
                for tone in [Tone::Formal, Tone::Friendly, Tone::Concise] {
                    let select = RewriteAction::SelectTone(tone);
                    step(click(frame, select));
                    assert_eq!(rewrite_frame(surfaces), frame, "undrawn card");
                    step(Some(Command::SurfaceDrawn(frame)));
                    step(click(frame, select));
                    let next = rewrite_frame(surfaces);
                    assert_ne!(frame, next);
                    step(click(frame, RewriteAction::SelectTone(Tone::Friendly)));
                    step(click(frame, RewriteAction::Accept));
                    assert_eq!(rewrite_frame(surfaces), next);
                    assert_eq!(adapter.replace_count(), 0);
                    assert!(matches!(surfaces.lock().unwrap().last(),
                        Some(SurfaceState::Rewrite {card, streaming:false, ..})
                        if card.tone == tone && card.text == tone.label() && card.catches_keys == catches_keys));
                    frame = next;
                }
                step(Some(Command::SurfaceDrawn(frame)));
                step(click(frame, RewriteAction::SelectTone(Tone::Concise)));
                assert_eq!(rewrite_frame(surfaces), frame, "selected tab is inert");
                step(click(frame, RewriteAction::Accept));
                assert_eq!(adapter.field_text().as_deref(), Some("This is Concise!"));
            },
        );
    }
}

#[test]
fn rewrite_uses_the_writers_quotes_in_the_final_preview_and_write() {
    for (original, answer, expected) in [
        (
            "It’s “fine”.",
            "It's \"fine\". I've agreed.",
            "It’s “fine”. I’ve agreed.",
        ),
        ("We’re 'ready'.", "I've said 'yes'.", "I’ve said 'yes'."),
        (
            "It's late.i’ve been here.",
            "It's late. I've been here.",
            "It's late. I’ve been here.",
        ),
        (
            "It's late.i've been here.",
            "It’s late. I’ve been here.",
            "It's late. I've been here.",
        ),
        ("We’re ready.", "I've finished.", "I’ve finished."),
        ("‘Yes’ and “OK”", "'Sure' and \"no\"", "‘Sure’ and “no”"),
        ("I have plans.", "I've made plans.", "I've made plans."),
        (
            "It’s Bob's.",
            "It's Bob's. I've left.",
            "It’s Bob's. I've left.",
        ),
    ] {
        let adapter = FakePlatformAdapter::new(placed(original));
        run_with(
            &adapter,
            &FakeClock::default(),
            FakeRewrite(move |_, _| {
                stream::iter([Ok(answer[..1].into()), Ok(answer[1..].into())]).boxed()
            }),
            |step, surfaces| {
                step(Some(Command::Trigger(Trigger::Rewrite)));
                let frame = rewrite_frame(surfaces);
                assert!(
                    matches!(surfaces.lock().unwrap().last(), Some(SurfaceState::Rewrite {card, streaming: false, ..}) if card.text == expected)
                );
                step(Some(Command::SurfaceDrawn(frame)));
                assert!(adapter.press_key(CaughtKey::Enter));
                step(None);
                assert_eq!(adapter.field_text().as_deref(), Some(expected));
            },
        );
    }
}

#[test]
fn an_incomplete_rewrite_leaves_undo_to_the_editor() {
    for unconfirmed in [false, true] {
        let adapter = FakePlatformAdapter::new(placed("Original"));
        if unconfirmed {
            adapter.fail_next_replace_after(0, gram_core::platform::PlatformError::Changed);
        } else {
            adapter.limit_next_replace(0);
        }
        run_with(
            &adapter,
            &FakeClock::default(),
            FakeRewrite(|_, _| stream::iter([Ok("Preview".into())]).boxed()),
            |step, surfaces| {
                step(Some(Command::Trigger(Trigger::Rewrite)));
                step(Some(Command::SurfaceDrawn(rewrite_frame(surfaces))));
                assert!(adapter.press_key(CaughtKey::Enter));
                step(None);
                assert!(matches!(
                    surfaces.lock().unwrap().last(),
                    Some(SurfaceState::Notice {
                        notice: gram_core::Notice::RewriteStopped,
                        ..
                    })
                ));
                assert!(!adapter.press_key(CaughtKey::Undo));
            },
        );
    }
}
