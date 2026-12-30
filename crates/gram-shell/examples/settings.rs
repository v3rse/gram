//! Show the Settings window on its own.
//! `cargo run -p gram-shell --example settings`; add `-- --snap settings.png` for a headless
//! picture. The window picker lists sample windows here. Set GRAM_SETTINGS_PREVIEW_INVALID=1 to
//! see the "file not valid" state, GRAM_SETTINGS_PREVIEW_REMOTE=1 to see a remote Provider with
//! Always-on, and `GRAM_HIGH_CONTRAST=1` for the high-contrast colours.
use gram_core::setup::{StepReport, StepState};
use gram_shell::SettingsInfo;

fn step(id: &str, title: &str, state: StepState) -> StepReport {
    StepReport {
        id: id.into(),
        title: title.into(),
        needs_app_restart: false,
        applied_fix: false,
        state,
    }
}

fn main() {
    let remote = std::env::var_os("GRAM_SETTINGS_PREVIEW_REMOTE").is_some();
    let mut config = gram_core::Config::default();
    let mut rewrite = gram_shell::RewriteView::default();
    if remote {
        config.always_on = true;
        config.correction_engine = gram_core::CorrectionEngine::Provider;
        rewrite.provider = gram_shell::RewriteChoice::OpenAi;
    }
    config.dictionary = ["gram".to_owned(), "hyprland".to_owned()].into();
    let ready = || StepState::Ready { warning: None };
    let setup = gram_core::SetupView {
        steps: vec![
            step("accessibility", "Accessibility", ready()),
            step("input-method", "Input method", ready()),
            step("keys", "Keys", ready()),
        ],
        ..gram_core::SetupView::default()
    };
    let invalid = std::env::var_os("GRAM_SETTINGS_PREVIEW_INVALID").is_some();
    gram_shell::run_settings_preview(SettingsInfo {
        config_path: "~/.config/gram/config.toml".into(),
        config_error: invalid.then(|| "config.toml is not valid (line 3)".into()),
        config,
        last_telemetry_event: None,
        blocklist_defaults_added: false,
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
        setup,
        setup_changes: Vec::new(),
        desktop_setup: Vec::new(),
        desktop_setup_result: None,
        rewrite,
        available_update: None,
        hotkey_policy: Some(gram_core::HotkeyPolicy {
            backend: "preview",
            default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
            previous_default_chords: None,
            reserved: |_| None,
        }),
        hotkeys_error: None,
    });
}
