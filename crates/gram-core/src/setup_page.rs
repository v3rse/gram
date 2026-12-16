//! What the Setup page shows. The shell draws this; it does not decide it.
//!
//! First run walks one step at a time. After that the page lists every step.
//! A failed step blocks only the steps that depend on it, which [`crate::setup::run_setup`]
//! already records on the report this page displays.

use crate::setup::{SetupReport, StepReport, StepState};

/// The Rune accessibility ID of the Linux Setup field that tests the installed Fix shortcut.
pub const SETUP_SHORTCUT_PRACTICE_FIELD: &str = "setup-shortcut-practice-field";

/// The sentence in the practice field. It holds two seeded mistakes.
pub const PRACTICE_TEXT: &str = "Keep teh dog runing today.";
/// The expected sentence after gram fixes [`PRACTICE_TEXT`].
pub const PRACTICE_FIXED: &str = "Keep the dog running today.";

/// An open app that needs one restart before gram can read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRestart {
    pub name: String,
    /// Gram can read a field in this app, so the page ticks it.
    pub readable: bool,
}

/// Launcher changes a user can approve for one app from the Setup page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSetupApp {
    pub id: String,
    pub name: String,
    pub repair: bool,
    pub changes: Vec<DesktopSetupChange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopSetupChange {
    pub path: String,
    pub preview: String,
}

/// First-run progress. `completed` is the status view; until then the page shows one step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupGuide {
    completed: bool,
    index: usize,
}

impl SetupGuide {
    pub fn new(completed: bool) -> Self {
        Self {
            completed,
            index: 0,
        }
    }

    pub fn completed(&self) -> bool {
        self.completed
    }

    pub fn index(&self) -> usize {
        self.index
    }

    /// Move to the next step. The last step leaves first-run mode.
    pub fn advance(&mut self, step_count: usize) {
        if step_count == 0 || self.index + 1 >= step_count {
            self.completed = true;
            self.index = 0;
        } else {
            self.index += 1;
        }
    }

    /// Move to the previous step while in first-run mode.
    pub fn back(&mut self) {
        if !self.completed && self.index > 0 {
            self.index -= 1;
        }
    }
}

/// The Setup page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupView {
    /// First run shows [`Self::focus_index`] alone. Afterwards every step is listed.
    pub guided: bool,
    pub focus_index: usize,
    pub steps: Vec<StepReport>,
    /// Open apps that need one restart. Apps that do not need one are not here.
    pub restarts: Vec<AppRestart>,
    /// Why the open-app list could not be read. The page shows this instead of an empty list.
    pub restarts_error: Option<String>,
    pub practice: String,
    /// A check is failing, so the sidebar shows a dot and Settings opens here.
    pub attention: bool,
}

impl Default for SetupView {
    fn default() -> Self {
        Self {
            guided: false,
            focus_index: 0,
            steps: Vec::new(),
            restarts: Vec::new(),
            restarts_error: None,
            practice: PRACTICE_TEXT.into(),
            attention: false,
        }
    }
}

impl SetupView {
    pub fn opens_on_setup(&self) -> bool {
        self.attention
    }

    pub fn focused_step(&self) -> Option<&StepReport> {
        self.steps.get(self.focus_index)
    }
}

/// Welcome and Try it are guidance. They do not mean something is broken.
fn raises_attention(step: &StepReport) -> bool {
    !matches!(step.id.as_str(), "welcome" | "try-it")
        && !matches!(step.state, StepState::Ready { .. })
}

pub fn compose(
    guide: &SetupGuide,
    report: &SetupReport,
    restarts: Result<Vec<AppRestart>, String>,
) -> SetupView {
    let attention = report.steps.iter().any(raises_attention);
    let last = report.steps.len().saturating_sub(1);
    let (restarts, restarts_error) = match restarts {
        Ok(restarts) => (restarts, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    SetupView {
        guided: !guide.completed,
        focus_index: if guide.completed {
            0
        } else {
            guide.index.min(last)
        },
        steps: report.steps.clone(),
        restarts,
        restarts_error,
        practice: PRACTICE_TEXT.into(),
        attention,
    }
}
