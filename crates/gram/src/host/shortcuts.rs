//! How the desktop binds gram's shortcuts, as Settings shows it.

#[cfg(target_os = "linux")]
use std::path::Path;

use gram_core::{Chord, Trigger};
use gram_shell::Shell;

use super::Platform;

/// Register app-owned shortcuts at daemon startup. The return value tells Settings
/// to refresh the live rows after registration.
#[cfg(target_os = "macos")]
pub async fn bind(
    platform: &Platform,
    shell: &Shell,
    fire: impl Fn(Trigger) + Send + Sync + 'static,
) -> bool {
    use futures::channel::oneshot;

    // A bad file must never make gram claim the defaults behind the user's back.
    let Ok(hotkeys) = crate::config::hotkey_source(crate::config::default_path())() else {
        return false;
    };
    let (registered, labels) = oneshot::channel();
    shell.register_shortcuts(
        hotkeys,
        crate::config::hotkey_policy(),
        fire,
        move |result| {
            let _ = registered.send(result);
        },
    );
    let Ok(labels) = labels.await else {
        return false;
    };
    platform.set_registered_shortcuts(labels);
    true
}

/// Hyprland owns the registrations on Linux.
#[cfg(target_os = "linux")]
pub async fn bind(
    _platform: &Platform,
    _shell: &Shell,
    _fire: impl Fn(Trigger) + Send + Sync + 'static,
) -> bool {
    false
}

/// A Hyprland Lua bind using the resolved absolute path to `gram`.
#[cfg(target_os = "linux")]
pub fn bind_line(trigger: Trigger, chord: &Chord) -> Option<String> {
    let gram = gram_linux::default_installed_binary()?;
    Some(bind_line_with(trigger, chord, &gram))
}

/// A Hyprland Lua bind for `gram_bin`. The description lets Settings find it again.
#[cfg(target_os = "linux")]
pub fn bind_line_with(trigger: Trigger, chord: &Chord, gram_bin: &Path) -> String {
    gram_linux::lua_bind_line(&gram_linux::hyprland_chord(chord), trigger, gram_bin)
}

/// macOS registers shortcuts itself, so there is no line for the user to copy.
#[cfg(target_os = "macos")]
pub fn bind_line(_trigger: Trigger, _chord: &Chord) -> Option<String> {
    None
}
