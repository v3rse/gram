//! How the desktop binds gram's shortcuts, as Settings shows it.

#[cfg(target_os = "linux")]
use std::path::Path;

use std::sync::Arc;

use futures::channel::mpsc;
use gram_core::{Chord, Trigger};
use gram_shell::Shell;

use super::Platform;

/// Notify Settings after startup registration and each keyboard layout change.
/// Each wake reads the latest snapshot, so one pending wake is enough.
#[cfg(target_os = "macos")]
pub fn bind(
    platform: &Arc<Platform>,
    shell: &Shell,
    fire: impl Fn(Trigger) + Send + Sync + 'static,
) -> mpsc::Receiver<()> {
    let (mut changed, changes) = mpsc::channel(0);
    // A bad file must never make gram claim the defaults behind the user's back.
    let Ok(hotkeys) = crate::config::hotkey_source(crate::config::default_path())() else {
        return changes;
    };
    let platform = Arc::downgrade(platform);
    shell.register_shortcuts(
        hotkeys,
        crate::config::hotkey_policy(),
        fire,
        move |labels| {
            if let Some(platform) = platform.upgrade() {
                platform.set_registered_shortcuts(labels);
                let _ = changed.try_send(());
            }
        },
    );
    changes
}

/// Hyprland owns the registrations on Linux.
#[cfg(target_os = "linux")]
pub fn bind(
    _platform: &Arc<Platform>,
    _shell: &Shell,
    _fire: impl Fn(Trigger) + Send + Sync + 'static,
) -> mpsc::Receiver<()> {
    mpsc::channel(0).1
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
