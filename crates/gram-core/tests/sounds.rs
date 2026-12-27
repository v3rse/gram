//! Sound events at the core seam (GRAM-37).
//!
//! The core names the sound; the daemon plays it. Each sound comes right after the surface it
//! belongs to, and none comes when sounds are muted.

use std::{
    pin::pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{FutureExt, channel::mpsc};
use gram_core::testing::{
    FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedCorrection,
};
use gram_core::{
    CaughtKey, Command, Config, Core, Correction, CorrectionError, Notice, Sound, SurfaceError,
    SurfaceState, Trigger,
};

#[derive(Debug, PartialEq)]
enum Heard {
    Surface(&'static str),
    Sound(Sound),
}

fn kind(state: &SurfaceState) -> &'static str {
    match state {
        SurfaceState::Busy { .. } => "busy",
        SurfaceState::Applied { .. } => "applied",
        SurfaceState::Error { .. } => "error",
        SurfaceState::Notice { .. } => "notice",
        SurfaceState::Idle => "idle",
        _ => "other",
    }
}

/// Run each batch of commands to quiet, recording surfaces and sounds in the order they came.
fn run(
    corrector: FakeCorrector,
    field: FakeField,
    batches: impl IntoIterator<Item = Vec<Command>>,
) -> Vec<Heard> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let clock = FakeClock::default();
    let mut core = Core::new(FakePlatformAdapter::new(field), corrector, clock);
    let sink = log.clone();
    core.set_sound_sink(move |sound| sink.lock().unwrap().push(Heard::Sound(sound)));
    let (commands, inbox) = mpsc::unbounded();
    {
        let surfaces = log.clone();
        let mut run = pin!(core.run(inbox, move |state| {
            surfaces.lock().unwrap().push(Heard::Surface(kind(&state)))
        }));
        for batch in batches {
            for command in batch {
                commands.unbounded_send(command).unwrap();
            }
            assert!(run.as_mut().now_or_never().is_none());
        }
    }
    std::mem::take(&mut *log.lock().unwrap())
}

fn fix() -> Vec<Command> {
    vec![Command::Trigger(Trigger::Fix)]
}

fn muted() -> Vec<Command> {
    vec![Command::ConfigChanged(Config {
        sounds: false,
        ..Config::default()
    })]
}

fn unmuted() -> Vec<Command> {
    vec![Command::ConfigChanged(Config::default())]
}

fn a_typo() -> FakeCorrector {
    FakeCorrector::new([Correction::new(0..3, "the")])
}

fn failing() -> FakeCorrector {
    FakeCorrector::scripted(
        FakeClock::default(),
        [TimedCorrection {
            after: Duration::ZERO,
            result: Err(CorrectionError::Unavailable),
        }],
    )
}

#[test]
fn repeating_a_fix_plays_start_and_done_only_once() {
    let heard = run(a_typo(), FakeField::new("teh dog"), [fix(), fix()]);

    assert_eq!(
        heard,
        [
            Heard::Surface("busy"),
            Heard::Sound(Sound::Start),
            Heard::Surface("applied"),
            Heard::Sound(Sound::Done),
        ]
    );
}

#[test]
fn a_failed_fix_plays_start_then_error_after_the_error_capsule() {
    let heard = run(failing(), FakeField::new("teh dog"), [fix()]);

    assert_eq!(
        heard,
        [
            Heard::Surface("busy"),
            Heard::Sound(Sound::Start),
            Heard::Surface("error"),
            Heard::Sound(Sound::Error),
        ]
    );
}

#[test]
fn muted_sounds_leave_every_surface_in_place_and_play_nothing() {
    let heard = run(a_typo(), FakeField::new("teh dog"), [muted(), fix()]);

    assert_eq!(heard, [Heard::Surface("busy"), Heard::Surface("applied")]);

    let heard = run(failing(), FakeField::new("teh dog"), [muted(), fix()]);

    assert_eq!(heard, [Heard::Surface("busy"), Heard::Surface("error")]);
}

#[test]
fn mute_and_unmute_apply_to_the_next_sound_without_a_restart() {
    // Close the first result so that the muted Fix starts a new check.
    let dismiss = vec![Command::CaughtKey(CaughtKey::Escape)];
    let heard = run(
        a_typo(),
        FakeField::new("teh dog"),
        [fix(), dismiss, muted(), fix(), unmuted(), fix()],
    );

    let sounds: Vec<_> = heard
        .iter()
        .filter_map(|heard| match heard {
            Heard::Sound(sound) => Some(*sound),
            Heard::Surface(_) => None,
        })
        .collect();
    // The first Fix is heard; the second, while muted, is not; the third is heard again.
    assert_eq!(sounds, [Sound::Start, Sound::Done, Sound::Start]);
}

#[test]
fn notices_are_silent_after_the_start_sound() {
    // "Nothing to fix" is a notice; the orb did open, so only Start plays.
    let heard = run(FakeCorrector::new([]), FakeField::new("fine"), [fix()]);
    assert_eq!(
        heard,
        [
            Heard::Surface("busy"),
            Heard::Sound(Sound::Start),
            Heard::Surface("notice"),
        ]
    );
}

fn no_sound(heard: &[Heard]) -> bool {
    heard.iter().all(|heard| !matches!(heard, Heard::Sound(_)))
}

#[test]
fn blocked_fields_are_silent() {
    // A password field never reaches the orb: no sound at all.
    let mut password = FakeField::new("secret");
    password.is_password = true;
    assert!(no_sound(&run(a_typo(), password, [fix()])));

    // Neither does an app on the Blocklist: a notice, and no sound.
    let field = FakeField::new("teh dog");
    let blocklisted = vec![Command::ConfigChanged(Config {
        blocklist: [field.app.id.clone()].into(),
        ..Config::default()
    })];
    let heard = run(a_typo(), field, [blocklisted, fix()]);
    assert_eq!(heard, [Heard::Surface("notice")]);
}

#[test]
fn a_write_refused_because_the_text_changed_is_silent_after_the_start_sound() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let labels = Arc::new(Mutex::new(Vec::new()));
    let clock = FakeClock::default();
    let adapter = FakePlatformAdapter::new(FakeField::new("teh dog"));
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::from_secs(1),
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone());
    let sink = log.clone();
    core.set_sound_sink(move |sound| sink.lock().unwrap().push(Heard::Sound(sound)));
    let (commands, inbox) = mpsc::unbounded();
    {
        let (surfaces, labels) = (log.clone(), labels.clone());
        let mut run = pin!(core.run(inbox, move |state| {
            if let SurfaceState::Notice { .. } = state {
                labels
                    .lock()
                    .unwrap()
                    .push(state.label().unwrap().into_owned());
            }
            surfaces.lock().unwrap().push(Heard::Surface(kind(&state)))
        }));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        // The user types while the fix is being prepared, so the write is refused.
        adapter.set_field_text("teh dog barked");
        clock.advance(Duration::from_secs(1));
        assert!(run.as_mut().now_or_never().is_none());
    }

    assert_eq!(adapter.field_text().as_deref(), Some("teh dog barked"));
    assert_eq!(*labels.lock().unwrap(), ["Text changed. Press again."]);
    assert_eq!(
        *log.lock().unwrap(),
        [
            Heard::Surface("busy"),
            Heard::Sound(Sound::Start),
            Heard::Surface("notice"),
        ]
    );
}

#[test]
fn muting_tells_the_silencer_once_so_waiting_sounds_can_be_dropped() {
    let silenced = Arc::new(Mutex::new(0));
    let mut core = Core::new(
        FakePlatformAdapter::new(FakeField::new("teh dog")),
        a_typo(),
        FakeClock::default(),
    );
    let count = silenced.clone();
    core.set_sound_silencer(move || *count.lock().unwrap() += 1);
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    let mut send = |batch: Vec<Command>| {
        for command in batch {
            commands.unbounded_send(command).unwrap();
        }
        assert!(run.as_mut().now_or_never().is_none());
        *silenced.lock().unwrap()
    };

    assert_eq!(send(unmuted()), 0);
    assert_eq!(send(muted()), 1);
    // Already muted: nothing is waiting, so nothing to drop.
    assert_eq!(send(muted()), 1);
    assert_eq!(send(unmuted()), 1);
    assert_eq!(send(muted()), 2);
}

#[test]
fn a_text_changed_notice_is_not_an_error_sound() {
    let notice = SurfaceState::Notice {
        notice: Notice::TextChanged,
        placement: None,
    };
    assert_eq!(Sound::for_state(&notice), None);
    let error = SurfaceState::Error {
        error: SurfaceError::Correction(CorrectionError::Unavailable),
        hotkey: None,
        placement: None,
    };
    assert_eq!(Sound::for_state(&error), Some(Sound::Error));
}
