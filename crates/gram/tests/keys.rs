use std::path::Path;

use gram::keys::{bind_line, bind_line_with, trigger_name};
use gram_core::Trigger;

#[test]
fn fix_becomes_a_hyprland_lua_bind() {
    let gram = Path::new("/opt/gram/versions/current/gram");
    assert_eq!(
        bind_line_with(Trigger::Fix, "Super+.", gram).as_deref(),
        Some(
            r#"hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger fix"), { description = "gram fix" })"#
        )
    );
}

#[test]
fn review_becomes_a_hyprland_lua_bind() {
    let gram = Path::new("/opt/gram/versions/current/gram");
    assert_eq!(
        bind_line_with(Trigger::Review, "Super+Shift+.", gram).as_deref(),
        Some(
            r#"hl.bind("SUPER + SHIFT + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger review"), { description = "gram review" })"#
        )
    );
}

#[test]
fn rewrite_becomes_a_hyprland_lua_bind() {
    let gram = Path::new("/opt/gram/versions/current/gram");
    assert_eq!(
        bind_line_with(Trigger::Rewrite, "Super+Alt+.", gram).as_deref(),
        Some(
            r#"hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger rewrite"), { description = "gram rewrite" })"#
        )
    );
}

#[test]
fn letters_and_spaced_labels_and_spaced_paths_make_safe_binds() {
    let gram = Path::new("/opt/gram/versions/current/gram");
    assert_eq!(
        bind_line_with(Trigger::Fix, "super + alt + r", gram).as_deref(),
        Some(
            r#"hl.bind("SUPER + ALT + R", hl.dsp.exec_cmd("/opt/gram/versions/current/gram trigger fix"), { description = "gram fix" })"#
        )
    );
    let spaced = Path::new("/home/my user/.local/share/gram/versions/current/gram");
    assert_eq!(
        bind_line_with(Trigger::Fix, "Super+.", spaced).as_deref(),
        Some(
            r#"hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("'/home/my user/.local/share/gram/versions/current/gram' trigger fix"), { description = "gram fix" })"#
        )
    );
    let default_line = bind_line(Trigger::Fix, "Super+.").unwrap();
    assert!(
        default_line.contains("exec_cmd(\"/") || default_line.contains("exec_cmd(\"'/"),
        "{default_line}"
    );
}

#[test]
fn keys_have_the_names_settings_shows() {
    assert_eq!(trigger_name(Trigger::Review), "Review");
}
