#![cfg(target_os = "linux")]

use std::path::Path;

use gram::host::shortcuts::{bind_line, bind_line_with};
use gram_core::{Chord, Trigger};

fn line(trigger: Trigger, chord: &str, gram: &str) -> String {
    bind_line_with(trigger, &Chord::parse(chord).unwrap(), Path::new(gram))
}

const GRAM: &str = "/opt/gram/versions/current/gram";

#[test]
fn fix_becomes_a_hyprland_lua_bind() {
    assert_eq!(
        line(Trigger::Fix, "Super+.", GRAM),
        r#"hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger fix"), { description = "gram fix" })"#
    );
}

#[test]
fn review_becomes_a_hyprland_lua_bind() {
    assert_eq!(
        line(Trigger::Review, "Super+Shift+.", GRAM),
        r#"hl.bind("SUPER + SHIFT + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger review"), { description = "gram review" })"#
    );
}

#[test]
fn rewrite_becomes_a_hyprland_lua_bind() {
    assert_eq!(
        line(Trigger::Rewrite, "Super+Alt+.", GRAM),
        r#"hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger rewrite"), { description = "gram rewrite" })"#
    );
}

#[test]
fn custom_chords_use_hyprlands_key_names() {
    for (chord, written) in [
        ("super+alt+r", "SUPER + ALT + R"),
        ("Ctrl+Alt+Shift+[", "CTRL + ALT + SHIFT + BRACKETLEFT"),
        ("Super+PageDown", "SUPER + PAGE_DOWN"),
        ("Super+Return", "SUPER + RETURN"),
        ("F9", "F9"),
    ] {
        let line = line(Trigger::Fix, chord, GRAM);
        assert!(
            line.starts_with(&format!("hl.bind(\"{written}\", ")),
            "{line}"
        );
    }
}

#[test]
fn spaced_paths_make_safe_binds() {
    assert_eq!(
        line(
            Trigger::Fix,
            "Super+.",
            "/home/my user/.local/share/gram/versions/current/gram"
        ),
        r#"hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("'/home/my user/.local/share/gram/versions/current/gram' trigger fix"), { description = "gram fix" })"#
    );
    let default_line = bind_line(Trigger::Fix, &Chord::parse("Super+.").unwrap()).unwrap();
    assert!(
        default_line.contains("exec_cmd(\"/") || default_line.contains("exec_cmd(\"'/"),
        "{default_line}"
    );
}
