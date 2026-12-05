//! Flow guards and notices at the core seam (GRAM-30).

use std::{pin::pin, time::Duration};

use futures::{FutureExt, channel::mpsc};
use gram_core::platform::{FieldGeometry, PlatformError, ScreenRect};
use gram_core::testing::{
    FakeClock, FakeCorrector, FakeField, FakePlatformAdapter, TimedCorrection,
};
use gram_core::{
    CaughtKey, Clock, Command, Config, Core, Correction, CorrectionError, DEFAULT_BLOCKLIST,
    Notice, SurfaceError, SurfaceState, Trigger, known_app_name,
};

const SECOND: Duration = Duration::from_secs(1);

/// Drives one core with a fake clock. Each step polls the run loop once.
struct Rig {
    adapter: FakePlatformAdapter,
    clock: FakeClock,
    corrector: FakeCorrector,
}

impl Rig {
    fn new(field: FakeField, steps: impl IntoIterator<Item = TimedCorrection>) -> Self {
        let clock = FakeClock::default();
        Self {
            adapter: FakePlatformAdapter::new(field),
            corrector: FakeCorrector::scripted(clock.clone(), steps),
            clock,
        }
    }

    /// Run `script`, which gets a `step` closure that settles the core after each action.
    fn run(&self, script: impl FnOnce(&mut dyn FnMut(Step), &Self)) -> Vec<SurfaceState> {
        self.run_with(Config::default(), script)
    }

    fn run_with(
        &self,
        config: Config,
        script: impl FnOnce(&mut dyn FnMut(Step), &Self),
    ) -> Vec<SurfaceState> {
        let mut core = Core::new(
            self.adapter.clone(),
            self.corrector.clone(),
            self.clock.clone(),
        );
        let (commands, inbox) = mpsc::unbounded();
        commands
            .unbounded_send(Command::ConfigChanged(config))
            .unwrap();
        let mut surfaces = Vec::new();
        {
            let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
            let mut step = |step: Step| {
                match step {
                    Step::Command(command) => commands.unbounded_send(command).unwrap(),
                    Step::Advance(time) => self.clock.advance(time),
                    Step::Settle => {}
                }
                assert!(run.as_mut().now_or_never().is_none());
            };
            script(&mut step, self);
        }
        surfaces
    }
}

enum Step {
    Command(Command),
    Advance(Duration),
    Settle,
}

fn fix() -> Step {
    Step::Command(Command::Trigger(Trigger::Fix))
}

fn window() -> ScreenRect {
    ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 600.0,
        height: 400.0,
    }
}

fn placed(text: &str) -> FakeField {
    let bounds = ScreenRect {
        x: 140.0,
        y: 100.0,
        width: 220.0,
        height: 20.0,
    };
    let mut field = FakeField::new(text);
    field.geometry = Some(FieldGeometry {
        bounds: Some(bounds),
        visible_bounds: Some(bounds),
        caret: None,
        window: window(),
        work_area: window(),
    });
    field
}

fn failing(error: CorrectionError) -> [TimedCorrection; 1] {
    [TimedCorrection {
        after: Duration::ZERO,
        result: Err(error),
    }]
}

// Rules from GRAM-24 and GRAM-27 stay pinned here; their detailed tests are in core_seam.rs.

#[test]
fn no_focused_field_says_no_text_field_here() {
    let rig = Rig::new(FakeField::new("teh dog"), []);
    rig.adapter.set_focused_field(None);

    let surfaces = rig.run(|step, _| step(fix()));

    assert_eq!(
        surfaces,
        [SurfaceState::Notice {
            notice: Notice::NoTextField,
            placement: None
        }]
    );
    assert_eq!(surfaces[0].label().as_deref(), Some("No text field here"));
    assert_eq!(rig.adapter.read_count(), 0);
}

#[test]
fn notices_and_early_errors_have_a_window_anchor_without_a_placed_field() {
    for error in [None, Some(PlatformError::Unavailable)] {
        let rig = Rig::new(FakeField::new("teh dog"), []);
        rig.adapter.set_focused_field(None);
        rig.adapter.set_notice_anchor(window(), window());
        if let Some(error) = error {
            rig.adapter.fail_focused_app(error);
        }

        let surfaces = rig.run(|step, _| step(fix()));

        let placement = match (error, surfaces.as_slice()) {
            (
                None,
                [
                    SurfaceState::Notice {
                        notice: Notice::NoTextField,
                        placement,
                    },
                ],
            ) => placement,
            (
                Some(expected),
                [
                    SurfaceState::Error {
                        error: SurfaceError::Platform(actual),
                        placement,
                        ..
                    },
                ],
            ) if expected == *actual => placement,
            _ => panic!("expected feedback, got {surfaces:?}"),
        };
        let placement = placement.expect("feedback needs a capsule at the window bottom");
        assert_eq!(placement.capsule.x + placement.capsule.width / 2.0, 300.0);
        assert!(placement.capsule.y > 350.0);
        assert!(placement.orb.is_none());
        assert_eq!(rig.adapter.read_count(), 0);
    }
}

#[test]
fn a_clean_field_notice_uses_the_field_edge_and_stays_hidden_if_clipped() {
    for clipped in [false, true] {
        let mut field = placed("the dog");
        if clipped {
            field.geometry.as_mut().unwrap().visible_bounds = None;
        }
        let rig = Rig::new(field, []);
        rig.adapter.set_notice_anchor(window(), window());

        let surfaces = rig.run(|step, _| step(fix()));

        let [
            SurfaceState::Busy { placement: field },
            SurfaceState::Notice {
                notice: Notice::NothingToFix,
                placement: notice,
            },
        ] = surfaces.as_slice()
        else {
            panic!("expected a clean field notice, got {surfaces:?}");
        };
        assert_eq!(field.is_none(), clipped);
        assert_eq!(notice, field);
        assert_eq!(rig.adapter.replace_count(), 0);
    }
}

#[test]
fn a_hidden_field_with_no_bounds_or_caret_gets_no_notice_but_a_visible_one_does() {
    // The adapter knows the field is hidden but has nothing to anchor to. Only a
    // visible field falls back to the window's bottom centre.
    for hidden in [false, true] {
        let mut field = placed("the dog");
        let geometry = field.geometry.as_mut().unwrap();
        geometry.bounds = None;
        geometry.caret = None;
        geometry.visible_bounds = (!hidden).then_some(geometry.window);
        let rig = Rig::new(field, []);
        rig.adapter.set_notice_anchor(window(), window());

        let surfaces = rig.run(|step, _| step(fix()));

        let [
            SurfaceState::Busy { placement: busy },
            SurfaceState::Notice {
                notice: Notice::NothingToFix,
                placement: notice,
            },
        ] = surfaces.as_slice()
        else {
            panic!("expected a clean field notice, got {surfaces:?}");
        };
        assert_eq!(busy.is_none(), hidden);
        assert_eq!(notice.is_none(), hidden);
    }
}

#[test]
fn losing_the_field_mid_fix_is_refused_as_changed_text() {
    let rig = Rig::new(
        FakeField::new("teh dog"),
        [TimedCorrection {
            after: SECOND,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );

    let surfaces = rig.run(|step, rig| {
        step(fix());
        rig.adapter.set_focused_field(None);
        step(Step::Advance(SECOND));
    });

    // The guarded replace sees a different focus than the one it read.
    assert_eq!(
        surfaces.last(),
        Some(&SurfaceState::Notice {
            notice: Notice::TextChanged,
            placement: None
        })
    );
}

#[test]
fn text_edited_while_fixing_is_refused_with_text_changed() {
    let rig = Rig::new(
        FakeField::new("teh dog"),
        [TimedCorrection {
            after: SECOND,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );

    let surfaces = rig.run(|step, rig| {
        step(fix());
        rig.adapter.set_field_text("teh dog barked");
        step(Step::Advance(SECOND));
    });

    assert_eq!(
        surfaces.last(),
        Some(&SurfaceState::Notice {
            notice: Notice::TextChanged,
            placement: None
        })
    );
    assert_eq!(
        surfaces.last().unwrap().label().as_deref(),
        Some("Text changed. Press again.")
    );
    assert_eq!(rig.adapter.field_text().as_deref(), Some("teh dog barked"));
}

// Nothing to fix

#[test]
fn clean_text_says_nothing_to_fix_and_is_left_alone() {
    let rig = Rig::new(FakeField::new("the dog"), []);

    let surfaces = rig.run(|step, _| step(fix()));

    assert_eq!(
        surfaces,
        [
            SurfaceState::Busy { placement: None },
            SurfaceState::Notice {
                notice: Notice::NothingToFix,
                placement: None
            }
        ]
    );
    assert_eq!(surfaces[1].label().as_deref(), Some("Nothing to fix"));
    assert_eq!(rig.adapter.field_text().as_deref(), Some("the dog"));
    assert_eq!(rig.adapter.replace_count(), 0);
}

#[test]
fn a_correction_that_changes_nothing_says_nothing_to_fix() {
    let rig = Rig::new(
        FakeField::new("the dog"),
        [TimedCorrection {
            after: Duration::ZERO,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );

    let surfaces = rig.run(|step, _| step(fix()));

    assert_eq!(
        surfaces.last(),
        Some(&SurfaceState::Notice {
            notice: Notice::NothingToFix,
            placement: None
        })
    );
    assert_eq!(rig.adapter.replace_count(), 0);
}

#[test]
fn nothing_to_fix_fades_after_about_five_seconds() {
    let rig = Rig::new(FakeField::new("the dog"), []);

    let surfaces = rig.run(|step, _| {
        step(fix());
        step(Step::Advance(Duration::from_millis(3999)));
    });
    assert_eq!(
        surfaces.last(),
        Some(&SurfaceState::Notice {
            notice: Notice::NothingToFix,
            placement: None
        })
    );

    let surfaces = Rig::new(FakeField::new("the dog"), []).run(|step, _| {
        step(fix());
        step(Step::Advance(Duration::from_secs(6)));
    });
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

// Error capsule

#[test]
fn engine_failure_shows_an_error_capsule_with_the_fix_hotkey() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));
    rig.adapter.set_bind_label(Trigger::Fix, "Alt+F9");

    let surfaces = rig.run(|step, _| step(fix()));

    let Some(SurfaceState::Error {
        error,
        hotkey,
        placement,
    }) = surfaces.last()
    else {
        panic!("expected an error capsule, got {surfaces:?}");
    };
    assert_eq!(
        *error,
        SurfaceError::Correction(CorrectionError::Unavailable)
    );
    assert_eq!(hotkey.as_deref(), Some("Alt+F9"));
    assert!(placement.is_some(), "the capsule belongs at the field edge");
    let state = surfaces.last().unwrap();
    assert_eq!(
        state.label().as_deref(),
        Some("Correction engine unavailable")
    );
    assert_eq!(
        state.capsule_label().as_deref(),
        Some("Correction engine unavailable · Alt+F9 retry")
    );
    assert_eq!(rig.adapter.field_text().as_deref(), Some("teh dog"));
}

#[test]
fn error_capsule_without_a_known_hotkey_has_no_retry_hint() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::InvalidOutput));
    // The fake adapter has no bind label until `set_bind_label` runs.

    let surfaces = rig.run(|step, _| step(fix()));

    let state = surfaces.last().unwrap();
    assert!(matches!(state, SurfaceState::Error { hotkey: None, .. }));
    assert_eq!(
        state.capsule_label().as_deref(),
        Some("Correction engine returned invalid edits")
    );
}

#[test]
fn error_capsule_stays_four_seconds_and_is_gone_by_six() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));

    let surfaces = rig.run(|step, _| {
        step(fix());
        step(Step::Advance(Duration::from_millis(3999)));
    });
    assert!(matches!(surfaces.last(), Some(SurfaceState::Error { .. })));
    assert_eq!(surfaces.len(), 2, "{surfaces:?}");

    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));
    let surfaces = rig.run(|step, _| {
        step(fix());
        step(Step::Advance(Duration::from_secs(6)));
    });
    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

#[test]
fn a_new_trigger_dismisses_a_showing_error_capsule_first() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));

    let surfaces = rig.run(|step, rig| {
        step(fix());
        let _resume = rig.adapter.pause_next_locate();
        step(fix());
    });

    assert!(matches!(surfaces[1], SurfaceState::Error { .. }));
    assert_eq!(surfaces[2], SurfaceState::Busy { placement: None });
    assert_eq!(surfaces.len(), 3);
}

#[test]
fn changing_focus_dismisses_a_showing_error_capsule() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));

    let surfaces = rig.run(|step, rig| {
        step(fix());
        rig.adapter.set_focused_field(Some(FakeField::new("other")));
        step(Step::Settle);
    });

    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
}

// Esc during a running job

#[test]
fn escape_reaches_the_app_until_the_fix_is_placed_then_stops_it() {
    let rig = Rig::new(
        placed("teh dog"),
        [TimedCorrection {
            after: SECOND,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );

    let surfaces = rig.run(|step, rig| {
        let resume = rig.adapter.pause_next_locate();
        step(fix());
        assert!(
            !rig.adapter.press_key(CaughtKey::Escape),
            "nothing is on screen before the field is placed, so Esc goes to the app"
        );
        drop(resume);
        step(Step::Settle);
        assert!(
            rig.adapter.press_key(CaughtKey::Escape),
            "the orb is visible, so Esc is caught"
        );
        step(Step::Settle);
        step(Step::Advance(SECOND));
    });

    assert_eq!(surfaces.last(), Some(&SurfaceState::Idle));
    assert_eq!(rig.adapter.replace_count(), 0);
    assert_eq!(rig.adapter.field_text().as_deref(), Some("teh dog"));
}

#[test]
fn escape_stops_a_fix_between_corrections_and_leaves_the_text_alone() {
    let rig = Rig::new(
        placed("teh dog is runing"),
        [
            TimedCorrection {
                after: Duration::ZERO,
                result: Ok(Correction::new(0..3, "the")),
            },
            TimedCorrection {
                after: SECOND,
                result: Ok(Correction::new(11..17, "running")),
            },
        ],
    );

    let surfaces = rig.run(|step, rig| {
        step(fix());
        assert!(rig.adapter.press_key(CaughtKey::Escape));
        step(Step::Settle);
        step(Step::Advance(SECOND));
    });

    assert!(matches!(
        surfaces.as_slice(),
        [
            SurfaceState::Busy { placement: Some(_) },
            SurfaceState::Idle
        ]
    ));
    assert_eq!(
        rig.adapter.field_text().as_deref(),
        Some("teh dog is runing")
    );
    assert!(rig.corrector.requests()[0].cancelled);
    assert_eq!(rig.adapter.replace_count(), 0);
}

#[test]
fn a_new_command_waits_for_the_toolkit_to_confirm_a_started_write() {
    for next in [
        Command::Trigger(Trigger::Fix),
        Command::CaughtKey(CaughtKey::Escape),
    ] {
        let rig = Rig::new(
            FakeField::new("teh dog"),
            [TimedCorrection {
                after: Duration::ZERO,
                result: Ok(Correction::new(0..3, "the")),
            }],
        );

        let surfaces = rig.run(|step, rig| {
            let reply = rig.adapter.pause_next_replace_reply();
            step(fix());
            assert_eq!(rig.adapter.field_text().as_deref(), Some("the dog"));
            step(Step::Command(next.clone()));
            assert_eq!(rig.adapter.read_count(), 1);
            assert!(reply.send(()).is_ok(), "{next:?} dropped the write reply");
            step(Step::Settle);
        });

        assert!(matches!(surfaces[1], SurfaceState::Applied { .. }));
        assert_eq!(rig.adapter.replace_count(), 1);
    }
}

#[test]
fn escape_is_released_once_the_job_ends() {
    let rig = Rig::new(
        FakeField::new("teh dog"),
        [TimedCorrection {
            after: Duration::ZERO,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );

    rig.run(|step, rig| {
        step(fix());
        assert!(
            !rig.adapter.press_key(CaughtKey::Escape),
            "Esc passes through to the app while only the undo key is caught"
        );
    });
}

#[test]
fn error_capsule_widens_leftwards_and_stays_inside_the_work_area() {
    let rig = Rig::new(placed("teh dog"), failing(CorrectionError::Unavailable));
    let surfaces = rig.run(|step, _| step(fix()));
    let Some(SurfaceState::Error {
        placement: Some(placement),
        ..
    }) = surfaces.last()
    else {
        panic!("expected a placed error capsule");
    };

    let wide = placement.with_capsule_width(250.0);
    assert_eq!(wide.capsule.right(), placement.capsule.right());
    assert_eq!(wide.capsule.width, 250.0);

    let huge = placement.with_capsule_width(5000.0);
    // At the left edge the capsule grows rightward rather than cutting its label.
    assert_eq!(huge.capsule.x, placement.work_area.x);
    assert_eq!(huge.capsule.width, placement.work_area.width);

    let narrow = placement.with_capsule_width(10.0);
    assert_eq!(narrow.capsule, placement.capsule);
}

#[test]
fn off_in_notice_uses_a_friendly_app_name_not_the_raw_window_class() {
    for (class, shown) in [
        ("org.keepassxc.KeePassXC", "KeePassXC"),
        ("keepassxc", "KeePassXC"),
        ("com.bitwarden.desktop", "Bitwarden"),
        ("com.onepassword.OnePassword", "1Password"),
        ("1password", "1Password"),
        ("org.example.Vault", "Vault"),
        // An unknown ID that merely contains a known name is not that app.
        ("notbitwarden", "notbitwarden"),
    ] {
        let mut field = FakeField::new("teh dog");
        field.app.id = class.to_ascii_lowercase();
        field.app.name = class.into();
        let config = Config {
            blocklist: [class.to_ascii_lowercase()].into(),
            ..Config::default()
        };
        let rig = Rig::new(field, []);

        let surfaces = rig.run_with(config, |step, _| step(fix()));

        assert_eq!(
            surfaces,
            [SurfaceState::Notice {
                notice: Notice::OffIn(shown.into()),
                placement: None
            }],
            "{class}"
        );
        assert_eq!(rig.adapter.read_count(), 0, "{class}");
    }
}

#[test]
fn busy_fix_arms_escape_with_a_finite_renewable_lease() {
    let rig = Rig::new(
        placed("teh dog"),
        [TimedCorrection {
            after: 25 * SECOND,
            result: Ok(Correction::new(0..3, "the")),
        }],
    );
    let start = rig.clock.now();

    rig.run(|step, rig| {
        step(fix());
        let (keys, deadline) = rig.adapter.key_lease().expect("Esc is caught");
        assert_eq!(keys, [CaughtKey::Escape]);
        let first_deadline = deadline.expect("Busy Fix Esc lease must have a finite deadline");

        step(Step::Advance(first_deadline - start));
        let (keys, renewed) = rig
            .adapter
            .key_lease()
            .expect("Esc lease should renew while Fix is running");
        assert_eq!(keys, [CaughtKey::Escape]);
        assert!(renewed.expect("renewed deadline") > first_deadline);

        step(Step::Advance(25 * SECOND - (first_deadline - start)));
        assert_eq!(rig.adapter.field_text().as_deref(), Some("the dog"));
    });
}

#[test]
fn a_stalled_correction_times_out_and_releases_escape() {
    for trigger in [Trigger::Fix, Trigger::Review] {
        let rig = Rig::new(
            placed("teh dog"),
            [TimedCorrection {
                after: 60 * SECOND,
                result: Ok(Correction::new(0..3, "the")),
            }],
        );

        let surfaces = rig.run(|step, rig| {
            step(Step::Command(Command::Trigger(trigger)));
            assert!(rig.adapter.key_lease().is_some());
            step(Step::Advance(30 * SECOND));
            assert!(rig.adapter.key_lease().is_none(), "Esc must pass through");
            assert!(rig.corrector.requests()[0].cancelled);
        });

        let last = surfaces.last().unwrap();
        assert_eq!(last.label().as_deref(), Some("Correction timed out"));
        assert_eq!(rig.adapter.field_text().as_deref(), Some("teh dog"));
    }
}

#[test]
fn every_id_on_the_default_blocklist_is_a_known_app() {
    // known_app_name must keep pace with DEFAULT_BLOCKLIST: Settings groups the
    // default list into one row per app through it.
    for id in DEFAULT_BLOCKLIST {
        assert!(known_app_name(id).is_some(), "{id} is not a known app");
    }
}
