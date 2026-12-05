//! The Setup page: first-run steps, live status, and the restart notice (GRAM-43).

use std::pin::pin;

use futures::{FutureExt, channel::mpsc, executor::block_on};
use gram_core::platform::{AppIdentity, PlatformError, SetupStatus, SetupStep};
use gram_core::setup::{SetupMode, StepState, run_setup};
use gram_core::testing::{FakeCorrector, FakeField, FakePlatformAdapter, ScriptedSetupStep};
use gram_core::{
    AppRestart, Command, Core, Correction, Notice, PRACTICE_TEXT, SetupGuide, SurfaceError,
    SurfaceState, Trigger, compose,
};

fn script(id: &str, title: &str, depends_on: &[&str], status: SetupStatus) -> ScriptedSetupStep {
    ScriptedSetupStep {
        step: SetupStep {
            id: id.into(),
            title: title.into(),
            depends_on: depends_on.iter().map(|dep| (*dep).to_owned()).collect(),
            needs_app_restart: false,
        },
        status: Ok(status.clone()),
        fix: Ok(status),
        reset: Ok(SetupStatus::NeedsFix {
            guidance: "removed".into(),
        }),
    }
}

fn ready() -> SetupStatus {
    SetupStatus::Ready { warning: None }
}

fn page_steps(accessibility: SetupStatus) -> Vec<ScriptedSetupStep> {
    vec![
        script("welcome", "Welcome", &[], ready()),
        script("accessibility", "Accessibility", &[], accessibility),
        script("input-method", "Input method", &[], ready()),
        script("keys", "Keys", &[], ready()),
        script("restarts", "Restarts", &["accessibility"], ready()),
        script("try-it", "Try it", &["keys"], ready()),
    ]
}

#[test]
fn first_run_walks_one_step_at_a_time_and_then_shows_status() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps(page_steps(ready()));
    let report = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();
    let mut guide = SetupGuide::new(false);

    let welcome = compose(&guide, &report, Ok(Vec::new()));
    assert!(welcome.guided);
    assert_eq!(welcome.focused_step().unwrap().title, "Welcome");
    assert!(welcome.focused_step().unwrap().line().ends_with("✓"));
    assert!(!welcome.attention);
    assert!(!welcome.opens_on_setup());

    for title in [
        "Accessibility",
        "Input method",
        "Keys",
        "Restarts",
        "Try it",
    ] {
        guide.advance(report.steps.len());
        let view = compose(&guide, &report, Ok(Vec::new()));
        assert!(view.guided, "{title}");
        assert_eq!(view.focused_step().unwrap().title, title);
    }

    guide.back();
    let back = compose(&guide, &report, Ok(Vec::new()));
    assert!(back.guided);
    assert_eq!(back.focused_step().unwrap().title, "Restarts");
    guide.advance(report.steps.len());
    assert_eq!(
        compose(&guide, &report, Ok(Vec::new()))
            .focused_step()
            .unwrap()
            .title,
        "Try it"
    );

    guide.advance(report.steps.len());
    let status = compose(&guide, &report, Ok(Vec::new()));
    assert!(!status.guided);
    assert!(guide.completed());
    let lines: Vec<_> = status.steps.iter().map(|step| step.line()).collect();
    assert_eq!(
        lines,
        [
            "Welcome: ✓",
            "Accessibility: ✓",
            "Input method: ✓",
            "Keys: ✓",
            "Restarts: ✓",
            "Try it: ✓",
        ]
    );
}

#[test]
fn a_failed_step_blocks_only_its_dependents_and_marks_the_sidebar() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps(page_steps(SetupStatus::NeedsFix {
        guidance: "Turn on the accessibility bus".into(),
    }));
    let report = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();
    let mut guide = SetupGuide::new(false);
    guide.advance(report.steps.len());
    let view = compose(&guide, &report, Ok(Vec::new()));

    assert_eq!(
        view.focused_step().unwrap().line(),
        "Accessibility: Turn on the accessibility bus"
    );
    assert!(matches!(
        &report.steps[4].state,
        StepState::Blocked { waiting_on } if waiting_on == "accessibility"
    ));
    assert!(matches!(report.steps[3].state, StepState::Ready { .. }));
    assert_eq!(report.steps[4].line(), "Restarts: waiting on accessibility");
    assert!(view.attention);
    assert!(view.opens_on_setup());

    // Finishing first run keeps the status view. The dot stays while a check fails.
    for _ in 0..report.steps.len() {
        guide.advance(report.steps.len());
    }
    let later = compose(&guide, &report, Ok(Vec::new()));
    assert!(!later.guided);
    assert!(later.attention);
    assert!(later.opens_on_setup());
}

#[test]
fn restarts_lists_only_the_open_apps_that_need_one_and_ticks_the_readable_ones() {
    let report = block_on(run_setup(&FakePlatformAdapter::default(), SetupMode::Check)).unwrap();
    let view = compose(
        &SetupGuide::new(true),
        &report,
        Ok(vec![
            AppRestart {
                name: "Slack".into(),
                readable: false,
            },
            AppRestart {
                name: "Chromium".into(),
                readable: true,
            },
        ]),
    );
    assert!(view.restarts_error.is_none());
    assert_eq!(view.restarts.len(), 2);
    assert!(view.restarts.iter().all(|app| app.name != "Firefox"));
    assert!(!view.restarts[0].readable);
    assert!(view.restarts[1].readable);

    let failed = compose(
        &SetupGuide::new(true),
        &report,
        Err("hyprctl failed: down".into()),
    );
    assert!(failed.restarts.is_empty());
    assert_eq!(
        failed.restarts_error.as_deref(),
        Some("hyprctl failed: down")
    );
}

#[test]
fn the_practice_field_fixes_its_seeded_mistakes_on_super_period() {
    let mut field = FakeField::new(PRACTICE_TEXT);
    field.app = AppIdentity {
        id: "gram".into(),
        name: "gram".into(),
    };
    let adapter = FakePlatformAdapter::new(field);
    let corrector = FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]);
    let mut core = Core::new(
        adapter.clone(),
        corrector,
        gram_core::testing::FakeClock::default(),
    );
    let mut surfaces = Vec::new();
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Applied { .. })
    ));
    assert_eq!(
        adapter.field_text().as_deref(),
        Some("Keep the dog running today.")
    );
}

#[test]
fn an_unreachable_app_asks_for_one_restart_and_names_the_app() {
    let mut field = FakeField::new("hello");
    field.unreachable = true;
    field.app = AppIdentity {
        id: "slack".into(),
        name: "Slack".into(),
    };
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([]),
        gram_core::testing::FakeClock::default(),
    );
    let mut surfaces = Vec::new();
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert_eq!(adapter.field_text().as_deref(), Some("hello"));
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Notice {
            notice: Notice::RestartApp(app),
            ..
        }) if app == "Slack"
    ));
    assert_eq!(
        surfaces.last().unwrap().label().as_deref(),
        Some("Restart Slack so gram can reach it")
    );
}

#[test]
fn an_unreachable_electron_app_offers_setup_until_its_launcher_is_ready() {
    for (ready, blocked, expected) in [
        (false, false, Notice::EnableTextAccess("Signal".into())),
        (true, false, Notice::RestartApp("Signal".into())),
        (false, true, Notice::OffIn("Signal".into())),
    ] {
        let mut field = FakeField::new("private");
        field.unreachable = true;
        field.launcher_ready = Some(ready);
        field.app = AppIdentity {
            id: "signal".into(),
            name: "Signal".into(),
        };
        let adapter = FakePlatformAdapter::new(field);
        let mut core = Core::new(
            adapter.clone(),
            FakeCorrector::new([]),
            gram_core::testing::FakeClock::default(),
        );
        let mut config = gram_core::Config::default();
        if blocked {
            config.blocklist.insert("signal".into());
        }
        let (commands, inbox) = mpsc::unbounded();
        commands
            .unbounded_send(Command::ConfigChanged(config))
            .unwrap();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        let mut surfaces = Vec::new();
        {
            let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
            assert!(run.as_mut().now_or_never().is_none());
        }
        assert!(
            matches!(surfaces.last(), Some(SurfaceState::Notice { notice, .. }) if *notice == expected)
        );
        assert_eq!(adapter.read_count(), 0);
        assert_eq!(adapter.replace_count(), 0);
    }
}

#[test]
fn access_denied_is_not_a_restart_notice() {
    let mut field = FakeField::new("secret");
    field.read_error = Some(PlatformError::AccessDenied);
    field.app = AppIdentity {
        id: "slack".into(),
        name: "Slack".into(),
    };
    let adapter = FakePlatformAdapter::new(field);
    let mut core = Core::new(
        adapter.clone(),
        FakeCorrector::new([]),
        gram_core::testing::FakeClock::default(),
    );
    let mut surfaces = Vec::new();
    let (commands, inbox) = mpsc::unbounded();
    commands
        .unbounded_send(Command::Trigger(Trigger::Fix))
        .unwrap();
    {
        let mut run = pin!(core.run(inbox, |surface| surfaces.push(surface)));
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert_eq!(adapter.field_text().as_deref(), Some("secret"));
    assert!(matches!(
        surfaces.last(),
        Some(SurfaceState::Error {
            error: SurfaceError::Platform(PlatformError::AccessDenied),
            ..
        })
    ));
    assert_eq!(
        surfaces.last().unwrap().label().as_deref(),
        Some("Cannot access this field")
    );
}
