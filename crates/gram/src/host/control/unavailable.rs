//! The CLI side on macOS until the private control socket lands (#57). The CLI never gets
//! here: [`crate::host::desktop::supported`] stops desktop commands first.

use std::time::Duration;

use super::ControlError;

pub async fn wait_for_daemon(_timeout: Duration) -> Result<(), ControlError> {
    Err(ControlError::NoDaemon)
}

pub async fn fix() -> Result<(bool, String), ControlError> {
    Err(ControlError::NoDaemon)
}

pub async fn review() -> Result<bool, ControlError> {
    Err(ControlError::NoDaemon)
}

pub async fn rewrite() -> Result<bool, ControlError> {
    Err(ControlError::NoDaemon)
}

pub async fn open_settings() -> Result<bool, ControlError> {
    Err(ControlError::NoDaemon)
}

pub async fn mute() -> Result<(bool, String), ControlError> {
    Err(ControlError::NoDaemon)
}
