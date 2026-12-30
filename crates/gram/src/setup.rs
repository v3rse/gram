//! `gram setup` and `gram doctor` run the same steps. Doctor only checks.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use gram_core::{
    SetupMode, SetupReport,
    logline::{EventCode, Field, Level, Outcome, Step},
    run_setup,
    setup::StepState,
};
use gram_linux::{OmarchySetup, SetupAdapter, TerminalConsent};

use crate::{config, daemon_log::DaemonLog};

/// The terminal report. A failed check makes `ok` false.
pub fn present(report: &SetupReport) -> (String, bool) {
    // ADR 0001. The spec text says ~/.local/share/gram/current; the ADR wins.
    present_with_path(report, "~/.local/share/gram/versions/current")
}

/// The terminal report with an explicit install path (per-user or package-managed).
pub fn present_with_path(report: &SetupReport, install_path: &str) -> (String, bool) {
    let mut text = report.render();
    text.push_str(&format!("Install path: {install_path}\n"));
    (text, report.ok())
}

/// The text `gram doctor` prints, and whether every check passed.
pub struct CheckText {
    pub text: String,
    pub ok: bool,
}

/// Runs the same checks as [`run`] and returns the text instead of printing it.
/// A failed check is still `Ok`: the text is the doctor's report, and `ok` is false.
/// Setup questions still print, as they do for `gram setup`.
pub async fn capture(mode: SetupMode, yes: bool) -> Result<CheckText, String> {
    capture_with(mode, yes, io::stdout()).await
}

/// Doctor text for `gram report`. Questions are discarded so they are not mixed into the bundle.
///
/// This shares stdin with `report::conduct`. That is safe: Check mode asks nothing. It only
/// reads state and returns the check text. Fix mode is what would read an answer.
pub async fn capture_quiet(mode: SetupMode) -> Result<CheckText, String> {
    capture_with(mode, false, io::sink()).await
}

async fn capture_with(
    mode: SetupMode,
    yes: bool,
    output: impl io::Write + Send,
) -> Result<CheckText, String> {
    let setup =
        OmarchySetup::from_env()?.with_hotkeys(config::hotkey_source(config::default_path()));
    let install_path = setup.install_path_display();
    let adapter = SetupAdapter::with_consent(
        setup,
        TerminalConsent {
            yes,
            ask_own: false,
            input: io::stdin(),
            output,
        },
    );
    let report = run_setup(&adapter, mode)
        .await
        .map_err(|error| error.to_string())?;
    if mode == SetupMode::Fix {
        let log = DaemonLog::from_env();
        for step in &report.steps {
            let name = match step.id.as_str() {
                "accessibility" => Step::Accessibility,
                "input-method" => Step::InputMethod,
                "keys" => Step::Keys,
                _ => continue,
            };
            let (level, result) = match step.state {
                StepState::Ready { .. } => (Level::Info, Outcome::Ok),
                StepState::NeedsFix { .. } | StepState::Manual { .. } => {
                    (Level::Warn, Outcome::NeedsFix)
                }
                StepState::Blocked { .. } => (Level::Warn, Outcome::Blocked),
            };
            log.record(
                level,
                EventCode::Setup,
                &[Field::step(name), Field::result(result)],
            );
        }
    }
    let (text, ok) = present_with_path(&report, &install_path);
    Ok(CheckText { text, ok })
}

fn ask_telemetry(
    path: &Path,
    mut input: impl io::BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    use gram_core::telemetry::{DESCRIPTION, RECOMMENDATION, TITLE};
    if config::load(path).is_ok_and(|config| !config.telemetry.enabled) {
        write!(
            output,
            "{TITLE} ({RECOMMENDATION})\n{DESCRIPTION}\nShare stats? [y/N] "
        )
        .and_then(|_| output.flush())
        .map_err(|error| error.to_string())?;
        let mut answer = String::new();
        if input.read_line(&mut answer).is_ok()
            && matches!(answer.trim().to_ascii_lowercase().as_str(), "yes" | "y")
        {
            config::save(path, gram_shell::SettingsChange::Telemetry(true))
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

pub async fn run(mode: SetupMode, yes: bool) -> Result<(), String> {
    let check = capture(mode, yes).await?;
    print!("{}", check.text);
    if mode == SetupMode::Fix
        && !yes
        && let Some(path) = config::default_path()
    {
        ask_telemetry(&path, io::stdin().lock(), io::stdout())?;
    }
    if check.ok {
        Ok(())
    } else {
        Err("Some checks need a fix".into())
    }
}

/// `~/.local/share/gram/setup-complete`. Present after the user finishes first-run Setup.
pub fn complete_marker() -> Option<PathBuf> {
    crate::host::paths::data_home().map(|base| base.join("gram/setup-complete"))
}

pub fn setup_is_complete(path: &Path) -> bool {
    path.is_file()
}

pub fn mark_setup_complete(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, "complete\n")
}

#[cfg(test)]
mod tests {
    use gram_core::setup::StepReport;

    use super::*;

    #[test]
    fn stats_need_an_explicit_yes() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config.toml");
        for answer in ["", "\n", "no\n", "maybe\n", "--yes\n"] {
            let mut prompt = Vec::new();
            ask_telemetry(&path, answer.as_bytes(), &mut prompt).unwrap();
            assert!(String::from_utf8(prompt).unwrap().contains("[y/N]"));
            assert!(!path.exists());
        }
        ask_telemetry(&path, &b"yes\n"[..], Vec::new()).unwrap();
        let stats = config::load(&path).unwrap().telemetry;
        assert!(stats.enabled && stats.install_id.is_some());
    }

    #[test]
    fn doctor_prints_a_check_or_a_one_line_fix_and_fails_when_a_check_fails() {
        let report = SetupReport {
            steps: vec![
                StepReport {
                    id: "accessibility".into(),
                    title: "Accessibility".into(),
                    needs_app_restart: true,
                    applied_fix: false,
                    state: StepState::Ready { warning: None },
                },
                StepReport {
                    id: "input-method".into(),
                    title: "Input method".into(),
                    needs_app_restart: false,
                    applied_fix: false,
                    state: StepState::NeedsFix {
                        guidance: "Install the gram add-on and restart fcitx5".into(),
                    },
                },
            ],
        };
        let (text, ok) = present(&report);
        assert!(text.contains("Accessibility: ✓\n"));
        assert!(text.contains("Input method: Install the gram add-on and restart fcitx5\n"));
        assert!(text.contains("Install path: ~/.local/share/gram/versions/current\n"));
        assert!(!ok);

        let ready = SetupReport {
            steps: vec![StepReport {
                id: "keys".into(),
                title: "Keys".into(),
                needs_app_restart: false,
                applied_fix: false,
                state: StepState::Ready {
                    warning: Some("Super+. is already bound to omarchy.emojis".into()),
                },
            }],
        };
        let (text, ok) = present(&ready);
        assert_eq!(
            text,
            "Keys: ✓ Super+. is already bound to omarchy.emojis\nInstall path: ~/.local/share/gram/versions/current\n"
        );
        assert!(ok);
    }

    #[test]
    fn finishing_setup_is_a_file_the_next_open_can_see() {
        let root = std::env::temp_dir().join(format!(
            "gram-setup-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let path = root.join("gram/setup-complete");
        assert!(!setup_is_complete(&path));
        mark_setup_complete(&path).unwrap();
        assert!(setup_is_complete(&path));
        let _ = fs::remove_dir_all(&root);
    }
}
