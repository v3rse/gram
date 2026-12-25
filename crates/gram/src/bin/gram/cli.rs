//! The desktop commands: the CLI side of the control requests, and the dispatcher.

use std::{ffi::OsString, fs::File, path::Path, time::Duration};

use gram::{
    config,
    correction_assets::CorrectionAssets,
    host::{
        control::{self, ControlError},
        desktop::{self, DAEMON_UNREACHABLE, SETTINGS_START_FAILED},
    },
    keys,
};

use crate::daemon::{self, mute_message};

const DAEMON_START_WAIT: Duration = Duration::from_secs(45);

async fn open_settings() -> Result<(), String> {
    match control::open_settings().await {
        Ok(true) => return Ok(()),
        Ok(false) | Err(ControlError::NoReply) => return Err(SETTINGS_START_FAILED.into()),
        Err(ControlError::NoDaemon) => {}
    }
    start_daemon_for_settings().await?;
    match control::open_settings().await {
        Ok(true) => Ok(()),
        _ => Err(SETTINGS_START_FAILED.into()),
    }
}

async fn start_daemon_for_settings() -> Result<(), String> {
    if !desktop::start_daemon().await {
        return Err(SETTINGS_START_FAILED.into());
    }
    control::wait_for_daemon(DAEMON_START_WAIT)
        .await
        .map_err(|_| SETTINGS_START_FAILED.into())
}

/// Flips sounds. The running daemon does it, under the lock Settings saves take. With no daemon
/// running, `gram mute` does the same locked edit of config.toml itself.
async fn mute() -> Result<(), String> {
    match control::mute().await {
        Ok((true, message)) => {
            println!("{message}");
            Ok(())
        }
        Ok((false, reason)) => Err(reason),
        Err(ControlError::NoDaemon) => {
            let _guard = desktop::lock_daemon()?;
            let path = config::default_path().ok_or("Cannot find config.toml")?;
            let on = config::toggle_sounds(&path).map_err(|error| error.to_string())?;
            println!("{}", mute_message(on));
            Ok(())
        }
        // The daemon may have flipped it; flipping again here could undo that.
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_fix() -> Result<(), String> {
    match control::fix().await {
        Ok((true, summary)) => {
            println!("{summary}");
            Ok(())
        }
        Ok((false, reason)) => Err(reason),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_review() -> Result<(), String> {
    match control::review().await {
        Ok(true) => Ok(()),
        Ok(false) => Err("Review failed".into()),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

async fn trigger_rewrite() -> Result<(), String> {
    match control::rewrite().await {
        Ok(true) => Ok(()),
        Ok(false) => Err("Rewrite failed".into()),
        Err(_) => Err(DAEMON_UNREACHABLE.into()),
    }
}

/// Runs a desktop command. A command that this desktop does not support yet fails here, before
/// the shell starts or user data is read.
pub async fn run(args: &[OsString], daemon_lock: &mut Option<File>) -> Result<(), String> {
    desktop::supported(args)?;
    match args {
        [command] if command == "daemon" => run_daemon(false, daemon_lock).await,
        [] if desktop::is_app_launch() => match control::open_setup().await {
            Ok(true) => Ok(()),
            Err(ControlError::NoDaemon) => run_daemon(true, daemon_lock).await,
            _ => Err(SETTINGS_START_FAILED.into()),
        },
        [command, kind] if command == "trigger" && kind == keys::FIX_COMMAND => trigger_fix().await,
        [command, kind] if command == "trigger" && kind == keys::REVIEW_COMMAND => {
            trigger_review().await
        }
        [command, kind] if command == "trigger" && kind == keys::REWRITE_COMMAND => {
            trigger_rewrite().await
        }
        [command] if command == "settings" => open_settings().await,
        [command] if command == "mute" => mute().await,
        [command, weights] if command == "install-correction-assets" => {
            CorrectionAssets::for_installation()
                .and_then(|assets| assets.install(Path::new(weights)))
        }
        args => desktop::run_command(args).await.unwrap_or_else(|| Err(
            "Usage: gram daemon | gram trigger fix | gram trigger review | gram trigger rewrite | gram settings | gram mute | gram setup [--yes] | gram doctor | gram report | gram version | gram build-info | gram target | gram verify-signature <message> <signature> | gram reset [--purge] [--yes] | gram licenses | gram install-correction-assets <int8-model>"
                .into(),
        )),
    }
}

async fn run_daemon(open_setup: bool, lock: &mut Option<File>) -> Result<(), String> {
    *lock = desktop::lock_daemon()?;
    daemon::run(open_setup).await
}
