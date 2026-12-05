//! Show the Settings window on its own.
//! `cargo run -p gram-shell --example settings`; add `-- --snap settings.png` for a headless
//! picture. The Privacy page's window picker lists sample windows here. Set GRAM_SETTINGS_PREVIEW_INVALID=1 to see the "file not valid" state.
use gram_shell::SettingsInfo;

fn main() {
    let invalid = std::env::var_os("GRAM_SETTINGS_PREVIEW_INVALID").is_some();
    gram_shell::run_settings_preview(SettingsInfo {
        config_path: "~/.config/gram/config.toml".into(),
        config_error: invalid.then(|| "config.toml is not valid (line 3)".into()),
        config: gram_core::Config::default(),
        keys: vec![
            gram_shell::KeyInfo {
                trigger: gram_core::Trigger::Fix,
                label: Some("Super+.".into()),
                unreadable: false,
                bind_line: Some(
                    "hl.bind(\"SUPER + PERIOD\", hl.dsp.exec_cmd(\"gram trigger fix\"), { description = \"gram fix\" })"
                        .into(),
                ),
            },
            gram_shell::KeyInfo {
                trigger: gram_core::Trigger::Review,
                label: None,
                unreadable: false,
                bind_line: None,
            },
        ],
        open_apps: None,
        setup: gram_core::SetupView::default(),
        setup_changes: Vec::new(),
        desktop_setup: Vec::new(),
        desktop_setup_result: None,
        rewrite: gram_shell::RewriteView::default(),
        available_update: None,
        hotkey_policy: Some(gram_core::HotkeyPolicy {
            backend: "preview",
            default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
            reserved: |_| None,
        }),
        hotkeys_error: None,
    });
}
