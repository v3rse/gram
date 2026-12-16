//! Accessibility is the macOS permission gram needs for a first Fix.

use gram_core::platform::SetupStatus;

#[cfg(target_os = "macos")]
pub const ACCESSIBILITY: &str = "mac-accessibility";

fn accessibility_status(trusted: bool) -> SetupStatus {
    if trusted {
        SetupStatus::Ready { warning: None }
    } else {
        SetupStatus::NeedsFix {
            guidance: "gram needs Accessibility to read and fix text in other apps. Turn on gram in System Settings → Privacy & Security → Accessibility. Then return to gram. If gram is missing, add gram.app with +. If access stays off after you turn it on, quit and reopen gram.".into(),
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
            "Could not open Accessibility settings. Try again, or open System Settings → Privacy & Security → Accessibility. Turn on gram or add gram.app with + if it is missing.".into(),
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
        Err(gram_core::platform::SetupError::Failed(
            "Could not clear gram's permission. Remove gram in System Settings → Privacy & Security → Accessibility.".into(),
        ))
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
        assert!(guidance.contains("System Settings"));
        assert!(!guidance.contains("Input Monitoring"));
    }
}
