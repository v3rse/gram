//! The open windows the Privacy page offers for the Blocklist.

use gram_core::{PlatformAdapter, app_ids_match, friendly_app_name};
use gram_shell::OpenApp;

/// The apps with an open window, each once, named for people and sorted by name. Reads window
/// metadata through the platform adapter, never text, and only when the user asks.
pub async fn list_open_apps(platform: &impl PlatformAdapter) -> Result<Vec<OpenApp>, String> {
    let apps = platform
        .open_apps()
        .await
        .map_err(|_| String::from("Cannot list your open windows."))?;
    let mut listed: Vec<OpenApp> = Vec::new();
    for app in apps {
        if !listed.iter().any(|known| app_ids_match(&known.id, &app.id)) {
            listed.push(OpenApp {
                name: friendly_app_name(&app.name),
                id: app.id,
            });
        }
    }
    listed.sort_by_key(|app| (app.name.to_lowercase(), app.id.clone()));
    Ok(listed)
}
