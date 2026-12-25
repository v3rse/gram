//! `gram reset` undoes setup. `--purge` also removes settings and models.
//!
//! File edits go through [`OmarchySetup`] and a terminal consent, as `gram setup` does.
//! `--yes` applies each shown change without asking, for scripts.

use std::{io, path::Path};

use gram_core::reset_setup;
use gram_linux::{
    ChangeKind, Consent, OmarchySetup, PlannedChange, SetupAdapter, TerminalConsent,
    purge_kept_data,
};
use gram_shell::SettingsChange;

use crate::config;

/// Run every setup step's reset and restore the default shortcuts, then optionally purge
/// what setup keeps.
pub async fn run(yes: bool, purge: bool) -> Result<(), String> {
    let setup = OmarchySetup::from_env()?;
    let config = setup.config_home().to_path_buf();
    let data = setup.data_home().to_path_buf();
    let adapter = SetupAdapter::with_consent(setup, consent(yes));
    let mut errors = Vec::new();
    if let Err(error) = reset_setup(&adapter).await {
        errors.push(error.to_string());
    }
    if let Err(error) = restore_hotkeys(&config.join("gram/config.toml"), &mut consent(yes)) {
        errors.push(error);
    }
    if purge {
        #[cfg(feature = "local-only")]
        let bus = None;
        #[cfg(not(feature = "local-only"))]
        let bus = match zbus::Connection::session().await {
            Ok(bus) => Some(bus),
            Err(error) => {
                errors.push(format!(
                    "Cannot reach the session bus, so keyring items were not removed: {error}"
                ));
                None
            }
        };
        if let Err(error) = purge_kept_data(&config, &data, bus.as_ref(), &mut consent(yes)).await {
            errors.push(error);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// Drop the user's `[hotkeys]` from `config.toml`, so the default shortcuts return.
/// Every other setting stays. A declined change leaves them.
pub fn restore_hotkeys(path: &Path, consent: &mut impl Consent) -> Result<(), String> {
    if !config::has_custom_hotkeys(path)
        || !consent.approve(PlannedChange {
            path: Some(path.to_owned()),
            preview: "Remove [hotkeys] so gram's default shortcuts return. Other settings stay."
                .into(),
            kind: ChangeKind::User,
        })
    {
        return Ok(());
    }
    config::save(path, SettingsChange::ResetHotkeys)
        .map_err(|error| format!("Cannot restore the default shortcuts: {error}"))
}

fn consent(yes: bool) -> TerminalConsent<io::Stdin, io::Stdout> {
    TerminalConsent {
        yes,
        ask_own: true,
        input: io::stdin(),
        output: io::stdout(),
    }
}

/// `gram reset` followed by `--purge` and `--yes` in either order, each at most once.
pub fn flags(args: &[std::ffi::OsString]) -> Result<(bool, bool), String> {
    let mut yes = false;
    let mut purge = false;
    for arg in args {
        match arg.to_str() {
            Some("--yes") if !yes => yes = true,
            Some("--purge") if !purge => purge = true,
            _ => {
                return Err(
                    "Usage: gram reset [--purge] [--yes]. --purge also removes settings and models."
                        .into(),
                );
            }
        }
    }
    Ok((yes, purge))
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, fs};

    use super::*;

    #[test]
    fn flags_accept_purge_and_yes_in_either_order_and_reject_anything_else() {
        assert_eq!(flags(&[]).unwrap(), (false, false));
        assert_eq!(
            flags(&[OsString::from("--yes"), OsString::from("--purge")]).unwrap(),
            (true, true)
        );
        assert_eq!(flags(&[OsString::from("--purge")]).unwrap(), (false, true));
        assert!(flags(&[OsString::from("--force")]).is_err());
        assert!(flags(&[OsString::from("--yes"), OsString::from("--yes")]).is_err());
    }

    fn config_with(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn an_approved_restore_removes_only_the_hotkeys_table() {
        let (_dir, path) =
            config_with("# keep me\n[general]\nsounds = false\n[hotkeys]\nfix = \"Super+Alt+f\"\n");
        let mut asked = 0;
        let mut approve = |_: PlannedChange| {
            asked += 1;
            true
        };

        restore_hotkeys(&path, &mut approve).unwrap();

        assert_eq!(asked, 1);
        let written = fs::read_to_string(&path).unwrap();
        assert!(!written.contains("hotkeys"), "{written}");
        assert!(written.contains("# keep me"), "{written}");
        assert!(written.contains("sounds = false"), "{written}");
    }

    #[test]
    fn an_approved_restore_removes_invalid_hotkeys_too() {
        let (_dir, path) = config_with("[hotkeys]\nfix = \"Ctrl+C\"\n");

        restore_hotkeys(&path, &mut |_: PlannedChange| true).unwrap();

        assert!(!fs::read_to_string(&path).unwrap().contains("hotkeys"));
    }

    #[test]
    fn a_declined_restore_leaves_the_file() {
        let text = "[hotkeys]\nfix = \"Super+Alt+f\"\n";
        let (_dir, path) = config_with(text);

        restore_hotkeys(&path, &mut |_: PlannedChange| false).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn no_hotkeys_table_asks_nothing() {
        let text = "[general]\nsounds = false\n";
        let (_dir, path) = config_with(text);

        restore_hotkeys(&path, &mut |_: PlannedChange| -> bool {
            panic!("nothing to restore, so nothing to ask")
        })
        .unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn no_file_asks_nothing_and_makes_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gram").join("config.toml");

        restore_hotkeys(&path, &mut |_: PlannedChange| -> bool {
            panic!("no file, so nothing to ask")
        })
        .unwrap();

        assert!(!path.exists());
    }
}
