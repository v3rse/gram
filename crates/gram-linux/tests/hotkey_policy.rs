//! The Linux shortcut rules: defaults and reserved chords.

#![cfg(target_os = "linux")]

use gram_core::{Chord, ChordError, HotkeyPolicy, Trigger};
use gram_linux::{HYPRLAND_HOTKEYS, PORTAL_HOTKEYS, hotkey_policy};

const BOTH: [HotkeyPolicy; 2] = [HYPRLAND_HOTKEYS, PORTAL_HOTKEYS];

fn check(policy: HotkeyPolicy, text: &str) -> Result<(), ChordError> {
    policy.check(&Chord::parse(text).unwrap())
}

#[test]
fn each_backend_has_valid_distinct_defaults() {
    for policy in BOTH {
        assert_eq!(policy.validate(&policy.defaults()), Ok(()), "{policy:?}");
    }
}

#[test]
fn hyprland_keeps_super_period_and_the_portal_avoids_the_emoji_picker() {
    let labels = |policy: HotkeyPolicy| {
        let keys = policy.defaults();
        Trigger::ALL.map(|trigger| keys.get(trigger).to_string())
    };
    assert_eq!(hotkey_policy(), HYPRLAND_HOTKEYS);
    assert_eq!(
        labels(HYPRLAND_HOTKEYS),
        ["Super+.", "Super+Shift+.", "Super+Alt+."]
    );
    assert_eq!(
        labels(PORTAL_HOTKEYS),
        ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"]
    );
}

#[test]
fn shortcuts_apps_and_the_system_rely_on_are_reserved() {
    for text in [
        "Super+Escape",
        "Escape",
        "Ctrl+C",
        "Ctrl+V",
        "Ctrl+X",
        "Ctrl+Z",
        "Ctrl+Shift+Z",
        "Ctrl+A",
        "Ctrl+Y",
        "Ctrl+S",
        "Ctrl+W",
        "Ctrl+Q",
        "Alt+Tab",
        "Super+Tab",
        "Ctrl+Tab",
        "Ctrl+Shift+Tab",
        "F1",
        "F5",
        "F12",
        "Alt+F4",
        "Ctrl+Alt+Delete",
        "Ctrl+Alt+F2",
    ] {
        for policy in BOTH {
            assert!(
                matches!(check(policy, text), Err(ChordError::Reserved(_))),
                "{text} on {policy:?}"
            );
        }
    }
    for text in [
        "F13",
        "Shift+F12",
        "Super+F9",
        "Super+C",
        "Ctrl+Alt+C",
        "Ctrl+Shift+S",
    ] {
        for policy in BOTH {
            assert_eq!(check(policy, text), Ok(()), "{text} on {policy:?}");
        }
    }
}
