//! `gram setup` and `gram doctor` run the same steps. Doctor only checks.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gram_core::{
    SetupMode, SetupReport,
    logline::{EventCode, Field, Level, Outcome, Step},
    run_setup,
    setup::StepState,
};
use gram_linux::{CorrectionAssetHandler, OmarchySetup, SetupAdapter, TerminalConsent};

use crate::{
    config,
    correction_assets::{AssetStamp, CorrectionAssets},
    daemon_log::DaemonLog,
};

/// Verifies installed Correction assets and reuses the result while their files are unchanged.
pub struct AssetsStep {
    files: Result<CorrectionAssets, String>,
    verified: Mutex<Option<Verification>>,
}

struct Verification {
    stamp: AssetStamp,
    result: Result<(), String>,
}

impl AssetsStep {
    fn new() -> Self {
        Self {
            files: CorrectionAssets::for_installation(),
            verified: Mutex::new(None),
        }
    }

    pub fn check_only() -> Arc<Self> {
        Arc::new(Self::new())
    }

    pub fn with_reload(
        available: impl Fn() -> bool + Send + Sync + 'static,
        reload: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) -> Arc<dyn CorrectionAssetHandler> {
        Arc::new(ReloadAssets {
            disk: Self::new(),
            available,
            reload,
        })
    }
}

impl CorrectionAssetHandler for AssetsStep {
    fn verify(&self) -> Result<(), String> {
        let files = self.files.as_ref().map_err(Clone::clone)?;
        let mut verified = self.verified.lock().unwrap();
        let stamp = files.stamp();
        if let Some(previous) = verified.as_ref()
            && previous.stamp == stamp
        {
            return previous.result.clone();
        }
        let result = files.verify();
        *verified = (stamp == files.stamp()).then(|| Verification {
            stamp,
            result: result.clone(),
        });
        result
    }

    fn repair(&self) -> Result<(), String> {
        // Explicit repair always checks the contents again.
        *self.verified.lock().unwrap() = None;
        self.files.as_ref().map_err(Clone::clone)?.repair()
    }
}

struct ReloadAssets<Disk, Available, Reload> {
    disk: Disk,
    available: Available,
    reload: Reload,
}

impl<Disk, Available, Reload> ReloadAssets<Disk, Available, Reload>
where
    Available: Fn() -> bool,
{
    fn check_loaded(&self) -> Result<(), String> {
        if (self.available)() {
            Ok(())
        } else {
            Err("Reload the Correction engine to use the installed assets.".into())
        }
    }
}

impl<Disk, Available, Reload> CorrectionAssetHandler for ReloadAssets<Disk, Available, Reload>
where
    Disk: CorrectionAssetHandler,
    Available: Fn() -> bool + Send + Sync,
    Reload: Fn() -> Result<(), String> + Send + Sync,
{
    fn verify(&self) -> Result<(), String> {
        self.disk.verify()?;
        self.check_loaded()
    }

    fn repair(&self) -> Result<(), String> {
        self.disk.repair()?;
        if !(self.available)() {
            (self.reload)()?;
        }
        self.check_loaded()
    }
}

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
    let setup = OmarchySetup::from_env()?
        .with_assets(AssetsStep::check_only())
        .with_hotkeys(config::hotkey_source(config::default_path()));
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
                "correction-assets" => Step::CorrectionAssets,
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

pub async fn run(mode: SetupMode, yes: bool) -> Result<(), String> {
    let check = capture(mode, yes).await?;
    print!("{}", check.text);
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
    fn repair_reloads_a_degraded_engine_when_the_files_already_verify() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct ExistingAssets(PathBuf);
        impl CorrectionAssetHandler for ExistingAssets {
            fn verify(&self) -> Result<(), String> {
                if fs::read(&self.0).is_ok_and(|bytes| bytes == b"verified model") {
                    Ok(())
                } else {
                    Err("Model is missing or corrupt".into())
                }
            }

            fn repair(&self) -> Result<(), String> {
                self.verify()
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("model");
        let available = AtomicBool::new(false);
        let load_ok = AtomicBool::new(false);
        let assets = ReloadAssets {
            disk: ExistingAssets(model.clone()),
            available: || available.load(Ordering::Relaxed),
            reload: || {
                if load_ok.load(Ordering::Relaxed) {
                    available.store(true, Ordering::Relaxed);
                    Ok(())
                } else {
                    Err("Cannot load the Correction engine".into())
                }
            },
        };

        assert_eq!(assets.verify().unwrap_err(), "Model is missing or corrupt");
        // A separate CLI repair restores the files while the daemon stays degraded.
        fs::write(model, b"verified model").unwrap();
        assert_eq!(
            assets.verify().unwrap_err(),
            "Reload the Correction engine to use the installed assets."
        );
        assert_eq!(
            assets.repair().unwrap_err(),
            "Cannot load the Correction engine"
        );
        assert!(assets.verify().is_err());

        load_ok.store(true, Ordering::Relaxed);
        assets.repair().unwrap();
        assets.verify().unwrap();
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
                StepReport {
                    id: "correction-assets".into(),
                    title: "Correction assets".into(),
                    needs_app_restart: false,
                    applied_fix: false,
                    state: StepState::NeedsFix {
                        guidance: "SHA-256 mismatch for model.onnx".into(),
                    },
                },
            ],
        };
        let (text, ok) = present(&report);
        assert!(text.contains("Accessibility: ✓\n"));
        assert!(text.contains("Input method: Install the gram add-on and restart fcitx5\n"));
        assert!(text.contains("Correction assets: SHA-256 mismatch for model.onnx\n"));
        assert!(text.contains("Install path: ~/.local/share/gram/versions/current\n"));
        assert!(!ok);

        let ready = SetupReport {
            steps: vec![
                StepReport {
                    id: "keys".into(),
                    title: "Keys".into(),
                    needs_app_restart: false,
                    applied_fix: false,
                    state: StepState::Ready {
                        warning: Some("Super+. is already bound to omarchy.emojis".into()),
                    },
                },
                StepReport {
                    id: "correction-assets".into(),
                    title: "Correction assets".into(),
                    needs_app_restart: false,
                    applied_fix: false,
                    state: StepState::Ready { warning: None },
                },
            ],
        };
        let (text, ok) = present(&ready);
        assert_eq!(
            text,
            "Keys: ✓ Super+. is already bound to omarchy.emojis\nCorrection assets: ✓\nInstall path: ~/.local/share/gram/versions/current\n"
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
