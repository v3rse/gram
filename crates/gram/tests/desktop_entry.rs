//! The launcher entry opens Settings through the CLI.

#![cfg(target_os = "linux")]

const ENTRY: &str = include_str!("../../../data/gram.desktop");

fn value(key: &str) -> Option<&'static str> {
    ENTRY
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
}

#[test]
fn the_launcher_entry_runs_gram_settings() {
    assert!(ENTRY.starts_with("[Desktop Entry]"));
    assert_eq!(value("Type"), Some("Application"));
    assert_eq!(value("Exec"), Some("@GRAM@ settings"));
    assert_eq!(value("Icon"), Some("gram"));
    assert_eq!(value("StartupWMClass"), Some("gram"));
    assert_eq!(value("Terminal"), Some("false"));
}

#[test]
fn the_launcher_entry_has_one_main_category() {
    // Utility and Settings are both main categories: the app would show up twice in menus.
    assert_eq!(value("Categories"), Some("Utility;TextTools;"));
}
