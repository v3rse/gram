//! Guided first-run onboarding state, apart from drawing.
//!
//! Welcome, optional model download and offline Practice precede platform
//! permissions. The flow hands off to [`SetupGuide`] for platform checks without
//! replacing them. The assistance choice and Fix shortcut follow platform setup.

use crate::{
    AppRestart, AppliedCorrection, PRACTICE_TEXT, SetupGuide, SetupReport, SetupView, SurfaceError,
    TextFix, TextUndo, compose,
};

/// One step in the onboarding flow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnboardingStep {
    #[default]
    Welcome,
    Model,
    Practice,
    /// Today's guided setup or completed status list managed by [`SetupGuide`].
    Setup,
    Assistance,
    Shortcut,
}

/// Outcome shown under the practice field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PracticePhase {
    /// Waiting for the user to try fixing the sentence.
    #[default]
    Ready,
    /// Corrections were applied; Undo stays offered while the field matches what gram wrote.
    Fixed {
        changes: Vec<AppliedCorrection>,
        undo: TextUndo,
    },
    /// Undo restored the text from before the fix.
    Undone,
    /// Undo was skipped because the user edited the field after gram fixed it.
    UndoSkipped,
    /// Correction ran and found nothing to change.
    NothingToFix,
    /// Correction failed with a plain-English reason.
    Failed(String),
}

impl PracticePhase {
    /// Capsule/status wording matching gram's real field pop-ups.
    pub fn status_label(&self) -> Option<String> {
        match self {
            Self::Ready => None,
            Self::Fixed { changes, .. } => Some(format!("{} fixed", changes.len())),
            Self::Undone => Some("Original restored.".into()),
            Self::UndoSkipped => Some("Undo skipped. Text changed.".into()),
            Self::NothingToFix => Some("Nothing to fix".into()),
            Self::Failed(reason) => Some(reason.clone()),
        }
    }
}

/// State of the in-window practice field, preserved across Back and Continue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PracticeState {
    pub text: String,
    pub phase: PracticePhase,
}

impl Default for PracticeState {
    fn default() -> Self {
        Self::new()
    }
}

impl PracticeState {
    pub fn new() -> Self {
        Self {
            text: PRACTICE_TEXT.into(),
            phase: PracticePhase::Ready,
        }
    }

    /// Record text typed or edited by the user without resetting it on navigation.
    pub fn edit(&mut self, next: impl Into<String>) {
        let next = next.into();
        if next == self.text {
            return;
        }
        self.text = next;
        match &self.phase {
            PracticePhase::Fixed { .. } | PracticePhase::Ready => {}
            PracticePhase::Undone
            | PracticePhase::UndoSkipped
            | PracticePhase::NothingToFix
            | PracticePhase::Failed(_) => {
                self.phase = PracticePhase::Ready;
            }
        }
    }

    /// Record the outcome of running the real Correction engine on the practice text.
    pub fn apply_fix(&mut self, outcome: Result<Option<TextFix>, SurfaceError>) {
        match outcome {
            Ok(Some(fix)) => {
                self.text = fix.text;
                self.phase = PracticePhase::Fixed {
                    changes: fix.changes,
                    undo: fix.undo,
                };
            }
            Ok(None) => {
                self.phase = PracticePhase::NothingToFix;
            }
            Err(error) => {
                self.phase = PracticePhase::Failed(practice_error(error));
            }
        }
    }

    /// Undo the last applied fix using its [`TextUndo`], returning whether text was restored.
    pub fn undo(&mut self) -> bool {
        let PracticePhase::Fixed { undo, .. } = &self.phase else {
            return false;
        };
        match undo.apply(&self.text) {
            Ok(restored) => {
                self.text = restored;
                self.phase = PracticePhase::Undone;
                true
            }
            Err(_) => {
                self.phase = PracticePhase::UndoSkipped;
                false
            }
        }
    }

    /// Restore the seeded sentence and clear any previous outcome.
    pub fn reset(&mut self) {
        self.text = PRACTICE_TEXT.into();
        self.phase = PracticePhase::Ready;
    }
}

fn practice_error(error: SurfaceError) -> String {
    match error {
        SurfaceError::Correction(reason) => reason.message().into(),
        SurfaceError::WriteRefused(_) => crate::platform::PlatformError::Changed.message().into(),
        SurfaceError::Platform(reason) => reason.message().into(),
        SurfaceError::Rewrite(reason) => reason.message().into(),
        SurfaceError::Download(reason) => reason.message().into(),
    }
}

/// Guided onboarding wrapper around [`SetupGuide`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingFlow {
    step: OnboardingStep,
    guide: SetupGuide,
    practice: PracticeState,
    /// True when reopened from Help & Troubleshooting after setup had already run.
    reopened: bool,
    /// True when this session walked through Welcome, Model and Practice before reaching [`SetupGuide`].
    entered_from_intro: bool,
}

impl OnboardingFlow {
    /// Start at Welcome on first run, or directly in [`SetupGuide`] for returning users.
    pub fn new(first_run: bool, setup_completed: bool) -> Self {
        if first_run {
            Self {
                step: OnboardingStep::Welcome,
                guide: SetupGuide::new(false),
                practice: PracticeState::new(),
                reopened: false,
                entered_from_intro: true,
            }
        } else {
            Self {
                step: OnboardingStep::Setup,
                guide: SetupGuide::new(setup_completed),
                practice: PracticeState::new(),
                reopened: false,
                entered_from_intro: false,
            }
        }
    }

    /// Reopen the flow from Help & Troubleshooting.
    pub fn run_again(&mut self) {
        self.step = OnboardingStep::Welcome;
        self.guide = SetupGuide::new(false);
        self.practice.reset();
        self.reopened = true;
        self.entered_from_intro = true;
    }

    pub fn step(&self) -> OnboardingStep {
        self.step
    }

    /// 1-based position in onboarding. Platform setup supplies its own indicator.
    pub fn step_position(&self) -> Option<(usize, usize)> {
        match self.step {
            OnboardingStep::Welcome => Some((1, 6)),
            OnboardingStep::Model => Some((2, 6)),
            OnboardingStep::Practice => Some((3, 6)),
            OnboardingStep::Setup => None,
            OnboardingStep::Assistance => Some((5, 6)),
            OnboardingStep::Shortcut => Some((6, 6)),
        }
    }

    /// True while showing a sheet instead of [`SetupGuide`].
    pub fn shows_sheet(&self) -> bool {
        self.step != OnboardingStep::Setup
    }

    pub fn can_go_back(&self) -> bool {
        match self.step {
            OnboardingStep::Welcome => self.reopened,
            OnboardingStep::Model
            | OnboardingStep::Practice
            | OnboardingStep::Assistance
            | OnboardingStep::Shortcut => true,
            OnboardingStep::Setup => {
                !self.guide.completed() && (self.guide.index() > 0 || self.entered_from_intro)
            }
        }
    }

    pub fn can_skip(&self) -> bool {
        match self.step {
            OnboardingStep::Welcome
            | OnboardingStep::Model
            | OnboardingStep::Practice
            | OnboardingStep::Assistance
            | OnboardingStep::Shortcut => true,
            OnboardingStep::Setup => !self.guide.completed(),
        }
    }

    /// Advance to the next step; after Practice this enters [`SetupGuide`].
    pub fn advance(&mut self, setup_step_count: usize) {
        match self.step {
            OnboardingStep::Welcome => self.step = OnboardingStep::Model,
            OnboardingStep::Model => self.step = OnboardingStep::Practice,
            OnboardingStep::Practice => {
                self.step = OnboardingStep::Setup;
                self.guide = SetupGuide::new(false);
            }
            OnboardingStep::Setup => {
                self.guide.advance(setup_step_count);
            }
            OnboardingStep::Assistance => self.step = OnboardingStep::Shortcut,
            OnboardingStep::Shortcut => self.exit_to_setup(),
        }
    }

    /// Enter the assistance sheet when the platform's setup step is confirmed.
    pub fn show_assistance(&mut self) {
        self.step = OnboardingStep::Assistance;
    }

    /// Skipping the download keeps Practice available offline.
    pub fn skip(&mut self) {
        match self.step {
            OnboardingStep::Model => self.step = OnboardingStep::Practice,
            OnboardingStep::Welcome | OnboardingStep::Practice => {
                self.step = OnboardingStep::Setup;
                self.guide = SetupGuide::new(false);
            }
            OnboardingStep::Setup | OnboardingStep::Assistance | OnboardingStep::Shortcut => {
                self.exit_to_setup();
            }
        }
    }

    /// Leave onboarding for the live setup status page.
    pub fn exit_to_setup(&mut self) {
        self.step = OnboardingStep::Setup;
        self.guide = SetupGuide::new(true);
        self.reopened = false;
        self.entered_from_intro = false;
    }

    /// Move to the previous step, keeping whatever the user typed in the practice field.
    pub fn back(&mut self) -> bool {
        match self.step {
            OnboardingStep::Welcome => {
                if self.reopened {
                    self.exit_to_setup();
                    true
                } else {
                    false
                }
            }
            OnboardingStep::Practice => {
                self.step = OnboardingStep::Model;
                true
            }
            OnboardingStep::Model => {
                self.step = OnboardingStep::Welcome;
                true
            }
            OnboardingStep::Assistance => {
                self.step = OnboardingStep::Setup;
                true
            }
            OnboardingStep::Shortcut => {
                self.step = OnboardingStep::Assistance;
                true
            }
            OnboardingStep::Setup => {
                if self.guide.completed() {
                    false
                } else if self.guide.index() > 0 {
                    self.guide.back();
                    true
                } else if self.entered_from_intro {
                    self.step = OnboardingStep::Practice;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn guide(&self) -> &SetupGuide {
        &self.guide
    }

    pub fn guide_mut(&mut self) -> &mut SetupGuide {
        &mut self.guide
    }

    pub fn practice(&self) -> &PracticeState {
        &self.practice
    }

    pub fn practice_mut(&mut self) -> &mut PracticeState {
        &mut self.practice
    }

    /// Compose the underlying [`SetupView`] from the wrapped [`SetupGuide`].
    pub fn compose(
        &self,
        report: &SetupReport,
        restarts: Result<Vec<AppRestart>, String>,
    ) -> SetupView {
        compose(&self.guide, report, restarts)
    }
}
