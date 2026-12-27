use gram_core::{Chord, ChordError, HotkeyOverrides, HotkeyPolicy, HotkeysError, Trigger};

/// A desktop that reserves one chord.
const POLICY: HotkeyPolicy = HotkeyPolicy {
    backend: "test",
    default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
    previous_default_chords: None,
    reserved: |chord| (chord.to_string() == "Ctrl+C").then_some("copying"),
};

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
            POLICY.check(&chord(text)),
            Err(ChordError::NeedsModifier),
            "{text}"
        );
    }
    for text in ["F9", "Shift+F12", "Super+A", "Alt+Space"] {
        assert_eq!(POLICY.check(&chord(text)), Ok(()), "{text}");
    }
    assert_eq!(chord("Super+F24").function_number(), Some(24));
    assert_eq!(chord("Super+F").function_number(), None);
}

#[test]
fn the_platforms_policy_says_what_is_reserved() {
    assert_eq!(
        POLICY.check(&chord("Ctrl+C")),
        Err(ChordError::Reserved("copying"))
    );
}

#[test]
fn the_users_choices_go_over_the_platforms_defaults() {
    let mut chosen = HotkeyOverrides::default();
    assert_eq!(POLICY.resolve(&chosen), POLICY.defaults());

    chosen.set(Trigger::Review, chord("Super+Alt+R"));

    let keys = POLICY.resolve(&chosen);
    assert_eq!(
        Trigger::ALL.map(|trigger| keys.get(trigger).to_string()),
        ["Super+.", "Super+Alt+R", "Super+Alt+."]
    );
}

#[test]
fn two_actions_cannot_share_a_shortcut() {
    let mut keys = POLICY.defaults();
    keys.set(Trigger::Rewrite, chord("Super+."));
    let duplicate = Err(HotkeysError::Duplicate(Trigger::Fix, Trigger::Rewrite));
    assert_eq!(keys.distinct(), duplicate);
    assert_eq!(POLICY.validate(&keys), duplicate);
}

#[test]
fn a_bad_shortcut_names_its_action() {
    let mut keys = POLICY.defaults();
    keys.set(Trigger::Review, chord("Shift+R"));
    let error = POLICY.validate(&keys).unwrap_err();
    assert_eq!(
        error,
        HotkeysError::Chord(Trigger::Review, ChordError::NeedsModifier)
    );
    assert_eq!(
        error.to_string(),
        "Review: hold Super, Ctrl or Alt with the key"
    );
}
