//! Platform-free state machine tests for the guided onboarding flow.

use futures::executor::block_on;
use gram_core::{
    Correction, CorrectionPipeline, OnboardingFlow, OnboardingStep, PRACTICE_FIXED, PRACTICE_TEXT,
    PracticePhase, SetupMode, fix_text,
    platform::SetupStatus,
    run_setup,
    testing::{FakeClock, FakeCorrector, FakePlatformAdapter, ScriptedSetupStep},
};

fn script(id: &str, title: &str) -> ScriptedSetupStep {
    ScriptedSetupStep {
        step: gram_core::platform::SetupStep {
            id: id.into(),
            title: title.into(),
            depends_on: Vec::new(),
            needs_app_restart: false,
        },
        status: Ok(SetupStatus::Ready { warning: None }),
        fix: Ok(SetupStatus::Ready { warning: None }),
        reset: Ok(SetupStatus::NeedsFix {
            guidance: "removed".into(),
        }),
    }
}

#[test]
fn first_run_walks_welcome_practice_and_wraps_setup_guide() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps(vec![
        script("accessibility", "Accessibility"),
        script("keys", "Keys"),
    ]);
    let report = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();

    let mut flow = OnboardingFlow::new(true, false);
    assert_eq!(flow.step(), OnboardingStep::Welcome);
    assert_eq!(flow.step_position(), Some((1, 6)));
    assert!(flow.shows_sheet());
    assert!(!flow.can_go_back());
    assert!(flow.can_skip());
    assert!(!flow.back());

    flow.advance(report.steps.len());
    assert_eq!(flow.step(), OnboardingStep::Model);
    assert_eq!(flow.step_position(), Some((2, 6)));
    assert!(flow.can_go_back() && flow.can_skip());
    flow.advance(report.steps.len());
    assert_eq!(flow.step(), OnboardingStep::Practice);
    assert_eq!(flow.step_position(), Some((3, 6)));
    assert!(flow.can_go_back());

    // Continuing after Practice lands in today's SetupGuide at its first step.
    flow.advance(report.steps.len());
    assert_eq!(flow.step(), OnboardingStep::Setup);
    assert_eq!(flow.step_position(), None);
    assert!(!flow.shows_sheet());
    let view = flow.compose(&report, Ok(Vec::new()));
    assert!(view.guided);
    assert_eq!(view.focused_step().unwrap().id, "accessibility");

    flow.advance(report.steps.len());
    assert_eq!(
        flow.compose(&report, Ok(Vec::new()))
            .focused_step()
            .unwrap()
            .id,
        "keys"
    );

    // Back walks from SetupGuide's later step -> step 0 -> Practice -> Model -> Welcome.
    assert!(flow.back());
    assert_eq!(
        flow.compose(&report, Ok(Vec::new()))
            .focused_step()
            .unwrap()
            .id,
        "accessibility"
    );
    assert!(flow.back());
    assert_eq!(flow.step(), OnboardingStep::Practice);
    assert!(flow.back());
    assert_eq!(flow.step(), OnboardingStep::Model);
    assert!(flow.back());
    assert_eq!(flow.step(), OnboardingStep::Welcome);
}

#[test]
fn practice_keeps_typed_text_across_back_and_runs_real_fix_and_undo() {
    let mut flow = OnboardingFlow::new(true, false);
    flow.advance(0);
    flow.skip();
    assert_eq!(flow.step(), OnboardingStep::Practice);
    assert_eq!(flow.practice().text, PRACTICE_TEXT);

    let custom = "Keep teh dog runing today please.";
    flow.practice_mut().edit(custom);
    assert!(flow.back());
    assert_eq!(flow.step(), OnboardingStep::Model);

    flow.advance(0);
    assert_eq!(flow.step(), OnboardingStep::Practice);
    assert_eq!(flow.practice().text, custom);

    let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]));
    let outcome = block_on(fix_text(
        &pipeline,
        &FakeClock::default(),
        &flow.practice().text,
    ));
    flow.practice_mut().apply_fix(outcome);
    assert_eq!(flow.practice().text, "Keep the dog running today please.");
    assert_eq!(
        flow.practice().phase.status_label().as_deref(),
        Some("2 fixed")
    );
    assert!(matches!(
        flow.practice().phase,
        PracticePhase::Fixed { ref changes, .. } if changes.len() == 2
    ));

    // Back after fixing keeps the fixed state and text too.
    assert!(flow.back());
    flow.advance(0);
    assert_eq!(flow.practice().text, "Keep the dog running today please.");
    assert!(flow.practice_mut().undo());
    assert_eq!(flow.practice().text, custom);
    assert_eq!(
        flow.practice().phase.status_label().as_deref(),
        Some("Original restored.")
    );
}

#[test]
fn undo_is_skipped_when_user_edits_text_after_fix() {
    let mut flow = OnboardingFlow::new(true, false);
    flow.advance(0);
    let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([
        Correction::new(5..8, "the"),
        Correction::new(13..19, "running"),
    ]));
    let outcome = block_on(fix_text(
        &pipeline,
        &FakeClock::default(),
        &flow.practice().text,
    ));
    flow.practice_mut().apply_fix(outcome);
    assert_eq!(flow.practice().text, PRACTICE_FIXED);

    flow.practice_mut().edit("Keep the dog running tomorrow.");
    assert!(!flow.practice_mut().undo());
    assert_eq!(flow.practice().text, "Keep the dog running tomorrow.");
    assert_eq!(
        flow.practice().phase.status_label().as_deref(),
        Some("Undo skipped. Text changed.")
    );
}

#[test]
fn skip_lands_in_guided_setup_and_returning_users_never_reenter_welcome() {
    let adapter = FakePlatformAdapter::default();
    adapter.set_setup_steps(vec![script("accessibility", "Accessibility")]);
    let report = block_on(run_setup(&adapter, SetupMode::Check)).unwrap();

    // Skipping Welcome lands directly in SetupGuide.
    let mut skipped_welcome = OnboardingFlow::new(true, false);
    skipped_welcome.skip();
    assert_eq!(skipped_welcome.step(), OnboardingStep::Setup);
    assert!(skipped_welcome.compose(&report, Ok(Vec::new())).guided);

    // Skipping Practice also lands in SetupGuide.
    let mut skipped_practice = OnboardingFlow::new(true, false);
    skipped_practice.advance(report.steps.len());
    skipped_practice.skip();
    assert_eq!(skipped_practice.step(), OnboardingStep::Practice);
    skipped_practice.skip();
    assert_eq!(skipped_practice.step(), OnboardingStep::Setup);
    assert!(skipped_practice.compose(&report, Ok(Vec::new())).guided);

    // A returning user starts in Setup status view, never Welcome or Practice.
    let mut returning = OnboardingFlow::new(false, true);
    assert_eq!(returning.step(), OnboardingStep::Setup);
    assert!(!returning.shows_sheet());
    assert!(!returning.can_go_back());
    assert!(!returning.can_skip());
    assert!(!returning.compose(&report, Ok(Vec::new())).guided);

    // Reopening from Help & Troubleshooting starts at Welcome and allows Back to Help.
    returning.run_again();
    assert_eq!(returning.step(), OnboardingStep::Welcome);
    assert!(returning.can_go_back());
    assert!(returning.back());
    assert_eq!(returning.step(), OnboardingStep::Setup);
    assert!(!returning.compose(&report, Ok(Vec::new())).guided);
}
