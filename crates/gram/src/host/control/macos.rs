//! Where the macOS control socket lives, and the CLI's requests to it.
//!
//! The folder is fixed under the home folder. `$TMPDIR` can differ between the login item and
//! a terminal, and macOS cleans old files out of the per-user temporary folder.

use std::{path::PathBuf, time::Duration};

use super::{ControlError, socket::Client};
use crate::host::paths;

/// `~/Library/Application Support/gram/run`, which holds the socket and nothing of the user's.
pub fn directory() -> Option<PathBuf> {
    paths::data_home().map(|data| data.join("gram/run"))
}

fn client() -> Client {
    Client::new(directory().as_deref())
}

pub async fn wait_for_daemon(timeout: Duration) -> Result<(), ControlError> {
    client().wait_for_daemon(timeout).await
}

pub async fn fix() -> Result<(bool, String), ControlError> {
    client().fix().await
}

pub async fn review() -> Result<bool, ControlError> {
    client().review().await
}

pub async fn rewrite() -> Result<bool, ControlError> {
    client().rewrite().await
}

pub async fn open_settings() -> Result<bool, ControlError> {
    client().open_settings().await
}

pub async fn mute() -> Result<(bool, String), ControlError> {
    client().mute().await
}

pub async fn open_setup() -> Result<bool, ControlError> {
    client().open_setup().await
}

pub async fn doctor() -> Result<(bool, String), ControlError> {
    client().doctor().await
}

pub async fn quit() -> Result<bool, ControlError> {
    client().quit().await
}
