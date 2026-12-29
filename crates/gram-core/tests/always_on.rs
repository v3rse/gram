use std::{
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::{
    CaughtKey, Chord, Command, Config, Core, Correction, CorrectionError, CorrectionStream,
    Corrector, Notice, Pause, SurfaceState, Trigger,
    logline::{DiagnosticLog, EventCode, Level},
    platform::{FieldGeometry, PlatformError, ScreenRect},
    testing::{FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedCorrection},
};

/// One Correction per "teh". The text decides, so a clean re-check finds nothing.
#[derive(Clone, Default)]
struct Typos(Arc<AtomicUsize>);

impl Corrector for Typos {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.0.fetch_add(1, Ordering::SeqCst);
        stream::iter(
            text.match_indices("teh")
                .map(|(start, _)| Ok(Correction::new(start..start + 3, "the"))),
        )
        .boxed()
    }
}

type Surfaces = Arc<Mutex<Vec<SurfaceState>>>;

struct Rig {
    adapter: FakePlatformAdapter,
    clock: FakeClock,
    checks: Arc<AtomicUsize>,
    surfaces: Surfaces,
    commands: mpsc::UnboundedSender<Command>,
}

impl Rig {
    fn new(
        field: FakeField,
    ) -> (
        Self,
        Core<FakePlatformAdapter, Typos, FakeClock>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let typos = Typos::default();
        let checks = typos.0.clone();
        let (mut rig, core, inbox) = Self::with_corrector(field, typos);
        rig.checks = checks;
        (rig, core, inbox)
    }

    fn with_corrector<C: Corrector>(
        field: FakeField,
        corrector: C,
    ) -> (
        Self,
        Core<FakePlatformAdapter, C, FakeClock>,
        mpsc::UnboundedReceiver<Command>,
    ) {
        let adapter = FakePlatformAdapter::new(field);
        let clock = FakeClock::default();
        let core = Core::new(adapter.clone(), corrector, clock.clone());
        let (commands, inbox) = mpsc::unbounded();
        let rig = Self {
            adapter,
            clock,
            checks: Arc::default(),
            surfaces: Surfaces::default(),
            commands,
        };
        (rig, core, inbox)
    }

    fn send(&self, command: Command) {
        self.commands.unbounded_send(command).unwrap();
    }

    fn configure(&self, always_on: bool, pause: Pause) {
        self.send(Command::ConfigChanged(
            Config::default()
                .with_always_on(always_on)
                .with_pause(pause),
        ));
    }

    fn advance(&self, millis: u64) {
        self.clock.advance(Duration::from_millis(millis));
    }

    fn checks(&self) -> usize {
        self.checks.load(Ordering::SeqCst)
    }

    fn surfaces(&self) -> Vec<SurfaceState> {
        self.surfaces.lock().unwrap().clone()
    }

    fn labels(&self) -> Vec<Option<String>> {
        self.surfaces()
            .iter()
            .map(|state| state.label().map(|label| label.into_owned()))
            .collect()
    }

    fn emit(&self) -> impl FnMut(SurfaceState) + Send + use<> {
        let surfaces = self.surfaces.clone();
        move |state| surfaces.lock().unwrap().push(state)
    }
}

macro_rules! step {
    ($run:expr) => {
        assert!($run.as_mut().now_or_never().is_none())
    };
}

fn window_geometry() -> FieldGeometry {
    let window = ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 600.0,
        height: 400.0,
    };
    let bounds = ScreenRect {
        x: 140.0,
        y: 100.0,
        width: 220.0,
        height: 20.0,
    };
    FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window,
        work_area: window,
    }
}

#[test]
fn always_on_is_off_by_default() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("teh dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    step!(run);

    rig.adapter.set_field_text("teh dog and teh cat");
    step!(run);
    rig.advance(5_000);
    step!(run);

    assert_eq!(rig.checks(), 0);
    assert_eq!(rig.adapter.read_count(), 0);
    assert!(rig.surfaces().is_empty());
}

#[test]
fn checks_after_each_pause_setting_and_not_before() {
    for (pause, millis) in [
        (Pause::Ms500, 500),
        (Pause::Ms700, 700),
        (Pause::Ms1200, 1200),
    ] {
        let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
        let mut run = pin!(core.run(inbox, rig.emit()));
        rig.configure(true, pause);
        step!(run);

        rig.adapter.set_field_text("teh dog");
        step!(run);
        rig.advance(millis - 1);
        step!(run);
        assert_eq!(rig.checks(), 0, "{pause:?} must wait the whole pause");
        assert!(rig.surfaces().is_empty());

        rig.advance(1);
        step!(run);
        assert_eq!(rig.checks(), 1, "{pause:?}");
        assert_eq!(
            rig.labels(),
            [Some("1 to fix · Super+.".to_owned())],
            "{pause:?}"
        );
    }
}

#[test]
fn quiet_hints_wait_for_each_typing_burst_to_end() {
    let cases = [
        ("chat", ["teh", "teh link", "teh link pls", "teh link pls!"]),
        (
            "prose",
            [
                "We left teh",
                "We left teh notes",
                "We left teh notes with the draft",
                "We left teh notes with the draft for tomorrow.",
            ],
        ),
        (
            "code and URL",
            [
                "Use teh `curl",
                "Use teh `curl -sS",
                "Use teh `curl -sS https://example.test/",
                "Use teh `curl -sS https://example.test/v1?q=42` command.",
            ],
        ),
    ];
    for (name, bursts) in cases {
        for (pause, checks_after_gap) in [
            (Pause::Ms500, [0, 1, 2, 3]),
            (Pause::Ms700, [0, 0, 1, 2]),
            (Pause::Ms1200, [0, 0, 0, 1]),
        ] {
            for enabled in [true, false] {
                let (rig, mut core, inbox) = Rig::new(FakeField::new(""));
                let mut run = pin!(core.run(inbox, rig.emit()));
                rig.configure(enabled, pause);
                step!(run);

                let mut checks = 0;
                for ((text, gap), expected) in bursts
                    .into_iter()
                    .zip([350, 600, 900, 1_300])
                    .zip(checks_after_gap)
                {
                    rig.adapter.set_field_text(text);
                    step!(run);
                    let before_pause = gap.min(u64::from(pause.millis()) - 1);
                    rig.advance(before_pause);
                    step!(run);
                    assert_eq!(rig.checks(), checks, "{name}, {pause:?}, before pause");
                    assert_eq!(rig.adapter.read_count(), checks);

                    if gap > before_pause {
                        rig.advance(gap - before_pause);
                        step!(run);
                    }

                    checks = if enabled { expected } else { 0 };
                    assert_eq!(rig.checks(), checks, "{name}, {pause:?}, gap {gap} ms");
                    assert_eq!(rig.adapter.read_count(), checks);
                }

                // A long spell without new input does not start another check.
                rig.advance(5_000);
                step!(run);
                assert_eq!(rig.checks(), checks);
                assert_eq!(rig.adapter.read_count(), checks);
                if enabled {
                    // The single typo gives the same count on each completed check.
                    assert_eq!(rig.labels(), [Some("1 to fix · Super+.".to_owned())]);
                } else {
                    assert!(rig.surfaces().is_empty());
                }
                assert_eq!(rig.adapter.replace_count(), 0);
            }
        }
    }
}

#[test]
fn never_writes_to_the_field() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog and teh cat");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.labels(), [Some("2 to fix · Super+.".to_owned())]);
    assert_eq!(rig.adapter.replace_count(), 0);
    assert_eq!(
        rig.adapter.field_text().as_deref(),
        Some("teh dog and teh cat")
    );
}

#[test]
fn shows_the_platform_label_for_the_fix_key() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    rig.adapter.set_bind_label(Trigger::Fix, "Super+;");
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.labels(), [Some("1 to fix · Super+;".to_owned())]);
}

#[test]
fn the_indicator_carries_the_field_placement() {
    let mut field = FakeField::new("a dog");
    field.geometry = Some(window_geometry());
    let (rig, mut core, inbox) = Rig::new(field);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    assert!(matches!(
        rig.surfaces().as_slice(),
        [SurfaceState::ToFix {
            count: 1,
            placement: Some(_),
            ..
        }]
    ));
}

#[test]
fn indicator_stays_through_a_pause_and_clears_when_focus_leaves() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);

    // Typing again keeps the last count visible while gram waits for the next pause.
    rig.adapter.set_field_text("teh dog is");
    step!(run);
    rig.advance(600);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);

    // Another field takes focus: the indicator is gone at once.
    rig.adapter.set_focused_field(Some(FakeField::new("fine")));
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    assert_eq!(rig.surfaces().len(), 2);
}

#[test]
fn a_clean_re_check_clears_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    rig.adapter.set_field_text("the dog");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.checks(), 2);
    assert_eq!(rig.labels(), [Some("1 to fix · Super+.".to_owned()), None]);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
}

#[test]
fn a_clean_field_shows_nothing() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("the dog");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.checks(), 1);
    assert!(rig.surfaces().is_empty());
}

#[test]
fn re_checks_after_more_typing_and_after_re_focus() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    rig.adapter.set_field_text("teh dog and teh cat");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(
        rig.labels(),
        [
            Some("1 to fix · Super+.".to_owned()),
            Some("2 to fix · Super+.".to_owned())
        ]
    );

    // Leave the field, then come back to one that holds the same text.
    rig.adapter
        .set_focused_field(Some(FakeField::new("elsewhere")));
    step!(run);
    rig.advance(700);
    step!(run);
    rig.adapter
        .set_focused_field(Some(FakeField::new("teh dog and teh cat")));
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(
        rig.labels().last(),
        Some(&Some("2 to fix · Super+.".to_owned()))
    );
    assert_eq!(rig.checks(), 4);
    assert_eq!(rig.adapter.replace_count(), 0);
}

#[test]
fn a_trigger_dismisses_the_indicator_and_its_own_edits_do_not_bring_it_back() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog and teh cat");
    step!(run);
    rig.advance(700);
    step!(run);

    rig.send(Command::Trigger(Trigger::Fix));
    step!(run);
    assert_eq!(
        rig.adapter.field_text().as_deref(),
        Some("the dog and the cat")
    );
    // The Apply flash and its undo window run to their end without an Always-on check.
    let checks = rig.checks();
    rig.advance(4_000);
    step!(run);
    rig.advance(5_000);
    step!(run);

    let states = rig.surfaces();
    assert!(matches!(
        states.as_slice(),
        [
            SurfaceState::ToFix { count: 2, .. },
            // The first dismisses the indicator; the second is the Fix itself.
            SurfaceState::Busy { placement: None },
            SurfaceState::Busy { placement: None },
            SurfaceState::Applied { .. },
            SurfaceState::Idle,
        ]
    ));
    assert_eq!(rig.checks(), checks, "no Always-on check follows the Fix");
}

#[test]
fn a_trigger_cancels_a_pending_check() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(300);
    step!(run);

    rig.send(Command::Trigger(Trigger::Review));
    step!(run);
    rig.advance(1_000);
    step!(run);

    assert_eq!(rig.checks(), 0);
    // Review has no placed field to open on, so it only says so. No Always-on result shows.
    assert!(
        rig.surfaces()
            .iter()
            .all(|surface| !matches!(surface, SurfaceState::ToFix { .. }))
    );
}

#[test]
fn blocklisted_apps_and_password_fields_are_never_read() {
    let mut blocked = FakeField::new("teh dog");
    blocked.app.id = "org.keepassxc.KeePassXC".into();
    blocked.app.name = "KeePassXC".into();
    let mut password = FakeField::new("teh dog");
    password.is_password = true;

    for field in [blocked, password] {
        let (rig, mut core, inbox) = Rig::new(field);
        let mut run = pin!(core.run(inbox, rig.emit()));
        rig.configure(true, Pause::Ms700);
        step!(run);

        rig.adapter.set_field_text("teh dog");
        step!(run);
        rig.advance(700);
        step!(run);
        rig.adapter.set_field_text("teh dog again");
        step!(run);
        rig.advance(700);
        step!(run);

        assert_eq!(rig.adapter.read_count(), 0);
        assert_eq!(rig.checks(), 0);
        assert!(rig.surfaces().is_empty());
    }
}

#[test]
fn expected_always_on_refusals_do_not_write_at_info() {
    let mut blocked = FakeField::new("teh dog");
    blocked.app.id = "org.keepassxc.KeePassXC".into();
    let mut password = FakeField::new("teh dog");
    password.is_password = true;
    let mut changed = FakeField::new("teh dog");
    changed.read_error = Some(PlatformError::Changed);
    let mut no_field = FakeField::new("teh dog");
    no_field.read_error = Some(PlatformError::NoField);

    for (reason, field) in [
        ("blocklisted app", blocked),
        ("password field", password),
        ("changed", changed),
        ("no field", no_field),
    ] {
        let writes = Arc::new(AtomicUsize::new(0));
        let sink_writes = writes.clone();
        let log = DiagnosticLog::filtered(Level::Info, move |_, _, _| {
            sink_writes.fetch_add(1, Ordering::SeqCst);
        });
        let (rig, core, inbox) = Rig::new(field);
        let mut core = core.with_log(log);
        let mut run = pin!(core.run(inbox, rig.emit()));
        rig.configure(true, Pause::Ms700);
        step!(run);

        for text in ["teh dog again", "teh dog and cat"] {
            rig.adapter.set_field_text(text);
            step!(run);
            rig.advance(700);
            step!(run);
        }

        assert_eq!(writes.load(Ordering::SeqCst), 0, "{reason}");
    }
}

#[test]
fn always_on_logs_one_platform_error_per_failure_streak() {
    let writes = Arc::new(AtomicUsize::new(0));
    let sink_writes = writes.clone();
    let log = DiagnosticLog::filtered(Level::Info, move |level, code, _| {
        assert_eq!((level, code), (Level::Error, EventCode::Error));
        sink_writes.fetch_add(1, Ordering::SeqCst);
    });
    let (rig, core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut core = core.with_log(log);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    let mut unavailable = FakeField::new("a dog");
    unavailable.read_error = Some(PlatformError::Unavailable);
    rig.adapter.set_focused_field(Some(unavailable.clone()));
    for (text, expected_writes) in [("a dog again", 1), ("a dog and cat", 1)] {
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(700);
        step!(run);
        assert_eq!(writes.load(Ordering::SeqCst), expected_writes);
    }

    rig.adapter.set_focused_field(Some(FakeField::new("a dog")));
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert_eq!(writes.load(Ordering::SeqCst), 1);

    rig.adapter.set_focused_field(Some(unavailable));
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(writes.load(Ordering::SeqCst), 2);
}

#[test]
fn always_on_logs_one_correction_error_per_failure_streak() {
    let writes = Arc::new(AtomicUsize::new(0));
    let sink_writes = writes.clone();
    let log = DiagnosticLog::filtered(Level::Info, move |level, code, _| {
        assert_eq!((level, code), (Level::Error, EventCode::Error));
        sink_writes.fetch_add(1, Ordering::SeqCst);
    });
    let mut failing = FakeField::new("a dog");
    failing.app.id = "open-editor".into();
    let adapter = FakePlatformAdapter::new(failing.clone());
    let clock = FakeClock::default();
    // A broken engine, such as a missing local model, fails every check.
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: Duration::ZERO,
            result: Err(CorrectionError::Unavailable),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector, clock.clone()).with_log(log);
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    commands
        .unbounded_send(Command::ConfigChanged(
            Config {
                blocklist: ["fake-editor".to_owned()].into(),
                ..Config::default()
            }
            .with_always_on(true),
        ))
        .unwrap();
    step!(run);

    // Every pause fails the same way: one line, not one line per pause.
    for text in ["teh dog", "teh dog again"] {
        adapter.set_field_text(text);
        step!(run);
        clock.advance(Duration::from_millis(700));
        step!(run);
    }
    assert_eq!(
        writes.load(Ordering::SeqCst),
        1,
        "the same failure is one story"
    );

    // A check that clears ends the streak (a Blocklist app has focus now), so
    // the failure coming back is news again.
    adapter.set_focused_field(Some(FakeField::new("a dog")));
    step!(run);
    clock.advance(Duration::from_millis(700));
    step!(run);
    assert_eq!(writes.load(Ordering::SeqCst), 1);

    adapter.set_focused_field(Some(failing));
    step!(run);
    clock.advance(Duration::from_millis(700));
    step!(run);
    assert_eq!(writes.load(Ordering::SeqCst), 2);
}

#[test]
fn rate_limited_always_on_waits_before_checking_again_and_fix_still_runs() {
    let (rig, mut core, inbox) = Rig::with_corrector(FakeField::new("teh dog"), RateLimited);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh cat");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 1);

    rig.adapter.set_field_text("teh dog again");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 1);

    rig.send(Command::Trigger(Trigger::Fix));
    step!(run);
    assert!(
        rig.labels()
            .iter()
            .any(|label| label.as_deref() == Some("Correction rate-limited"))
    );
    assert_eq!(rig.adapter.read_count(), 2);

    rig.advance(30_000);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 2);
    rig.adapter.set_field_text("teh cat again");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 3);
}

struct RateLimited;

impl Corrector for RateLimited {
    fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
        stream::iter([Err(CorrectionError::RateLimited)]).boxed()
    }
}

#[test]
fn each_rate_limited_source_waits_out_its_own_thirty_seconds() {
    let corrector = Switchable::default();
    let (rig, mut core, inbox) = Rig::with_corrector(FakeField::new("teh dog"), corrector.clone());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    for (source, text, asked) in [
        ("A", "teh cat", &["A"][..]),
        ("B", "teh cow", &["A", "B"]),
        ("A", "teh pig", &["A", "B"]),
        ("B", "teh hen", &["A", "B"]),
    ] {
        corrector.switch(source);
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(700);
        step!(run);
        assert_eq!(corrector.asked(), asked, "{source}: {text}");
    }
    assert_eq!(
        rig.adapter.read_count(),
        2,
        "a waiting source reads nothing"
    );

    rig.advance(30_000);
    step!(run);
    corrector.switch("A");
    rig.adapter.set_field_text("teh ox");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(corrector.asked(), ["A", "B", "A"]);
}

#[test]
fn a_source_switched_during_the_read_is_the_one_that_is_checked_and_held_back() {
    let corrector = Switchable::default();
    let (rig, mut core, inbox) = Rig::with_corrector(FakeField::new("teh dog"), corrector.clone());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    // The source before the read, the source after it, and what gets asked.
    for (before, after, text, asked) in [
        ("B", "B", "teh cat", &["B"][..]),
        // Switching to a waiting source during the read sends nothing.
        ("A", "B", "teh cow", &["B"]),
        // The limit goes to the source that answered, not the one before the read.
        ("A", "C", "teh pig", &["B", "C"]),
        ("C", "C", "teh hen", &["B", "C"]),
        ("A", "A", "teh ox", &["B", "C", "A"]),
    ] {
        corrector.switch(before);
        let resume = rig.adapter.pause_next_read();
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(700);
        step!(run);
        corrector.switch(after);
        // A held-back source never starts the read, so nothing may be waiting.
        let _ = resume.send(());
        step!(run);
        assert_eq!(corrector.asked(), asked, "{before} then {after}: {text}");
    }
}

/// Always rate-limited, answering from whichever source the test names.
#[derive(Clone, Default)]
struct Switchable {
    current: Arc<Mutex<String>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Switchable {
    fn switch(&self, source: &str) {
        *self.current.lock().unwrap() = source.into();
    }

    /// The sources that were really sent a request.
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Corrector for Switchable {
    fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
        let source = self.source();
        stream::once(async move {
            self.asked.lock().unwrap().push(source);
            Err(CorrectionError::RateLimited)
        })
        .boxed()
    }

    fn source(&self) -> String {
        self.current.lock().unwrap().clone()
    }
}

#[test]
fn a_configured_blocklist_entry_stops_checks_and_clears_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);

    rig.send(Command::ConfigChanged(Config {
        blocklist: ["fake-editor".into()].into(),
        ..Config::default().with_always_on(true)
    }));
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    let reads = rig.adapter.read_count();

    rig.adapter.set_field_text("teh dog again");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.adapter.read_count(), reads);
    assert_eq!(rig.surfaces().len(), 2);
}

#[test]
fn changing_the_homophone_prompt_clears_the_previous_count() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);

    rig.send(Command::ConfigChanged(Config {
        catch_homophones: true,
        ..Config::default().with_always_on(true)
    }));
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
}

#[test]
fn instant_spelling_only_fix_clears_quiet_hints_and_points_new_counts_to_review() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.adapter.set_bind_label(Trigger::Review, "Alt+R");
    rig.configure(true, Pause::Ms700);
    step!(run);
    for (enabled, text) in [(true, "teh dog"), (false, "teh cat")] {
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(700);
        step!(run);
        assert!(matches!(
            rig.surfaces().last(),
            Some(SurfaceState::ToFix { .. })
        ));
        if !enabled {
            assert_eq!(
                rig.labels().last().unwrap().as_deref(),
                Some("1 to fix · Alt+R")
            );
        }
        rig.send(Command::ConfigChanged(Config {
            instant_spelling_only_fix: enabled,
            ..Config::default().with_always_on(true)
        }));
        step!(run);
        assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    }
}

#[test]
fn the_indicator_shows_the_configured_fix_key_when_the_platform_reports_none() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    let mut config = Config::default().with_always_on(true);
    config
        .hotkeys
        .set(Trigger::Fix, Chord::parse("Super+Alt+G").unwrap());
    rig.send(Command::ConfigChanged(config));
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.labels(), [Some("1 to fix · Super+Alt+G".to_owned())]);
}

#[test]
fn enabling_and_disabling_take_effect_without_a_restart() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.checks(), 0);

    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog and teh cat");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.labels(), [Some("2 to fix · Super+.".to_owned())]);

    // Turning it off clears the indicator and cancels a pending check.
    rig.adapter.set_field_text("teh dog and teh cat!");
    step!(run);
    rig.configure(false, Pause::Ms700);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    rig.advance(5_000);
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert_eq!(rig.surfaces().len(), 2);
}

#[test]
fn typing_cancels_a_check_that_is_still_running() {
    for pause in Pause::ALL {
        check_late_completion_after_typing(pause);
    }
}

fn check_late_completion_after_typing(pause: Pause) {
    let completion = Duration::from_millis(400);
    let adapter = FakePlatformAdapter::new(FakeField::new("a dog"));
    let clock = FakeClock::default();
    let corrector = FakeCorrector::scripted(
        clock.clone(),
        [TimedCorrection {
            after: completion,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let mut core = Core::new(adapter.clone(), corrector.clone(), clock.clone());
    let (commands, inbox) = mpsc::unbounded();
    let surfaces = Surfaces::default();
    let emitted = surfaces.clone();
    let mut run = pin!(core.run(inbox, move |state| emitted.lock().unwrap().push(state)));
    commands
        .unbounded_send(Command::ConfigChanged(
            Config::default().with_always_on(true).with_pause(pause),
        ))
        .unwrap();
    step!(run);

    adapter.set_field_text("teh dog");
    step!(run);
    clock.advance(pause.duration());
    step!(run);
    assert_eq!(corrector.requests().len(), 1);

    adapter.set_field_text("teh dogs");
    step!(run);
    assert!(corrector.requests()[0].cancelled);
    clock.advance(completion);
    step!(run);
    assert!(surfaces.lock().unwrap().is_empty());

    let last_millisecond = Duration::from_millis(1);
    clock.advance(pause.duration() - completion - last_millisecond);
    step!(run);
    assert_eq!(corrector.requests().len(), 1, "{pause:?}");
    clock.advance(last_millisecond);
    step!(run);
    assert_eq!(corrector.requests().len(), 2);
    clock.advance(completion);
    step!(run);
    assert!(matches!(
        surfaces.lock().unwrap().as_slice(),
        [SurfaceState::ToFix { count: 1, .. }]
    ));
}

#[test]
fn caught_keys_and_notices_are_not_affected() {
    // A trigger in a field with nothing to catch still reports as before.
    let (rig, mut core, inbox) = Rig::new(FakeField::new("clean"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.send(Command::Trigger(Trigger::Fix));
    step!(run);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::Notice {
            notice: Notice::NothingToFix,
            ..
        })
    ));
    assert!(!rig.adapter.press_key(CaughtKey::Escape));
}

#[test]
fn an_unchanged_result_is_not_shown_again() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    rig.adapter.set_field_text("teh dog is here");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(rig.checks(), 2);
    assert_eq!(rig.labels(), [Some("1 to fix · Super+.".to_owned())]);
}

#[test]
fn a_longer_pause_applies_to_a_check_that_is_already_waiting() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms500);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(400);
    step!(run);

    rig.configure(true, Pause::Ms1200);
    step!(run);
    rig.advance(100);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 0, "the old 500 ms has passed");
    rig.advance(699);
    step!(run);
    assert_eq!(rig.adapter.read_count(), 0, "1200 ms from the last typing");

    rig.advance(1);
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert_eq!(rig.labels(), [Some("1 to fix · Super+.".to_owned())]);
}

#[test]
fn a_shorter_pause_applies_to_a_check_that_is_already_waiting() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms1200);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(600);
    step!(run);

    // 600 ms of quiet already satisfies the new 500 ms pause.
    rig.configure(true, Pause::Ms500);
    step!(run);
    assert_eq!(rig.checks(), 1);

    // A new setting changes nothing when no check is waiting.
    rig.configure(true, Pause::Ms1200);
    step!(run);
    rig.advance(5000);
    step!(run);
    assert_eq!(rig.checks(), 1);
}

#[test]
fn a_focus_event_for_the_same_field_keeps_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);

    // Some other object reports a focus change; the field itself still has focus.
    rig.adapter.signal_focus_change();
    step!(run);
    assert_eq!(rig.surfaces().len(), 1, "the indicator must stay");

    // It checks again after the pause, and an identical result is not drawn twice.
    rig.advance(700);
    step!(run);
    assert_eq!(rig.checks(), 2);
    assert_eq!(rig.surfaces().len(), 1);

    // A real focus change still clears it.
    rig.adapter.set_focused_field(Some(FakeField::new("fine")));
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    assert_eq!(rig.surfaces().len(), 2);
}

#[test]
fn focus_moving_to_no_field_clears_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    rig.adapter.set_focused_field(None);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
}

#[test]
fn a_changed_fix_key_label_refreshes_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);
    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);

    rig.adapter.set_bind_label(Trigger::Fix, "Super+;");
    rig.adapter.set_field_text("teh dog is");
    step!(run);
    rig.advance(700);
    step!(run);

    assert_eq!(
        rig.labels(),
        [
            Some("1 to fix · Super+.".to_owned()),
            Some("1 to fix · Super+;".to_owned()),
        ]
    );
}

fn moved_geometry(x: f64, hidden: bool) -> FieldGeometry {
    let area = ScreenRect {
        x,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    let bounds = ScreenRect {
        x: x + 140.0,
        y: 100.0,
        width: 220.0,
        height: 24.0,
    };
    FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: (!hidden).then_some(bounds),
        caret: None,
        window: ScreenRect {
            x: x + 40.0,
            y: 40.0,
            width: 600.0,
            height: 400.0,
        },
        work_area: area,
    }
}

#[test]
fn the_capsule_follows_a_dragged_field_within_200_ms_and_leaves_when_it_is_hidden() {
    let mut field = FakeField::new("teh dog");
    field.geometry = Some(moved_geometry(0.0, false));
    let (rig, mut core, inbox) = Rig::new(field);
    {
        let mut run = pin!(core.run(inbox, rig.emit()));
        rig.configure(true, Pause::Ms700);
        step!(run);
        rig.adapter.set_field_text("teh dog.");
        step!(run);
        rig.advance(700);
        step!(run);
        let areas = |rig: &Rig| -> Vec<Option<f64>> {
            rig.surfaces()
                .iter()
                .map(|state| match state {
                    SurfaceState::ToFix { placement, .. } => placement.map(|p| p.work_area.x),
                    other => panic!("unexpected surface {other:?}"),
                })
                .collect()
        };
        assert_eq!(areas(&rig), [Some(0.0)]);

        // Dragged to another display: redrawn there within 200 ms.
        rig.adapter
            .set_field_geometry(moved_geometry(1000.0, false));
        rig.advance(200);
        step!(run);
        assert_eq!(areas(&rig), [Some(0.0), Some(1000.0)]);
        // Nothing moved, so nothing is drawn again.
        rig.advance(200);
        step!(run);
        assert_eq!(areas(&rig).len(), 2);

        // Scrolled out of view: the capsule goes. A failed lookup changes nothing.
        rig.adapter.set_field_geometry(moved_geometry(1000.0, true));
        rig.advance(100);
        step!(run);
        rig.adapter.set_field_geometry_missing();
        rig.advance(100);
        step!(run);
        rig.adapter
            .set_field_geometry(moved_geometry(1000.0, false));
        rig.advance(100);
        step!(run);
        assert_eq!(areas(&rig), [Some(0.0), Some(1000.0), None, Some(1000.0)]);
    }
}

#[test]
fn text_cleared_without_a_key_event_hides_the_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert_eq!(rig.labels(), [Some("1 to fix · Super+.".to_owned())]);

    // Programmatic clear (no key event) hides the capsule after the normal debounce.
    rig.adapter.set_field_text("");
    step!(run);
    rig.advance(699);
    step!(run);
    assert_eq!(rig.surfaces().len(), 1);
    rig.advance(1);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
    assert_eq!(rig.surfaces().len(), 2);
}

#[test]
fn focus_lost_without_a_focus_event_clears_the_indicator_via_follow() {
    let mut field = FakeField::new("a dog");
    field.geometry = Some(window_geometry());
    let (rig, mut core, inbox) = Rig::new(field);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::ToFix { count: 1, .. })
    ));

    // Focus leaves without an Invalidation::Focus event: follow() still catches it.
    rig.adapter.lose_focus_without_event();
    rig.advance(100);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
}

#[test]
fn failed_or_rate_limited_recheck_hides_a_stale_indicator() {
    let (rig, mut core, inbox) = Rig::new(FakeField::new("a dog"));
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::ToFix { count: 1, .. })
    ));

    // A transient platform error during re-check after a clear must not leave "1 to fix" stuck.
    rig.adapter
        .set_field_read_error(Some(PlatformError::Unavailable));
    rig.adapter.set_field_text("");
    step!(run);
    rig.advance(700);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));

    // Same when the active Correction source becomes rate-limited on a subsequent check.
    let active_then_limited = SwitchableOkOrLimited::default();
    active_then_limited.limit(false);
    let (rig, mut core, inbox) =
        Rig::with_corrector(FakeField::new("a dog"), active_then_limited.clone());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.configure(true, Pause::Ms700);
    step!(run);

    rig.adapter.set_field_text("teh dog");
    step!(run);
    rig.advance(700);
    step!(run);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::ToFix { count: 1, .. })
    ));

    active_then_limited.limit(true);
    rig.adapter.set_field_text("");
    step!(run);
    rig.advance(700);
    step!(run);
    assert!(matches!(rig.surfaces().last(), Some(SurfaceState::Idle)));
}

#[derive(Clone, Default)]
struct SwitchableOkOrLimited {
    limited: Arc<std::sync::atomic::AtomicBool>,
}

impl SwitchableOkOrLimited {
    fn limit(&self, on: bool) {
        self.limited.store(on, Ordering::SeqCst);
    }
}

impl Corrector for SwitchableOkOrLimited {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        if self.limited.load(Ordering::SeqCst) {
            stream::iter([Err(CorrectionError::RateLimited)]).boxed()
        } else {
            stream::iter(
                text.match_indices("teh")
                    .map(|(start, _)| Ok(Correction::new(start..start + 3, "the"))),
            )
            .boxed()
        }
    }
}

fn spelling_config(quiet: bool) -> Command {
    Command::ConfigChanged(Config {
        live_spelling_other_apps: true,
        always_on: quiet,
        ..Config::default()
    })
}

fn spelling_field() -> FakeField {
    let mut field = FakeField::new("Please send");
    let mut geometry = window_geometry();
    geometry.caret = Some(ScreenRect {
        x: 200.,
        y: 100.,
        width: 1.,
        height: 20.,
    });
    field.geometry = Some(geometry);
    field
}

#[test]
fn changing_only_the_theme_keeps_the_spelling_hint_on_screen() {
    let (rig, core, inbox) = Rig::new(spelling_field());
    let mut core = core.with_local_spelling(spelling);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.send(spelling_config(false));
    step!(run);
    rig.adapter.set_field_text("Please send teh ");
    step!(run);
    rig.advance(100);
    step!(run);
    assert_eq!(rig.labels(), [Some("Spelling suggestion".into())]);
    rig.send(Command::ConfigChanged(Config {
        theme: gram_core::SurfaceTheme::Ember,
        live_spelling_other_apps: true,
        ..Config::default()
    }));
    step!(run);
    assert_eq!(rig.labels(), [Some("Spelling suggestion".into())]);
    rig.send(Command::ConfigChanged(Config::default()));
    step!(run);
    assert_eq!(rig.labels().last(), Some(&None));
}

#[test]
fn spelling_hint_leaves_typing_and_the_full_pause_alone() {
    let (rig, core, inbox) = Rig::new(spelling_field());
    let mut core =
        core.with_local_spelling(|_| async { vec![Correction::new(12..15, "the")] }.boxed());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.send(spelling_config(true));
    step!(run);
    rig.adapter.set_field_text("Please send teh ");
    step!(run);
    rig.advance(100);
    step!(run);
    assert_eq!(rig.labels(), [Some("Spelling suggestion".into())]);
    assert!(rig.adapter.key_lease().is_none());
    rig.advance(599);
    step!(run);
    assert_eq!(rig.checks(), 0);
    rig.advance(1);
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::ToFix { count: 1, .. })
    ));
    assert_eq!(rig.adapter.replace_count(), 0);
}

fn spelling(text: String) -> futures::future::BoxFuture<'static, Vec<Correction>> {
    async move {
        text.match_indices("teh")
            .map(|(i, _)| Correction::new(i..i + 3, "the"))
            .collect()
    }
    .boxed()
}

#[test]
fn spelling_without_quiet_hints_tracks_only_the_current_word() {
    let (rig, core, inbox) = Rig::new(spelling_field());
    let mut core = core.with_local_spelling(spelling);
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.send(spelling_config(false));
    step!(run);
    for text in [
        "teh",
        "teh the ",
        "teh.com ",
        "teh /tmp/teh ",
        "$ echo teh ",
        "teh \u{fffc} teh ",
    ] {
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(500);
        step!(run);
        assert!(rig.surfaces().is_empty(), "{text}");
    }
    for text in ["teh.", "teh teh ", "teh the teh "] {
        rig.adapter.set_field_text(text);
        step!(run);
        rig.advance(100);
        step!(run);
        let states = rig.surfaces();
        let Some(SurfaceState::Spelling {
            original,
            replacement,
            placement,
        }) = states.last()
        else {
            panic!("{states:?}")
        };
        assert_eq!((original.as_str(), replacement.as_str()), ("teh", "the"));
        assert!(placement.orb.is_none());
        assert!(placement.capsule.y >= 120.0 || placement.capsule.bottom() <= 100.0);
        assert!(rig.adapter.key_lease().is_none());
        rig.adapter.set_field_text(format!("{text}com"));
        step!(run);
        assert_eq!(rig.surfaces().last(), Some(&SurfaceState::Idle));
    }
    rig.advance(5000);
    step!(run);
    assert_eq!(rig.checks(), 0);
    assert_eq!(rig.adapter.replace_count(), 0);
}

#[test]
fn spelling_hint_needs_a_readable_field_and_visible_caret() {
    for case in [
        "blocked",
        "password",
        "dictionary",
        "clipped",
        "missing",
        "hidden",
        "failed",
        "selected",
    ] {
        let mut field = spelling_field();
        let mut config = Config {
            live_spelling_other_apps: true,
            ..Config::default()
        };
        match case {
            "blocked" => field.app.id = "KeepassXC".into(),
            "password" => field.is_password = true,
            "dictionary" => {
                config.dictionary.insert("teh".into());
            }
            "clipped" => field.read_limit = Some(4),
            "missing" => field.geometry.as_mut().unwrap().caret = None,
            "hidden" => field.geometry.as_mut().unwrap().visible_bounds = None,
            "failed" => field.read_error = Some(PlatformError::Changed),
            _ => {}
        }
        let (rig, core, inbox) = Rig::new(field);
        let mut core = core.with_local_spelling(spelling);
        let mut run = pin!(core.run(inbox, rig.emit()));
        rig.send(Command::ConfigChanged(config));
        step!(run);
        rig.adapter.set_field_text(if case == "clipped" {
            "teh .com"
        } else {
            "teh "
        });
        if case == "selected" {
            rig.adapter.set_field_selection(Some(0..3));
        }
        step!(run);
        rig.advance(200);
        step!(run);
        assert!(rig.surfaces().is_empty(), "{case}");
        if matches!(case, "blocked" | "password") {
            assert_eq!(rig.adapter.read_count(), 0);
        }
    }
}

#[test]
fn spelling_cancels_pending_and_visible_results_even_without_an_event() {
    for pending in [false, true] {
        for case in [
            "typing",
            "disable",
            "selection",
            "focus",
            "movement",
            "expire",
        ] {
            let (rig, core, inbox) = Rig::new(spelling_field());
            let (send, receive) = futures::channel::oneshot::channel::<()>();
            let release = Mutex::new(Some(receive));
            let mut core = core.with_local_spelling(move |text| {
                let ready = release.lock().unwrap().take().unwrap();
                async move {
                    let _ = ready.await;
                    spelling(text).await
                }
                .boxed()
            });
            let mut run = pin!(core.run(inbox, rig.emit()));
            rig.send(spelling_config(false));
            step!(run);
            rig.adapter.set_field_text("teh ");
            step!(run);
            rig.advance(100);
            step!(run);
            let mut send = Some(send);
            if !pending {
                send.take().unwrap().send(()).unwrap();
                step!(run);
                assert!(matches!(
                    rig.surfaces().last(),
                    Some(SurfaceState::Spelling { .. })
                ));
            }
            match case {
                "typing" => rig.adapter.set_field_text("teh.com"),
                "disable" => rig.configure(false, Pause::Ms700),
                "selection" => rig.adapter.set_field_selection(Some(0..1)),
                "focus" => rig.adapter.lose_focus_without_event(),
                "movement" => rig.adapter.set_field_geometry_missing(),
                "expire" => rig.advance(3100),
                _ => unreachable!(),
            }
            rig.advance(120);
            if let Some(send) = send {
                let _ = send.send(());
            }
            step!(run);
            if pending {
                assert!(rig.surfaces().is_empty(), "{case}");
            } else {
                assert_eq!(rig.surfaces().last(), Some(&SurfaceState::Idle), "{case}");
            }
        }
    }
}

#[test]
fn a_slow_local_spelling_worker_cannot_delay_the_shortest_pause() {
    let (rig, core, inbox) = Rig::new(spelling_field());
    let mut core = core.with_local_spelling(|_| futures::future::pending().boxed());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.send(Command::ConfigChanged(Config {
        always_on: true,
        live_spelling_other_apps: true,
        pause: Pause::Ms500,
        ..Config::default()
    }));
    step!(run);
    rig.adapter.set_field_text("teh ");
    step!(run);
    rig.advance(100);
    step!(run);
    rig.advance(400);
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert!(matches!(
        rig.surfaces().as_slice(),
        [SurfaceState::ToFix { .. }]
    ));
}

#[test]
fn a_manual_fix_still_runs_its_own_check_instead_of_accepting_the_hint() {
    let (rig, core, inbox) = Rig::new(spelling_field());
    let mut core =
        core.with_local_spelling(|_| async { vec![Correction::new(0..3, "something")] }.boxed());
    let mut run = pin!(core.run(inbox, rig.emit()));
    rig.send(spelling_config(false));
    step!(run);
    rig.adapter.set_field_text("teh ");
    step!(run);
    rig.advance(100);
    step!(run);
    assert!(matches!(
        rig.surfaces().last(),
        Some(SurfaceState::Spelling { .. })
    ));
    rig.send(Command::Trigger(Trigger::Fix));
    step!(run);
    assert_eq!(rig.checks(), 1);
    assert_eq!(rig.adapter.field_text().as_deref(), Some("the "));
    assert_eq!(rig.adapter.replace_count(), 1);
}
