//! Runs the adapter's setup steps. A failed step blocks only steps that depend on it.

use std::collections::{HashMap, HashSet};

use crate::platform::{PlatformAdapter, PlatformResult, SetupStatus, SetupStep};

/// `gram doctor` checks. `gram setup` applies each fix and checks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupMode {
    Check,
    Fix,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepState {
    Ready { warning: Option<String> },
    NeedsFix { guidance: String },
    Manual { guidance: String },
    Blocked { waiting_on: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepReport {
    pub id: String,
    pub title: String,
    pub needs_app_restart: bool,
    /// The fix ran in this pass and the check afterwards passed.
    pub applied_fix: bool,
    pub state: StepState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupReport {
    pub steps: Vec<StepReport>,
}

impl SetupReport {
    pub fn ok(&self) -> bool {
        self.steps
            .iter()
            .all(|step| matches!(step.state, StepState::Ready { .. }))
    }

    /// A check mark or instructions for each step.
    pub fn render(&self) -> String {
        let mut report = String::new();
        for step in &self.steps {
            report.push_str(&step.line());
            report.push('\n');
        }
        report
    }
}

impl StepReport {
    /// The text `gram doctor` prints for this step, without the trailing newline.
    pub fn line(&self) -> String {
        let mut line = match &self.state {
            StepState::Ready { warning: None } => format!("{}: ✓", self.title),
            StepState::Ready {
                warning: Some(warning),
            } => format!("{}: ✓ {}", self.title, one_line(warning)),
            StepState::NeedsFix { guidance } => format!("{}: {}", self.title, one_line(guidance)),
            StepState::Manual { guidance } => format!("{}: {guidance}", self.title),
            StepState::Blocked { waiting_on } => {
                format!("{}: waiting on {waiting_on}", self.title)
            }
        };
        if self.applied_fix && self.needs_app_restart {
            line.push_str(
                " Restart the affected apps once. If an app still has no accessibility tree, log in again.",
            );
        }
        line
    }
}

struct Outcome {
    state: StepState,
    applied_fix: bool,
}

enum Gate {
    Open,
    Waiting,
    Blocked(String),
}

/// Check every step. In [`SetupMode::Fix`], apply a fix and check that step again.
/// A step that is not ready blocks only the steps that list it in `depends_on`.
pub async fn run_setup(
    platform: &impl PlatformAdapter,
    mode: SetupMode,
) -> PlatformResult<SetupReport> {
    let steps = platform.setup_steps().await?;
    let known: HashSet<String> = steps.iter().map(|step| step.id.clone()).collect();
    let mut done: HashMap<String, Outcome> = HashMap::new();
    let mut pending = steps.clone();

    while !pending.is_empty() {
        let mut later = Vec::new();
        let mut progressed = false;
        for step in pending {
            match gate(&step, &known, &done) {
                Gate::Waiting => later.push(step),
                Gate::Blocked(waiting_on) => {
                    done.insert(
                        step.id.clone(),
                        Outcome {
                            state: StepState::Blocked { waiting_on },
                            applied_fix: false,
                        },
                    );
                    progressed = true;
                }
                Gate::Open => {
                    done.insert(step.id.clone(), run_one(platform, &step, mode).await);
                    progressed = true;
                }
            }
        }
        if !progressed {
            for step in later {
                let waiting_on = step
                    .depends_on
                    .first()
                    .cloned()
                    .unwrap_or_else(|| step.id.clone());
                done.insert(
                    step.id.clone(),
                    Outcome {
                        state: StepState::Blocked { waiting_on },
                        applied_fix: false,
                    },
                );
            }
            break;
        }
        pending = later;
    }

    let steps = steps
        .into_iter()
        .map(|step| {
            let outcome = done.remove(&step.id).unwrap_or(Outcome {
                state: StepState::Blocked {
                    waiting_on: step.id.clone(),
                },
                applied_fix: false,
            });
            StepReport {
                id: step.id,
                title: step.title,
                needs_app_restart: step.needs_app_restart,
                applied_fix: outcome.applied_fix,
                state: outcome.state,
            }
        })
        .collect();
    Ok(SetupReport { steps })
}

/// Undo every step. A failed step does not stop the others. Later `gram reset` calls this.
pub async fn reset_setup(
    platform: &impl PlatformAdapter,
) -> Result<(), crate::platform::SetupError> {
    let mut errors = Vec::new();
    for step in platform
        .setup_steps()
        .await
        .map_err(crate::platform::SetupError::from)?
    {
        if let Err(error) = platform.reset_setup(&step.id).await {
            for line in error.to_string().lines().filter(|line| !line.is_empty()) {
                let named = line.starts_with(&format!("{}:", step.id))
                    || line.starts_with(&format!("{}:", step.title))
                    || line.starts_with("login-unit:");
                errors.push(if named {
                    line.to_owned()
                } else {
                    format!("{}: {line}", step.title)
                });
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(crate::platform::SetupError::Failed(errors.join(". ")))
    }
}

fn gate(step: &SetupStep, known: &HashSet<String>, done: &HashMap<String, Outcome>) -> Gate {
    let mut waiting = false;
    for dependency in &step.depends_on {
        if !known.contains(dependency) {
            return Gate::Blocked(dependency.clone());
        }
        match done.get(dependency) {
            None => waiting = true,
            Some(outcome) if matches!(outcome.state, StepState::Ready { .. }) => {}
            Some(_) => return Gate::Blocked(dependency.clone()),
        }
    }
    if waiting { Gate::Waiting } else { Gate::Open }
}

async fn run_one(platform: &impl PlatformAdapter, step: &SetupStep, mode: SetupMode) -> Outcome {
    let status = match platform.check_setup(&step.id).await {
        Ok(status) => status,
        Err(error) => {
            return Outcome {
                state: StepState::NeedsFix {
                    guidance: error.to_string(),
                },
                applied_fix: false,
            };
        }
    };
    match status {
        SetupStatus::Ready { warning } => Outcome {
            state: StepState::Ready { warning },
            applied_fix: false,
        },
        SetupStatus::Manual { guidance } => Outcome {
            state: StepState::Manual { guidance },
            applied_fix: false,
        },
        SetupStatus::NeedsFix { guidance } if mode == SetupMode::Check => Outcome {
            state: StepState::NeedsFix { guidance },
            applied_fix: false,
        },
        SetupStatus::NeedsFix { .. } => match platform.fix_setup(&step.id).await {
            Err(error) => Outcome {
                state: StepState::NeedsFix {
                    guidance: error.to_string(),
                },
                applied_fix: false,
            },
            Ok(()) => match platform.check_setup(&step.id).await {
                Ok(SetupStatus::Ready { warning }) => Outcome {
                    state: StepState::Ready { warning },
                    applied_fix: true,
                },
                Ok(SetupStatus::Manual { guidance }) => Outcome {
                    state: StepState::Manual { guidance },
                    applied_fix: false,
                },
                Ok(SetupStatus::NeedsFix { guidance }) => Outcome {
                    state: StepState::NeedsFix { guidance },
                    applied_fix: false,
                },
                Err(error) => Outcome {
                    state: StepState::NeedsFix {
                        guidance: error.to_string(),
                    },
                    applied_fix: false,
                },
            },
        },
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
