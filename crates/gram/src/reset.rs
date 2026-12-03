//! `gram reset` undoes setup. `--purge` also removes settings, keys and models.
//!
//! File edits go through [`OmarchySetup`] and a terminal consent, as `gram setup` does.
//! `--yes` applies each shown change without asking, for scripts.

use std::io;

use gram_core::reset_setup;
use gram_linux::{OmarchySetup, SetupAdapter, TerminalConsent, purge_kept_data};

/// Run every setup step's reset, then optionally purge what setup keeps.
pub async fn run(yes: bool, purge: bool) -> Result<(), String> {
    let setup = OmarchySetup::from_env()?;
    let config = setup.config_home().to_path_buf();
    let data = setup.data_home().to_path_buf();
    let adapter = SetupAdapter::with_consent(setup, consent(yes));
    let mut errors = Vec::new();
    if let Err(error) = reset_setup(&adapter).await {
        errors.push(error.to_string());
    }
    if purge {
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
                    "Usage: gram reset [--purge] [--yes]. --purge also removes settings, keys and models."
                        .into(),
                );
            }
        }
    }
    Ok((yes, purge))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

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
}
