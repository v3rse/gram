use futures::executor::block_on;
use gram_core::platform::{PlatformAdapter, SetupError, SetupStatus, SetupStep};
use gram_core::setup::{SetupMode, StepState, reset_setup, run_setup};
use gram_core::testing::{FakePlatformAdapter, ScriptedSetupStep};

fn script(
    id: &str,
    depends_on: &[&str],
    status: SetupStatus,
    after_fix: SetupStatus,
) -> ScriptedSetupStep {
    ScriptedSetupStep {
        step: SetupStep {
            id: id.into(),
            title: id.into(),
            depends_on: depends_on.iter().map(|dep| (*dep).to_owned()).collect(),
            needs_app_restart: false,
        },
        status: Ok(status),
        fix: Ok(after_fix),
        reset: Ok(SetupStatus::NeedsFix {
            guidance: "removed".into(),
        }),
    }
}

fn ready() -> SetupStatus {
    SetupStatus::Ready { warning: None }
}

fn broken(guidance: &str) -> SetupStatus {
    SetupStatus::NeedsFix {
        guidance: guidance.into(),
    }
}

#[test]
fn a_failed_step_blocks_only_the_steps_that_depend_on_it() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([
        script(
            "accessibility",
            &[],
            broken("Turn on the accessibility bus"),
            broken("Turn on the accessibility bus"),
        ),
        script(
            "input-method",
            &["accessibility"],
            ready(),
            broken("should not run"),
        ),
        script("keys", &[], broken("Add gram's keys"), ready()),
    ]);

    let report = block_on(run_setup(&adapter, SetupMode::Fix)).unwrap();

    assert!(matches!(
        &report.steps[0].state,
        StepState::NeedsFix { guidance } if guidance == "Turn on the accessibility bus"
    ));
    assert!(matches!(
        &report.steps[1].state,
        StepState::Blocked { waiting_on } if waiting_on == "accessibility"
    ));
    assert!(matches!(report.steps[2].state, StepState::Ready { .. }));
    assert_eq!(
        block_on(adapter.check_setup("input-method")).unwrap(),
        ready()
    );
    assert_eq!(block_on(adapter.check_setup("keys")).unwrap(), ready());
    assert!(!report.ok());
    let text = report.render();
    assert!(text.contains("accessibility: Turn on the accessibility bus\n"));
    assert!(text.contains("input-method: waiting on accessibility\n"));
    assert!(text.contains("keys: ✓\n"));
    assert!(!text.contains("should not run"));
}

#[test]
fn a_fix_is_checked_again_and_a_check_run_does_not_apply_fixes() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([script(
        "keys",
        &[],
        broken("before"),
        broken("still broken"),
    )]);

    let checked = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();
    assert!(matches!(
        &checked.steps[0].state,
        StepState::NeedsFix { guidance } if guidance == "before"
    ));
    assert_eq!(
        block_on(adapter.check_setup("keys")).unwrap(),
        broken("before")
    );
    assert!(!checked.ok());
    assert!(checked.render().contains("keys: before\n"));

    let fixed = block_on(run_setup(&adapter, SetupMode::Fix)).unwrap();
    assert!(matches!(
        &fixed.steps[0].state,
        StepState::NeedsFix { guidance } if guidance == "still broken"
    ));
    assert!(fixed.render().contains("keys: still broken\n"));
    assert!(!fixed.render().contains("before"));
}

#[test]
fn a_passing_recheck_marks_the_step_ready() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([
        {
            let mut step = script(
                "accessibility",
                &[],
                broken("Add the accessibility flags"),
                ready(),
            );
            step.step.needs_app_restart = true;
            step.step.title = "Accessibility".into();
            step
        },
        script(
            "keys",
            &["accessibility"],
            broken("Add gram's keys"),
            ready(),
        ),
    ]);

    let report = block_on(run_setup(&adapter, SetupMode::Fix)).unwrap();
    assert!(report.steps[0].applied_fix);
    assert!(report.steps[0].needs_app_restart);
    assert!(report.ok());
    let text = report.render();
    assert!(text.contains(
        "Accessibility: ✓ Restart the affected apps once. If an app still has no accessibility tree, log in again.\n"
    ));
    assert!(text.contains("keys: ✓\n"));

    let again = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();
    assert!(!again.steps[0].applied_fix);
    assert!(again.ok());
    assert!(again.render().contains("Accessibility: ✓\n"));
    assert!(!again.render().contains("Restart"));
}

#[test]
fn a_blocked_step_blocks_its_own_dependents_and_a_cycle_runs_nothing() {
    let chain = FakePlatformAdapter::default();
    chain.set_setup_steps([
        script("accessibility", &[], broken("bus"), broken("bus")),
        script("input-method", &["accessibility"], broken("addon"), ready()),
        script("restarts", &["input-method"], broken("apps"), ready()),
    ]);
    let report = block_on(run_setup(&chain, SetupMode::Fix)).unwrap();
    assert!(matches!(report.steps[1].state, StepState::Blocked { .. }));
    assert!(matches!(
        &report.steps[2].state,
        StepState::Blocked { waiting_on } if waiting_on == "input-method"
    ));
    assert_eq!(
        block_on(chain.check_setup("restarts")).unwrap(),
        broken("apps")
    );

    let cycle = FakePlatformAdapter::default();
    cycle.set_setup_steps([
        script("accessibility", &["keys"], broken("bus"), ready()),
        script("keys", &["accessibility"], broken("binds"), ready()),
    ]);
    let report = block_on(run_setup(&cycle, SetupMode::Fix)).unwrap();
    assert!(
        report
            .steps
            .iter()
            .all(|step| matches!(step.state, StepState::Blocked { .. }))
    );
    assert_eq!(
        block_on(cycle.check_setup("keys")).unwrap(),
        broken("binds")
    );
    assert!(!report.ok());
}

#[test]
fn a_missing_dependency_blocks_that_step_only() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([
        script("keys", &["welcome"], broken("Add gram's keys"), ready()),
        script("accessibility", &[], broken("bus"), ready()),
    ]);
    let report = block_on(run_setup(&adapter, SetupMode::Fix)).unwrap();
    assert!(matches!(
        &report.steps[0].state,
        StepState::Blocked { waiting_on } if waiting_on == "welcome"
    ));
    assert!(matches!(report.steps[1].state, StepState::Ready { .. }));
    assert_eq!(
        block_on(adapter.check_setup("keys")).unwrap(),
        broken("Add gram's keys")
    );
}

#[test]
fn a_fix_error_is_reported_and_the_step_stays_unfixed() {
    let adapter = FakePlatformAdapter::default();
    let mut step = script("keys", &[], broken("Add gram's keys"), ready());
    step.fix = Err(SetupError::failed("the fix failed: unit not found"));
    adapter.set_setup_steps([step]);
    let report = block_on(run_setup(&adapter, SetupMode::Fix)).unwrap();
    assert!(matches!(
        &report.steps[0].state,
        StepState::NeedsFix { guidance } if guidance == "the fix failed: unit not found"
    ));
    assert!(!report.steps[0].applied_fix);
    assert_eq!(
        block_on(adapter.check_setup("keys")).unwrap(),
        broken("Add gram's keys")
    );
}

#[test]
fn reset_runs_every_step_and_returns_the_failures() {
    let adapter = FakePlatformAdapter::default();
    let mut blocked = script("accessibility", &[], ready(), ready());
    blocked.reset = Err(SetupError::failed("cannot remove the flags file"));
    adapter.set_setup_steps([
        blocked,
        script("keys", &["accessibility"], ready(), ready()),
    ]);
    let error = block_on(reset_setup(&adapter)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "accessibility: cannot remove the flags file"
    );
    assert_eq!(
        block_on(adapter.check_setup("accessibility")).unwrap(),
        ready()
    );
    let multiline = FakePlatformAdapter::default();
    let mut blocked = script("accessibility", &[], ready(), ready());
    blocked.reset = Err(SetupError::failed(
        "cannot remove the flags file\ncannot clear the session",
    ));
    multiline.set_setup_steps([blocked, script("keys", &[], ready(), ready())]);
    let error = block_on(reset_setup(&multiline)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "accessibility: cannot remove the flags file. accessibility: cannot clear the session"
    );
    let login_unit = FakePlatformAdapter::default();
    let mut step = script("input-method", &[], ready(), ready());
    step.reset = Err(SetupError::failed(
        "input-method: restart-fcitx5 failed\nlogin-unit: daemon-reload failed",
    ));
    login_unit.set_setup_steps([step]);
    let error = block_on(reset_setup(&login_unit)).unwrap_err();
    assert_eq!(
        error.to_string(),
        "input-method: restart-fcitx5 failed. login-unit: daemon-reload failed"
    );
    assert_eq!(
        block_on(adapter.check_setup("keys")).unwrap(),
        broken("removed")
    );

    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([
        script("accessibility", &[], ready(), ready()),
        script("keys", &["accessibility"], ready(), ready()),
    ]);
    block_on(reset_setup(&adapter)).unwrap();
    assert_eq!(
        block_on(adapter.check_setup("accessibility")).unwrap(),
        broken("removed")
    );
    assert_eq!(
        block_on(adapter.check_setup("keys")).unwrap(),
        broken("removed")
    );
}

#[test]
fn a_warning_is_printed_with_the_check_mark_and_does_not_fail() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps([script(
        "keys",
        &[],
        SetupStatus::Ready {
            warning: Some("Super+. is already bound to omarchy.emojis".into()),
        },
        ready(),
    )]);
    let report = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();
    assert!(report.ok());
    assert_eq!(
        report.render(),
        "keys: ✓ Super+. is already bound to omarchy.emojis\n"
    );
}
