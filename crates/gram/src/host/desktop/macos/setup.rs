use std::sync::{Arc, Mutex};

use futures::{
    StreamExt,
    channel::{mpsc, oneshot},
};
use gram_core::{
    PlatformAdapter, SetupGuide, SetupMode, SetupReport, StepReport, compose, run_setup,
    setup::StepState,
};
use gram_shell::{SettingsInfo, SetupAction, Shell};

use crate::{config, host::Platform};

enum Request {
    Action(SetupAction),
    Refresh(oneshot::Sender<()>),
}

pub struct SetupPage(mpsc::UnboundedSender<Request>);

impl SetupPage {
    pub(super) fn start(
        shell: &Shell,
        view: Arc<Mutex<SettingsInfo>>,
        platform: Arc<Platform>,
    ) -> Self {
        let (sender, mut inbox) = mpsc::unbounded();
        let actions = sender.clone();
        shell.on_setup(Arc::new(move |action| {
            let _ = actions.unbounded_send(Request::Action(action));
        }));

        tokio::spawn(async move {
            let mut visible = false;
            let mut permission_error = None;
            let mut checks = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                let ready = tokio::select! {
                    request = inbox.next() => match request {
                        None => break,
                        Some(Request::Refresh(done)) => Some(done),
                        Some(Request::Action(SetupAction::Visible(open))) => {
                            visible = open;
                            if !open {
                                continue;
                            }
                            None
                        }
                        Some(Request::Action(SetupAction::Fix(id))) if id == gram_macos::ACCESSIBILITY => {
                            if !Platform::is_process_trusted() {
                                permission_error = platform.fix_setup(&id).await.err().map(|error| error.to_string());
                            }
                            None
                        }
                        Some(Request::Action(_)) => continue,
                    },
                    // The user can change or revoke permission while Settings is open.
                    _ = checks.tick(), if visible => None,
                };
                if let Ok(mut report) = run_setup(&platform, SetupMode::Check).await {
                    if report.ok() {
                        permission_error = None;
                    } else if let Some(error) = &permission_error {
                        report.steps[0].state = StepState::NeedsFix {
                            guidance: error.clone(),
                        };
                    }
                    let [fix, _, _] = platform.registered_shortcuts();
                    // In-window Practice needs neither Accessibility nor a downloaded model.
                    report.steps.push(step(
                        gram_shell::MAC_TRY_IT,
                        "Try a Fix",
                        if fix.is_some() {
                            StepState::Ready { warning: None }
                        } else {
                            StepState::Manual {
                                guidance: "Free the Fix shortcut in macOS or change it in Settings → General, then reopen gram.".into(),
                            }
                        },
                    ));
                    let mut info = view.lock().unwrap();
                    let next = compose(&SetupGuide::new(true), &report, Ok(Vec::new()));
                    if info.setup != next {
                        info.setup = next;
                        Shell::publish_settings(info.clone());
                    }
                }
                if let Some(done) = ready {
                    let _ = done.send(());
                }
            }
        });
        Self(sender)
    }

    pub async fn prepare_open(&self) {
        let (done, ready) = oneshot::channel();
        if self.0.unbounded_send(Request::Refresh(done)).is_ok() {
            let _ = ready.await;
        }
    }
}

fn step(id: &str, title: &str, state: StepState) -> StepReport {
    StepReport {
        id: id.into(),
        title: title.into(),
        needs_app_restart: false,
        applied_fix: false,
        state,
    }
}

/// This can also run inside the bundle process, where the Accessibility result reflects Finder.
pub(super) async fn doctor() -> Result<SetupReport, String> {
    let platform = Platform::connect().map_err(|error| error.to_string())?;
    let mut report = run_setup(&platform, SetupMode::Check)
        .await
        .map_err(|error| error.to_string())?;
    if config::default_path().is_some_and(|path| config::load_snapshot(&path).is_err()) {
        report.steps.push(step(
            "config",
            "Settings",
            StepState::Manual {
                guidance: "Check the error shown in Settings before sharing a report.".into(),
            },
        ));
    }
    let login = if Platform::is_gram_bundle() {
        platform.autostart_enabled().await.map(Some)
    } else {
        Ok(None)
    };
    report.steps.push(step(
        "login",
        "Launch at login",
        match login {
            Ok(Some(enabled)) => StepState::Ready {
                warning: Some(
                    if enabled {
                        "Enabled"
                    } else {
                        "Off or awaiting macOS approval"
                    }
                    .into(),
                ),
            },
            Ok(None) => StepState::Ready {
                warning: Some("Check from gram.app.".into()),
            },
            Err(_) => StepState::Manual {
                guidance: "Could not check the login item.".into(),
            },
        },
    ));
    Ok(report)
}
