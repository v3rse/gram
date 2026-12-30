//! The local Provider asks before it downloads anything (GRAM-39). These tests drive the core
//! with a Provider that offers a download and a fake download the test controls.

use std::{
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::{
    CardKind, CaughtKey, Clock, Command, Core, DownloadError, DownloadOffer, DownloadProgress,
    DownloadStream, RewriteAction, RewriteStream, Rewriter, SurfaceError, SurfaceState, Tone,
    Trigger,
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

type DownloadItem = Result<DownloadProgress, DownloadError>;

/// A Provider with no model on disk until the test says the download finished.
#[derive(Clone, Default)]
struct NeedsModel {
    installed: Arc<AtomicBool>,
    downloads: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    in_flight: Arc<Mutex<Option<DownloadProgress>>>,
    rewrites: Arc<Mutex<Vec<(String, Tone)>>>,
    progress: Arc<Mutex<Option<mpsc::UnboundedSender<DownloadItem>>>>,
}

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl NeedsModel {
    fn send(&self, item: DownloadItem) {
        let progress = self.progress.lock().unwrap();
        progress.as_ref().unwrap().unbounded_send(item).unwrap();
    }

    /// The files are on disk and the download stream ends.
    fn finish(&self) {
        self.installed.store(true, Ordering::SeqCst);
        self.progress.lock().unwrap().take();
    }
}

impl Rewriter for NeedsModel {
    fn rewrite(&self, text: String, tone: Tone) -> RewriteStream<'_> {
        self.rewrites.lock().unwrap().push((text, tone));
        stream::iter([Ok("Shorter".into())]).boxed()
    }

    fn download_offer(&self, _trigger: Trigger) -> Option<DownloadOffer> {
        (!self.installed.load(Ordering::SeqCst)).then(|| DownloadOffer {
            name: "Qwen3.5-0.8B".into(),
            bytes: 570_000_000,
        })
    }

    fn download(&self, trigger: Trigger, offer: &DownloadOffer) -> DownloadStream<'_> {
        assert_eq!(Some(offer), self.download_offer(trigger).as_ref());
        self.downloads.fetch_add(1, Ordering::SeqCst);
        let (send, receive) = mpsc::unbounded();
        *self.progress.lock().unwrap() = Some(send);
        let guard = SetOnDrop(self.dropped.clone());
        receive
            .map(move |item| {
                let _keep = &guard;
                item
            })
            .boxed()
    }

    fn download_progress(&self) -> Option<DownloadProgress> {
        *self.in_flight.lock().unwrap()
    }

    fn cancel_download(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.in_flight.lock().unwrap().take();
    }
}

struct Fixture {
    adapter: FakePlatformAdapter,
    clock: FakeClock,
    provider: NeedsModel,
}

impl Fixture {
    fn new() -> Self {
        Self {
            adapter: FakePlatformAdapter::new(placed("Original text")),
            clock: FakeClock::default(),
            provider: NeedsModel::default(),
        }
    }

    fn run(&self, script: impl FnOnce(&mut dyn FnMut(Option<Command>), &Mutex<Vec<SurfaceState>>)) {
        let mut core = Core::new(
            self.adapter.clone(),
            FakeCorrector::scripted(self.clock.clone(), []),
            self.clock.clone(),
        )
        .with_rewriter(self.provider.clone());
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
}

fn last_card(surfaces: &Mutex<Vec<SurfaceState>>) -> gram_core::RewriteCard {
    match surfaces.lock().unwrap().last().unwrap() {
        SurfaceState::Rewrite { card, .. } => card.clone(),
        other => panic!("expected a Rewrite card, got {other:?}"),
    }
}

fn draw(step: &mut dyn FnMut(Option<Command>), surfaces: &Mutex<Vec<SurfaceState>>) {
    step(Some(Command::SurfaceDrawn(last_card(surfaces).frame)));
}

#[test]
fn missing_models_respect_password_fields_and_give_a_settings_path_without_card_space() {
    for trigger in Trigger::ALL {
        let fixture = Fixture::new();
        let mut password = placed("protected");
        password.is_password = true;
        fixture.adapter.set_focused_field(Some(password));
        fixture.run(|step, surfaces| {
            step(Some(Command::Trigger(trigger)));
            assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
            assert_eq!(fixture.adapter.read_count(), 0);
        });

        fixture
            .adapter
            .set_focused_field(Some(FakeField::new("sample")));
        fixture.adapter.set_field_geometry_missing();
        fixture.run(|step, surfaces| {
            step(Some(Command::Trigger(trigger)));
            assert!(matches!(
                surfaces.lock().unwrap().last(),
                Some(SurfaceState::Notice {
                    notice: gram_core::Notice::DownloadModel,
                    ..
                })
            ));
            assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
        });
    }
}

#[test]
fn setup_shortcut_uses_offline_spelling_and_the_desktop_undo_guard() {
    for changed in [false, true] {
        let mut sample = placed("teh dog");
        sample.is_setup_practice = true;
        let adapter = FakePlatformAdapter::new(sample);
        let remote = FakeCorrector::new([]);
        let practice = FakeCorrector::new([gram_core::Correction::new(0..3, "the")]);
        let mut core = Core::new(adapter.clone(), remote.clone(), FakeClock::default())
            .with_spelling_corrector(practice.clone())
            .with_rewriter(NeedsModel::default());
        let (send, receive) = mpsc::unbounded();
        let mut run = pin!(core.run(receive, |_| {}));
        for trigger in [Trigger::Review, Trigger::Rewrite] {
            send.unbounded_send(Command::Trigger(trigger)).unwrap();
            assert!(run.as_mut().now_or_never().is_none());
            assert_eq!(adapter.read_count(), 0);
        }
        send.unbounded_send(Command::Trigger(Trigger::Fix)).unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(adapter.field_text().as_deref(), Some("the dog"));
        assert_eq!(practice.requests().len(), 1);
        assert!(remote.requests().is_empty());
        if changed {
            adapter.set_field_text("the dog!");
        }
        assert!(adapter.press_key(CaughtKey::Undo));
        assert!(run.as_mut().now_or_never().is_none());
        let expected = if changed { "the dog!" } else { "teh dog" };
        assert_eq!(adapter.field_text().as_deref(), Some(expected));
    }
}

#[test]
fn repeating_review_does_not_replace_a_drawn_consent_card() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Review)));
        draw(step, surfaces);
        let shown = surfaces.lock().unwrap().len();
        step(Some(Command::Trigger(Trigger::Review)));
        assert_eq!(surfaces.lock().unwrap().len(), shown);
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn fix_and_review_ask_before_download_and_never_apply_a_delayed_edit() {
    for trigger in [Trigger::Fix, Trigger::Review] {
        let fixture = Fixture::new();
        fixture.run(|step, surfaces| {
            step(Some(Command::Trigger(trigger)));
            let card = last_card(surfaces);
            assert!(matches!(card.kind, CardKind::Offer(_)));
            assert!(card.text.contains("Qwen3.5-0.8B"));
            assert_eq!(fixture.adapter.read_count(), 0);
            assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
            assert!(!fixture.adapter.press_key(CaughtKey::Enter));
            draw(step, surfaces);
            assert!(fixture.adapter.press_key(CaughtKey::Escape));
            step(None);
            assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);

            step(Some(Command::Trigger(trigger)));
            draw(step, surfaces);
            assert!(fixture.adapter.press_key(CaughtKey::Enter));
            step(None);
            assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
            fixture.provider.send(Ok(DownloadProgress {
                done: 50,
                total: 100,
            }));
            step(None);
            assert!(last_card(surfaces).text.contains("50%"));
            fixture.provider.finish();
            step(None);
            assert!(
                matches!(surfaces.lock().unwrap().last(), Some(SurfaceState::Notice {
                notice: gram_core::Notice::ModelReady(action), ..
            }) if *action == trigger)
            );
            assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
            assert_eq!(fixture.adapter.replace_count(), 0);
        });
    }
}

#[test]
fn download_without_pre_edit_capture_requires_the_drawn_offers_button() {
    let fixture = Fixture::new();
    fixture.adapter.set_can_catch_keys(false);
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        let offer = last_card(surfaces);
        assert!(!offer.catches_keys);
        assert!(offer.text.contains("570 MB"));
        let click = |frame, action| Some(Command::RewriteAction { frame, action });
        step(click(offer.frame, RewriteAction::Download));
        draw(step, surfaces);
        step(Some(Command::Trigger(Trigger::Rewrite)));
        assert!(!fixture.adapter.press_key(CaughtKey::Enter));
        assert!(!fixture.adapter.press_key(CaughtKey::Escape));
        step(click(offer.frame, RewriteAction::Accept));
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);

        step(click(offer.frame, RewriteAction::Download));
        let progress = last_card(surfaces);
        assert!(matches!(progress.kind, CardKind::Downloading(_)));
        draw(step, surfaces);
        step(click(offer.frame, RewriteAction::Download));
        step(click(offer.frame, RewriteAction::Dismiss));
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
        assert!(!fixture.provider.cancelled.load(Ordering::SeqCst));
        assert_eq!(fixture.adapter.replace_count(), 0);
        step(click(progress.frame, RewriteAction::Dismiss));
        assert!(fixture.provider.cancelled.load(Ordering::SeqCst));
        assert!(fixture.provider.dropped.load(Ordering::SeqCst));
        assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
    });
}

#[test]
fn an_offer_button_cannot_start_a_download_after_focus_moved() {
    let fixture = Fixture::new();
    fixture.adapter.set_can_catch_keys(false);
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        let offer = last_card(surfaces);
        draw(step, surfaces);
        fixture.adapter.lose_focus_without_event();
        step(Some(Command::RewriteAction {
            frame: offer.frame,
            action: RewriteAction::Download,
        }));
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
        assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
    });
}

#[test]
fn asks_before_downloading_and_only_enter_and_escape_act() {
    let fixture = Fixture::new();
    let start = fixture.clock.now();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        let card = last_card(surfaces);
        assert_eq!(
            card.kind,
            CardKind::Offer(DownloadOffer {
                name: "Qwen3.5-0.8B".into(),
                bytes: 570_000_000,
            })
        );
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
        assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
        assert!(
            !fixture.adapter.press_key(CaughtKey::Enter),
            "Enter cannot start a download the user has not seen"
        );

        draw(step, surfaces);
        let (keys, deadline) = fixture.adapter.key_lease().unwrap();
        assert_eq!(keys, [CaughtKey::Enter, CaughtKey::Escape]);
        assert_eq!(deadline, Some(start + Duration::from_secs(60)));

        let shown = surfaces.lock().unwrap().len();
        step(Some(Command::CaughtKey(CaughtKey::Tab)));
        assert_eq!(surfaces.lock().unwrap().len(), shown, "Tab does nothing");
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
        assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
    });
    assert_eq!(fixture.adapter.replace_count(), 0);
}

#[test]
fn enter_downloads_then_runs_the_requested_rewrite_without_another_key() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);

        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
        assert_eq!(
            last_card(surfaces).kind,
            CardKind::Downloading(DownloadProgress {
                done: 0,
                total: 570_000_000
            })
        );
        let (keys, deadline) = fixture.adapter.key_lease().unwrap();
        assert_eq!(keys, [CaughtKey::Escape]);
        assert!(deadline.is_some(), "every lease has a deadline");

        fixture.provider.send(Ok(DownloadProgress {
            done: 285_000_000,
            total: 570_000_000,
        }));
        step(None);
        assert_eq!(
            last_card(surfaces).kind,
            CardKind::Downloading(DownloadProgress {
                done: 285_000_000,
                total: 570_000_000
            })
        );
        assert!(fixture.provider.rewrites.lock().unwrap().is_empty());

        fixture.provider.finish();
        step(None);
        assert_eq!(
            *fixture.provider.rewrites.lock().unwrap(),
            [("Original text".into(), Tone::Concise)]
        );
        let card = last_card(surfaces);
        assert_eq!(card.kind, CardKind::Preview);
        assert_eq!(card.text, "Shorter");

        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        assert_eq!(fixture.adapter.field_text().as_deref(), Some("Shorter"));
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
}

#[test]
fn escape_cancels_the_download_and_leaves_the_field_alone() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        assert!(!fixture.provider.dropped.load(Ordering::SeqCst));

        assert!(fixture.adapter.press_key(CaughtKey::Escape));
        step(None);
        assert!(
            fixture.provider.dropped.load(Ordering::SeqCst),
            "dropping the stream is how a download is cancelled"
        );
        assert!(
            fixture.provider.cancelled.load(Ordering::SeqCst),
            "Escape explicitly cancels the background download"
        );
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Idle)
        ));
        assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
    });
    assert_eq!(fixture.adapter.replace_count(), 0);
    assert_eq!(
        fixture.adapter.field_text().as_deref(),
        Some("Original text")
    );
}

#[test]
fn escape_on_the_asking_card_never_starts_a_download() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Escape));
        step(None);
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Idle)
        ));
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_failed_check_shows_an_error_and_never_rewrites() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        fixture.provider.send(Err(DownloadError::Mismatch));
        step(None);

        let surfaces = surfaces.lock().unwrap();
        let Some(SurfaceState::Error { error, .. }) = surfaces.last() else {
            panic!("expected an error capsule");
        };
        assert_eq!(*error, SurfaceError::Download(DownloadError::Mismatch));
        assert_eq!(
            surfaces.last().unwrap().label().as_deref(),
            Some("Model download failed its SHA-256 check")
        );
        assert!(fixture.provider.dropped.load(Ordering::SeqCst));
        assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
    });
}

#[test]
fn a_network_failure_shows_an_error_too() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        fixture.provider.send(Err(DownloadError::Failed));
        step(None);
        assert_eq!(
            surfaces.lock().unwrap().last().unwrap().label().as_deref(),
            Some("Model download failed")
        );
    });
}

#[test]
fn the_asking_card_fades_and_gives_the_keys_back() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        fixture.clock.advance(Duration::from_secs(60));
        step(None);
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Idle)
        ));
        assert!(fixture.adapter.key_lease().is_none());
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn enter_at_the_asking_cards_lease_deadline_does_not_start_a_download() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        fixture.clock.advance(Duration::from_secs(60));
        step(Some(Command::CaughtKey(CaughtKey::Enter)));
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Idle)
        ));
        assert!(fixture.adapter.key_lease().is_none());
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
}

#[test]
fn a_long_download_renews_its_escape_lease_and_a_new_press_of_the_key_changes_nothing() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        let (_, first) = fixture.adapter.key_lease().unwrap();

        fixture.clock.advance(Duration::from_secs(10 * 60));
        step(None);
        let (keys, renewed) = fixture.adapter.key_lease().unwrap();
        assert_eq!(keys, [CaughtKey::Escape]);
        assert!(
            renewed > first,
            "Esc stays available for as long as it downloads"
        );

        step(Some(Command::Trigger(Trigger::Rewrite)));
        assert!(!fixture.provider.dropped.load(Ordering::SeqCst));
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn a_focus_change_cancels_the_download() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        fixture.adapter.set_focused_field(None);
        step(None);
        assert!(fixture.provider.dropped.load(Ordering::SeqCst));
        assert!(
            !fixture.provider.cancelled.load(Ordering::SeqCst),
            "focusing away detaches the toast without cancelling a background download"
        );
        assert!(matches!(
            surfaces.lock().unwrap().last(),
            Some(SurfaceState::Idle)
        ));
    });
}

#[test]
fn an_unrelated_focus_event_does_not_cancel_the_offer_or_download() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        fixture.adapter.signal_focus_change();
        step(None);
        assert!(matches!(last_card(surfaces).kind, CardKind::Offer(_)));

        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);
        fixture.adapter.signal_focus_change();
        step(None);
        assert!(!fixture.provider.dropped.load(Ordering::SeqCst));
        assert!(matches!(last_card(surfaces).kind, CardKind::Downloading(_)));
    });
}

#[test]
fn key_capture_exit_keeps_the_offer_and_download_clickable() {
    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        fixture.adapter.set_can_catch_keys(false);
        fixture.adapter.drop_key_capture();
        step(None);
        let offer = last_card(surfaces);
        assert!(matches!(offer.kind, CardKind::Offer(_)));
        assert!(!offer.catches_keys);
        draw(step, surfaces);
        step(Some(Command::RewriteAction {
            frame: offer.frame,
            action: RewriteAction::Download,
        }));
        assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
    });

    let fixture = Fixture::new();
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        draw(step, surfaces);
        assert!(fixture.adapter.press_key(CaughtKey::Enter));
        step(None);

        fixture.adapter.set_can_catch_keys(false);
        fixture.adapter.drop_key_capture();
        step(None);
        assert!(!fixture.provider.dropped.load(Ordering::SeqCst));
        let card = last_card(surfaces);
        assert!(matches!(card.kind, CardKind::Downloading(_)));
        assert!(!card.catches_keys);

        // The download lost Esc, but the preview can acquire its own tap.
        fixture.adapter.set_can_catch_keys(true);
        fixture.provider.finish();
        step(None);
        assert!(!last_card(surfaces).catches_keys);
        draw(step, surfaces);
        assert!(last_card(surfaces).catches_keys);
        assert!(fixture.adapter.press_key(CaughtKey::Escape));
        step(None);
        assert_eq!(surfaces.lock().unwrap().last(), Some(&SurfaceState::Idle));
    });
}

#[test]
fn a_provider_with_nothing_to_download_goes_straight_to_the_rewrite() {
    let fixture = Fixture::new();
    fixture.provider.installed.store(true, Ordering::SeqCst);
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        assert_eq!(last_card(surfaces).kind, CardKind::Preview);
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.provider.rewrites.lock().unwrap().len(), 1);
}

#[test]
fn reopening_rewrite_while_download_is_in_progress_reattaches_to_live_progress() {
    let fixture = Fixture::new();
    *fixture.provider.in_flight.lock().unwrap() = Some(DownloadProgress {
        done: 228_000_000,
        total: 570_000_000,
    });
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        let card = last_card(surfaces);
        assert_eq!(
            card.kind,
            CardKind::Downloading(DownloadProgress {
                done: 228_000_000,
                total: 570_000_000,
            }),
            "re-attaches directly to live progress without asking consent again"
        );
        assert!(card.text.contains("40%"), "{}", card.text);

        fixture.provider.send(Ok(DownloadProgress {
            done: 456_000_000,
            total: 570_000_000,
        }));
        step(None);
        assert!(last_card(surfaces).text.contains("80%"));

        *fixture.provider.in_flight.lock().unwrap() = None;
        fixture.provider.finish();
        step(None);
        assert_eq!(last_card(surfaces).kind, CardKind::Preview);
        assert_eq!(last_card(surfaces).text, "Shorter");
    });
    assert_eq!(fixture.provider.downloads.load(Ordering::SeqCst), 1);
}

#[test]
fn cancelling_from_settings_closes_an_attached_toast_quietly() {
    let fixture = Fixture::new();
    *fixture.provider.in_flight.lock().unwrap() = Some(DownloadProgress {
        done: 114_000_000,
        total: 570_000_000,
    });
    fixture.run(|step, surfaces| {
        step(Some(Command::Trigger(Trigger::Rewrite)));
        assert!(matches!(last_card(surfaces).kind, CardKind::Downloading(_)));

        fixture.provider.send(Err(DownloadError::Cancelled));
        step(None);
        assert!(
            matches!(surfaces.lock().unwrap().last(), Some(SurfaceState::Idle)),
            "cancelling in Settings closes an attached toast quietly without an error capsule"
        );
    });
    assert!(fixture.provider.rewrites.lock().unwrap().is_empty());
}
