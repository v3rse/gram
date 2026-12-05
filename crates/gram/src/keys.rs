//! gram's keys as Settings shows them.

use std::path::Path;

use gram_core::{Chord, Trigger};
use gram_shell::KeyInfo;

pub const FIX_COMMAND: &str = "fix";
pub const REVIEW_COMMAND: &str = "review";
pub const REWRITE_COMMAND: &str = "rewrite";

/// A key as the General page shows it: the bind the system reports, and the line that
/// binds the configured shortcut.
pub fn info(trigger: Trigger, configured: &Chord, live: Option<String>) -> KeyInfo {
    KeyInfo {
        trigger,
        label: live,
        bind_line: bind_line(trigger, configured),
    }
}

/// A Hyprland Lua bind using the resolved absolute path to `gram`.
pub fn bind_line(trigger: Trigger, chord: &Chord) -> Option<String> {
    let gram = gram_linux::default_installed_binary()?;
    Some(bind_line_with(trigger, chord, &gram))
}

/// A Hyprland Lua bind for `gram_bin`. The description lets Settings find it again.
pub fn bind_line_with(trigger: Trigger, chord: &Chord, gram_bin: &Path) -> String {
    gram_linux::lua_bind_line(&gram_linux::hyprland_chord(chord), trigger, gram_bin)
}
