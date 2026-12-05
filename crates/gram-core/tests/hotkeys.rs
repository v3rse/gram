use gram_core::{Chord, ChordError, HotkeyPlatform, Hotkeys, HotkeysError, Trigger};

fn chord(text: &str) -> Chord {
    Chord::parse(text).unwrap()
}

#[test]
fn a_chord_reads_loosely_and_writes_one_way() {
    for text in [
        "Super+Shift+.",
        "shift + super + period",
        "SHIFT+META+PERIOD",
        "Cmd+Shift+.",
    ] {
        assert_eq!(chord(text).to_string(), "Super+Shift+.", "{text}");
    }
    assert_eq!(chord("control+option+comma").to_string(), "Ctrl+Alt+,");
    assert_eq!(chord("super+alt+r").to_string(), "Super+Alt+R");
    assert_eq!(chord("Super+page_down").to_string(), "Super+PageDown");
    assert_eq!(chord("Super+Return").to_string(), "Super+Return");
    assert_eq!(chord("f9").to_string(), "F9");
}

#[test]
fn modifiers_alone_and_unknown_keys_are_not_chords() {
    for text in ["", "Super", "Super+Shift", "Ctrl+Alt+Super"] {
        assert_eq!(Chord::parse(text), Err(ChordError::NoKey), "{text:?}");
    }
    for text in ["Super+Banana", "Super++", "Hyper+A", "Super+F25", "A+Super"] {
        assert_eq!(Chord::parse(text), Err(ChordError::UnknownKey), "{text:?}");
    }
}

#[test]
fn a_shortcut_needs_super_ctrl_or_alt_unless_it_is_a_function_key() {
    for text in ["A", "Shift+A", ".", "Shift+Return", "Space"] {
        assert_eq!(
            chord(text).check(HotkeyPlatform::Hyprland),
            Err(ChordError::NeedsModifier),
            "{text}"
        );
    }
    for text in ["F13", "Shift+F12", "Super+F9", "Super+A", "Alt+Space"] {
        assert_eq!(
            chord(text).check(HotkeyPlatform::Hyprland),
            Ok(()),
            "{text}"
        );
    }
}

#[test]
fn shortcuts_apps_and_the_system_rely_on_are_reserved() {
    let reserved = |text: &str, platform| {
        assert!(
            matches!(chord(text).check(platform), Err(ChordError::Reserved(_))),
            "{text} on {platform:?}"
        );
    };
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
        "Alt+F4",
        "Ctrl+Alt+Delete",
        "Ctrl+Alt+F2",
        "Ctrl+Tab",
        "Ctrl+Shift+Tab",
        "F1",
        "F5",
        "F12",
    ] {
        reserved(text, HotkeyPlatform::Hyprland);
        reserved(text, HotkeyPlatform::Portal);
    }
    for text in [
        "Cmd+.",
        "Cmd+C",
        "Cmd+Z",
        "Cmd+Shift+Z",
        "Cmd+Q",
        "Cmd+W",
        "Cmd+H",
        "Cmd+M",
        "Cmd+Space",
        "Cmd+Tab",
        "Ctrl+Tab",
        "Ctrl+Shift+Tab",
        "F1",
        "F12",
    ] {
        reserved(text, HotkeyPlatform::MacOs);
    }
    // The primary modifier differs: Super is free for these on Linux, Ctrl on macOS.
    assert_eq!(chord("Super+C").check(HotkeyPlatform::Hyprland), Ok(()));
    assert_eq!(chord("Ctrl+C").check(HotkeyPlatform::MacOs), Ok(()));
    assert_eq!(chord("Ctrl+Alt+C").check(HotkeyPlatform::Hyprland), Ok(()));
}

#[test]
fn every_platform_has_valid_distinct_defaults() {
    for platform in [
        HotkeyPlatform::Hyprland,
        HotkeyPlatform::Portal,
        HotkeyPlatform::MacOs,
    ] {
        let defaults = Hotkeys::defaults(platform);
        assert_eq!(defaults.validate(platform), Ok(()), "{platform:?}");
    }
}

#[test]
fn hyprland_keeps_super_period_and_the_others_avoid_the_emoji_picker_and_cancel() {
    let labels = |platform| {
        let keys = Hotkeys::defaults(platform);
        [Trigger::Fix, Trigger::Review, Trigger::Rewrite].map(|t| keys.get(t).to_string())
    };
    assert_eq!(
        labels(HotkeyPlatform::Hyprland),
        ["Super+.", "Super+Shift+.", "Super+Alt+."]
    );
    for platform in [HotkeyPlatform::Portal, HotkeyPlatform::MacOs] {
        assert_eq!(
            labels(platform),
            ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"]
        );
    }
    assert_eq!(
        Hotkeys::default(),
        Hotkeys::defaults(HotkeyPlatform::current())
    );
}

#[test]
fn two_actions_cannot_share_a_shortcut() {
    let mut keys = Hotkeys::defaults(HotkeyPlatform::Hyprland);
    keys.set(Trigger::Rewrite, chord("Super+."));
    assert_eq!(
        keys.validate(HotkeyPlatform::Hyprland),
        Err(HotkeysError::Duplicate(Trigger::Fix, Trigger::Rewrite))
    );
}

#[test]
fn a_bad_shortcut_names_its_action() {
    let mut keys = Hotkeys::defaults(HotkeyPlatform::Hyprland);
    keys.set(Trigger::Review, chord("Shift+R"));
    let error = keys.validate(HotkeyPlatform::Hyprland).unwrap_err();
    assert_eq!(
        error,
        HotkeysError::Chord(Trigger::Review, ChordError::NeedsModifier)
    );
    assert_eq!(
        error.to_string(),
        "Review: hold Super, Ctrl or Alt with the key"
    );
}
