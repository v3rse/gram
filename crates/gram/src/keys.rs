//! Reading gram's keys back for Settings.

use std::path::Path;

use gram_core::Trigger;

pub const FIX_COMMAND: &str = "fix";
pub const REVIEW_COMMAND: &str = "review";
pub const REWRITE_COMMAND: &str = "rewrite";

/// The name Settings shows for a key.
pub fn trigger_name(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Fix => "Fix",
        Trigger::Review => "Review",
        Trigger::Rewrite => "Rewrite",
    }
}

/// Hyprland's name for a key that is not a letter or digit in a label such as `Super+.`.
fn key_name(key: &str) -> String {
    match key {
        "." => "PERIOD".into(),
        "," => "COMMA".into(),
        "/" => "SLASH".into(),
        ";" => "SEMICOLON".into(),
        "-" => "MINUS".into(),
        "=" => "EQUAL".into(),
        _ => key.to_uppercase(),
    }
}

/// A Hyprland Lua bind using the resolved absolute path to `gram`.
pub fn bind_line(trigger: Trigger, label: &str) -> Option<String> {
    let gram = gram_linux::default_installed_binary()?;
    bind_line_with(trigger, label, &gram)
}

/// A Hyprland Lua bind for `gram_bin`. The description lets Settings find it again.
pub fn bind_line_with(trigger: Trigger, label: &str, gram_bin: &Path) -> Option<String> {
    let keys = label
        .split('+')
        .map(|key| key_name(key.trim()))
        .collect::<Vec<_>>()
        .join(" + ");
    Some(gram_linux::lua_bind_line(&keys, trigger, gram_bin))
}
