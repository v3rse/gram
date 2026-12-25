use std::{
    ffi::OsString,
    fs::File,
    io::{self, Write},
    time::Duration,
};

use gram_core::{PlatformAdapter, reset_setup};

use super::super::reset_paths::ResetPaths;
use crate::host::{Platform, control, paths};

fn current_paths() -> Result<ResetPaths, String> {
    let home = paths::home().ok_or("Cannot find the home folder.")?;
    ResetPaths::new(&home).map_err(|error| format!("Cannot open the home folder: {error}"))
}

pub(super) fn lock_daemon() -> Result<File, String> {
    current_paths()?
        .lock()?
        .ok_or_else(|| "gram is already running".into())
}

pub(super) async fn run(args: &[OsString]) -> Result<(), String> {
    let mut yes = false;
    let mut purge = false;
    for arg in args {
        match arg.to_str() {
            Some("--yes") if !yes => yes = true,
            // macOS reset always clears local data. Accept the shared flag for scripts.
            Some("--purge") if !purge => purge = true,
            _ => return Err("Usage: gram reset [--purge] [--yes]".into()),
        }
    }
    if !super::is_app_launch() {
        return Err(
            "Run reset with gram.app/Contents/MacOS/gram so it can remove gram’s login item."
                .into(),
        );
    }
    if !yes {
        println!(
            "Stop gram and remove its login item, Accessibility permission, settings, logs and downloaded assets? [y/N]"
        );
        io::stdout().flush().map_err(|error| error.to_string())?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|error| error.to_string())?;
        if !["y", "yes"]
            .iter()
            .any(|yes| answer.trim().eq_ignore_ascii_case(yes))
        {
            return Ok(());
        }
    }

    let reset = current_paths()?;
    if reset.has_control_socket()? {
        // A reply can be lost when the daemon shuts down. Its lock and socket decide when it is safe.
        let _ = control::quit().await;
    }
    let _guard = wait_for_stop(&reset).await?;
    let platform = Platform::connect().map_err(|error| error.to_string())?;
    let mut errors = Vec::new();
    if let Err(error) = platform.set_autostart(false).await {
        errors.push(format!("Could not remove gram's login item: {error}. Remove gram in System Settings → General → Login Items."));
    }
    if let Err(error) = reset_setup(&platform).await {
        errors.push(error.to_string());
    }
    #[cfg(not(feature = "local-only"))]
    if let Err(error) = Platform::clear_keychain().await {
        errors.push(format!(
            "Could not remove gram's Keychain items: {error}. Unlock the login keychain and retry."
        ));
    }
    errors.extend(reset.remove());
    if errors.is_empty() {
        println!("Reset gram. To uninstall it, move gram.app to the Trash.");
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

async fn wait_for_stop(paths: &ResetPaths) -> Result<File, String> {
    use std::io::ErrorKind;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(guard) = paths.lock()? {
            // Older versions held only the socket lock. Never remove state while one is listening.
            if !paths.has_control_socket()? {
                return Ok(guard);
            }
            let socket = control::directory()
                .ok_or("Cannot find the control directory.")?
                .join("control.sock");
            match tokio::net::UnixStream::connect(socket).await {
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::NotFound | ErrorKind::ConnectionRefused
                    ) =>
                {
                    return Ok(guard);
                }
                _ => {}
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("gram is still running. Quit gram and run reset again.".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
