//! What Linux desktops bind until the user chooses, and the chords gram refuses there.

use gram_core::{Chord, HotkeyPolicy};

/// Binds in Hyprland's own config. Hyprland leaves `Super+.` free.
pub const HYPRLAND_HOTKEYS: HotkeyPolicy = HotkeyPolicy {
    backend: "hyprland",
    default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
    previous_default_chords: None,
    reserved,
};

/// The XDG GlobalShortcuts portal (GNOME, KDE), for the backend that will use it. Those
/// desktops open the emoji picker on `Super+.`, so the defaults start on `Ctrl+Alt`.
pub const PORTAL_HOTKEYS: HotkeyPolicy = HotkeyPolicy {
    backend: "xdg-portal",
    default_chords: ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"],
    previous_default_chords: None,
    reserved,
};

/// The rules of the shortcut backend gram uses on Linux today.
pub fn hotkey_policy() -> HotkeyPolicy {
    HYPRLAND_HOTKEYS
}

/// Chords Linux apps and the system rely on.
fn reserved(chord: &Chord) -> Option<&'static str> {
    let key = chord.key();
    let (super_key, ctrl, alt, shift) =
        (chord.super_key(), chord.ctrl(), chord.alt(), chord.shift());
    let low_function_key = chord.function_number().is_some_and(|number| number <= 12);
    if key == "Escape" {
        return Some("cancelling");
    }
    if key == "Tab" && (alt || super_key) {
        return Some("switching windows");
    }
    if key == "Tab" && ctrl {
        return Some("switching tabs");
    }
    if low_function_key && !(super_key || ctrl || alt || shift) {
        return Some("apps' own function keys");
    }
    if key == "F4" && alt && !ctrl && !super_key {
        return Some("closing windows");
    }
    if ctrl && alt {
        if key == "Delete" {
            return Some("the system");
        }
        if low_function_key {
            return Some("switching consoles");
        }
    }
    if !ctrl || super_key || alt {
        return None;
    }
    if matches!(key, "A" | "C" | "V" | "X" | "Y" | "Z") {
        return Some("editing text");
    }
    (!shift && matches!(key, "S" | "W" | "Q")).then_some("saving, closing and quitting")
}
