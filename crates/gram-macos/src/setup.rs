//! Accessibility is the macOS permission gram needs for a first Fix.

use gram_core::platform::SetupStatus;

mod guidance;

#[cfg(target_os = "macos")]
pub const ACCESSIBILITY: &str = "mac-accessibility";

const RESET_FAILED: &str = "Could not clear gram's permission. In System Settings → Privacy & Security, \
    remove gram from Accessibility (macOS 14–26) or System & App Protection Override (macOS 27+).";

fn accessibility_status(trusted: bool) -> SetupStatus {
    if trusted {
        SetupStatus::Ready { warning: None }
    } else {
        SetupStatus::NeedsFix {
            guidance: guidance::access_off(),
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn check_accessibility() -> SetupStatus {
    accessibility_status(crate::MacPlatform::is_process_trusted())
}

#[cfg(target_os = "macos")]
pub(crate) fn open_accessibility_settings() -> Result<(), gram_core::platform::SetupError> {
    use std::process::{Command, Stdio};

    let result = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if result.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err(gram_core::platform::SetupError::Failed(
            guidance::open_failed(),
        ))
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn reset_accessibility() -> Result<(), gram_core::platform::SetupError> {
    use std::process::{Command, Stdio};

    let result = Command::new("/usr/bin/tccutil")
        .args(["reset", "Accessibility", crate::BUNDLE_ID])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if result.is_ok_and(|status| status.success()) {
        Ok(())
    } else {
        Err(gram_core::platform::SetupError::failed(RESET_FAILED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_current_accessibility_grant_is_ready() {
        assert_eq!(
            accessibility_status(true),
            SetupStatus::Ready { warning: None }
        );
        let SetupStatus::NeedsFix { guidance } = accessibility_status(false) else {
            panic!("a missing grant must offer setup");
        };
        assert!(guidance.contains("quit and reopen gram"));
        for message in [guidance, guidance::open_failed()] {
            assert!(message.contains("System Settings → Privacy & Security"));
            assert!(message.contains("macOS 14–26, turn on gram in Accessibility"));
            assert!(message.contains("add gram.app with +"));
            assert!(message.contains("macOS 27+, open System & App Protection Override"));
            assert!(message.contains("Choose Apps"));
            assert!(message.contains("Always"));
            assert!(message.contains("Override System Protections gives gram control of all apps"));
            assert!(!message.contains("Input Monitoring"));
        }
    }

    #[test]
    fn reset_failure_points_to_both_panes_without_asking_for_access() {
        assert!(RESET_FAILED.contains("remove gram from Accessibility"));
        assert!(RESET_FAILED.contains("System & App Protection Override"));
        assert!(!RESET_FAILED.contains("Choose Apps"));
    }
}
