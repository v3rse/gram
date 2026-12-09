//! Launch at login is the `gram.service` systemd user unit.

use std::{path::Path, process::Command};

use gram_core::platform::{PlatformError, PlatformResult};

const UNIT: &str = "gram.service";

pub fn systemctl_program() -> std::path::PathBuf {
    std::env::var_os("GRAM_SYSTEMCTL")
        .map(std::path::PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::PathBuf::from("systemctl"))
}

/// Whether the user unit is enabled. A missing unit is off, not an error.
pub fn user_unit_enabled(systemctl: &Path) -> PlatformResult<bool> {
    let output = run(systemctl, &["--user", "is-enabled", UNIT])?;
    Ok(output.status.success())
}

/// Enable or disable the user unit. Does not start or stop a running daemon.
pub fn set_user_unit(systemctl: &Path, enabled: bool) -> PlatformResult<()> {
    run_unit(systemctl, if enabled { "enable" } else { "disable" })
}

/// Start the user unit for this session without changing launch at login.
pub fn start_user_unit(systemctl: &Path) -> PlatformResult<()> {
    run_unit(systemctl, "start")
}

fn run_unit(systemctl: &Path, action: &str) -> PlatformResult<()> {
    let output = run(systemctl, &["--user", action, UNIT])?;
    if output.status.success() {
        Ok(())
    } else {
        Err(PlatformError::Unavailable)
    }
}

fn run(systemctl: &Path, args: &[&str]) -> PlatformResult<std::process::Output> {
    Command::new(systemctl)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|_| PlatformError::Unavailable)
}
