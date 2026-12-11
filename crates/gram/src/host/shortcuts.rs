//! How the desktop binds gram's shortcuts, as Settings shows it.

#[cfg(target_os = "linux")]
use std::path::Path;

use gram_core::{Chord, Trigger};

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
