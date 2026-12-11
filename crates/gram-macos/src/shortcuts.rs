use gram_core::{Chord, HotkeyPolicy};

pub fn hotkey_policy() -> HotkeyPolicy {
    HotkeyPolicy {
        backend: "macOS",
        default_chords: ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"],
        reserved,
    }
}

fn reserved(chord: &Chord) -> Option<&'static str> {
    let (cmd, ctrl, alt, shift) = (chord.super_key(), chord.ctrl(), chord.alt(), chord.shift());
    let key = chord.key();
    match key {
        "Escape" => return Some("cancelling"),
        "Tab" if alt || cmd => return Some("switching windows"),
        "Tab" if ctrl => return Some("switching tabs"),
        "F4" if alt && !ctrl && !cmd => return Some("closing windows"),
        _ => {}
    }
    if chord.function_number().is_some_and(|number| number <= 12) && !(cmd || ctrl || alt || shift)
    {
        return Some("apps' own function keys");
    }
    if matches!(key, "Print" | "F21" | "F22" | "F23" | "F24") {
        return Some("keys unavailable in the macOS shortcut backend");
    }
    if cmd && !(ctrl || alt) {
        return match key {
            "A" | "C" | "V" | "X" | "Y" | "Z" => Some("editing text"),
            "S" | "W" | "Q" | "H" | "M" if !shift => Some("app commands"),
            "." if !shift => Some("cancelling"),
            "Space" if !shift => Some("Spotlight"),
            _ => None,
        };
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gram_core::ChordError;

    #[test]
    fn macos_reserves_app_and_system_chords() {
        let policy = hotkey_policy();
        for chord in [
            "Cmd+A",
            "Cmd+C",
            "Cmd+V",
            "Cmd+X",
            "Cmd+Y",
            "Cmd+Z",
            "Cmd+Shift+Z",
            "Cmd+S",
            "Cmd+W",
            "Cmd+Q",
            "Cmd+H",
            "Cmd+M",
            "Cmd+.",
            "Cmd+Space",
            "Cmd+Tab",
            "Alt+Tab",
            "Ctrl+Tab",
            "Esc",
            "Cmd+Esc",
            "F1",
            "F12",
            "Alt+F4",
            "Alt+Shift+F4",
            "Cmd+Print",
            "Cmd+F21",
            "Cmd+F24",
        ] {
            assert!(
                matches!(
                    policy.check(&Chord::parse(chord).unwrap()),
                    Err(ChordError::Reserved(_))
                ),
                "{chord}"
            );
        }
    }

    #[test]
    fn macos_allows_defaults_and_distinct_modified_chords() {
        let policy = hotkey_policy();
        assert_eq!(policy.validate(&policy.defaults()), Ok(()));
        for chord in [
            "Cmd+Ctrl+Z",
            "Cmd+Option+A",
            "Cmd+Shift+S",
            "Cmd+Shift+.",
            "F13",
            "F20",
            "Ctrl+F1",
            "Ctrl+Alt+F4",
        ] {
            assert_eq!(
                policy.check(&Chord::parse(chord).unwrap()),
                Ok(()),
                "{chord}"
            );
        }
    }
}
