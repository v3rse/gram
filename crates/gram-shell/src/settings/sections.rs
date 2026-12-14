//! The seven sidebar sections and their entries, in one table. The sidebar and the content
//! panel draw from it, so each setting has one home and one title.

use gram_core::{Config, CorrectionEngine, Pause};
use rune::{Color, El, col, el, row, text};

use super::{
    DESCRIPTION, ITEM_TITLE, LocalDownloadState, Model, Palette, RewriteChoice, SettingsChange, UI,
    button, format_download_progress, hotkeys, local_download_banner, pages, rewrite, setting_row,
    setup, toggle_row,
};

/// One sidebar section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    General,
    Writing,
    Rewrite,
    Dictionary,
    Privacy,
    Help,
    Advanced,
}

impl Page {
    pub(crate) const ALL: [Page; 7] = [
        Page::General,
        Page::Writing,
        Page::Rewrite,
        Page::Dictionary,
        Page::Privacy,
        Page::Help,
        Page::Advanced,
    ];

    pub(crate) fn section(self) -> &'static Section {
        &SECTIONS[self as usize]
    }
}

pub(crate) struct Section {
    /// The key of the sidebar entry (`nav-{id}`) and of the section's scroll view.
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) description: &'static str,
    pub(crate) entries: &'static [Entry],
}

/// One setting, or one group that belongs together.
pub(crate) struct Entry {
    pub(crate) title: &'static str,
    /// Draws the entry under `title`, or nothing when it does not apply now.
    pub(crate) draw: fn(&'static str, &Model, Palette) -> Option<El>,
}

const fn entry(
    title: &'static str,
    draw: fn(&'static str, &Model, Palette) -> Option<El>,
) -> Entry {
    Entry { title, draw }
}

/// The sections in sidebar order, the order of [`Page`].
const SECTIONS: [Section; 7] = [
    Section {
        id: "general",
        title: "General",
        description: "Startup, sounds and your shortcuts.",
        entries: &[
            entry("Launch at login", launch_at_login),
            entry("Sounds", sounds),
            entry("Shortcuts", shortcuts),
        ],
    },
    Section {
        id: "writing",
        title: "Writing",
        description: "How much gram helps while you write.",
        entries: &[
            entry("Text sent to a Provider", writing_notice),
            entry("How much help", how_much_help),
            entry("Pause before checking", pause),
        ],
    },
    Section {
        id: "rewrite",
        title: "Rewrite",
        description: "A new version of a passage, when you ask for one.",
        entries: &[
            entry("Where Rewrites run", rewrite_where),
            entry("Tone", tone),
        ],
    },
    Section {
        id: "dictionary",
        title: "Personal Dictionary",
        description: "Words gram treats as correct and never changes.",
        entries: &[entry("Dictionary words", dictionary)],
    },
    Section {
        id: "privacy",
        title: "Privacy & Apps",
        description: "Apps gram never reads, and what it never does.",
        entries: &[
            entry("Always true", rules),
            entry("Pause gram in an app", pause_apps),
        ],
    },
    Section {
        id: "help",
        title: "Help & Troubleshooting",
        description: "Setup status, reports, version and updates.",
        entries: &[
            entry("Setup status", setup_status),
            entry("Run setup again", run_setup_again),
            entry("Create a report", report),
            entry("Update", update_ready),
            entry("Check for updates", update_check),
            entry("About gram", about),
            entry("Credits", credits),
            entry("Third-party licences", licences),
        ],
    },
    Section {
        id: "advanced",
        title: "Advanced",
        description: "Correction engine, Providers, models and the settings file.",
        entries: &[
            entry("Correction engine", correction_engine),
            entry("Rewrite provider", provider),
            entry("Endpoint", endpoint),
            entry("Model", model_name),
            entry("API key", api_key),
            entry("OpenCode", opencode),
            entry("Local model", local_model),
            entry("Idle unload", idle_unload),
            entry("Rewrite problem", rewrite_error),
            entry("Settings file", settings_file),
        ],
    },
];

/// A heading inside a section.
fn subhead(p: Palette, key: &str, title: &str) -> El {
    text(title.to_owned())
        .key(key)
        .role("heading")
        .level(2)
        .font(ITEM_TITLE)
        .color(p.text)
}

/// A short paragraph under a heading or a control.
fn note(p: Palette, key: &str, line: String) -> El {
    text(line).key(key).font(DESCRIPTION).color(p.muted).wrap()
}

/// What leaves this machine, set apart from the settings around it.
fn remote_notice(p: Palette, key: &str, lines: impl IntoIterator<Item = String>) -> El {
    col()
        .key(key)
        .padding(10.0)
        .gap(4.0)
        .radius(8.0)
        .fill(p.warning_bg)
        .border(1.0, p.warning)
        .children(
            lines
                .into_iter()
                .map(|line| text(line).font(DESCRIPTION).color(p.text).wrap()),
        )
}

/// One radio choice with its explanation, stacked in a radio group.
fn choice(
    p: Palette,
    key: String,
    title: &str,
    description: &str,
    on: bool,
    press: impl Fn(&mut Model) + 'static,
) -> El {
    let dot = el()
        .size(14.0, 14.0)
        .radius(7.0)
        .border(1.0, if on { p.accent } else { p.faint })
        .a11y_hidden();
    let dot = if on {
        dot.child(
            el().size(8.0, 8.0)
                .absolute(3.0, 3.0)
                .radius(4.0)
                .fill(p.accent)
                .a11y_hidden(),
        )
    } else {
        dot
    };
    row()
        .key(key)
        .role("radio")
        .label(title)
        .description(description)
        .checked(on)
        .focusable(true)
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .radius(8.0)
        .border(1.0, if on { p.accent } else { p.border })
        .fill(if on { p.selected } else { Color::TRANSPARENT })
        .hover(p.selected)
        .on_press(press)
        .child(dot)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.to_owned()).font(UI).color(p.text).a11y_hidden())
                .child(
                    text(description.to_owned())
                        .font(DESCRIPTION)
                        .color(p.muted)
                        .wrap()
                        .a11y_hidden(),
                ),
        )
}

fn launch_at_login(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(toggle_row(
        p,
        "launch-at-login",
        title,
        "Start gram when you sign in.",
        model.info.config.launch_at_login,
        SettingsChange::LaunchAtLogin,
    ))
}

fn sounds(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(toggle_row(
        p,
        "sounds",
        title,
        "Play a short sound when gram starts, finishes or fails.",
        model.info.config.sounds,
        SettingsChange::Sounds,
    ))
}

fn shortcuts(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .key("shortcuts")
            .child(col().pt(16.0).child(subhead(p, "shortcuts-heading", title)))
            .children(hotkeys::rows(model, p))
            .child(pages::error_line(
                p,
                "general-error",
                // While recording, the shortcut's own row shows why a key was refused.
                model
                    .list_error
                    .as_deref()
                    .filter(|_| model.recording.is_none()),
            )),
    )
}

fn writing_notice(_: &'static str, model: &Model, p: Palette) -> Option<El> {
    let info = &model.info;
    let mut lines = [info.corrections_notice(), info.rewrite_notice()]
        .into_iter()
        .flatten()
        .peekable();
    lines.peek()?;
    Some(
        col()
            .pb(16.0)
            .child(remote_notice(p, "writing-remote-note", lines)),
    )
}

fn how_much_help(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let on = model.info.config.always_on;
    let pick = |value: bool| {
        move |model: &mut Model| {
            if model.info.config.always_on != value {
                model.change(SettingsChange::AlwaysOn(value));
            }
        }
    };
    Some(
        col()
            .key("how-much-help")
            .gap(8.0)
            .child(subhead(p, "how-much-help-heading", title))
            .child(
                col()
                    .key("help-control")
                    .role("radiogroup")
                    .label(title)
                    .gap(8.0)
                    .child(choice(
                        p,
                        "help-asked".into(),
                        "Only when asked",
                        "gram stays quiet until you press a shortcut.",
                        !on,
                        pick(false),
                    ))
                    .child(choice(
                        p,
                        "help-quiet".into(),
                        "Quiet hints",
                        "gram checks the field you are typing in when you pause, and shows a small hint.",
                        on,
                        pick(true),
                    )),
            ),
    )
}

/// The words for each pause. `docs/config.md` lists the milliseconds.
fn pause_name(pause: Pause) -> &'static str {
    match pause {
        Pause::Ms500 => "Short",
        Pause::Ms700 => "Normal",
        Pause::Ms1200 => "Long",
    }
}

fn pause(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let config: &Config = &model.info.config;
    if !config.always_on {
        return None;
    }
    let control = row()
        .key("pause-control")
        .role("radiogroup")
        .label(title)
        .gap(2.0)
        .padding(2.0)
        .radius(8.0)
        .border(1.0, p.border)
        .children(Pause::ALL.map(|pause| {
            let selected = pause == config.pause;
            row()
                .key(format!("pause-{}", pause.millis()))
                .role("radio")
                .label(pause_name(pause))
                .checked(selected)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .radius(6.0)
                .fill(if selected {
                    p.selected
                } else {
                    Color::TRANSPARENT
                })
                .hover(p.selected)
                .on_press(move |model: &mut Model| {
                    model.change(SettingsChange::Pause(pause));
                })
                .child(
                    text(pause_name(pause))
                        .font(UI)
                        .color(if selected { p.accent_text } else { p.muted })
                        .a11y_hidden(),
                )
        }));
    Some(col().pt(12.0).child(setting_row(
        p,
        "pause",
        title,
        "How long to wait after you stop typing.",
        control,
    )))
}

fn rewrite_where(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let view = &model.info.rewrite;
    let line = match view.provider {
        RewriteChoice::Local if view.model_installed => "On this computer.".to_owned(),
        RewriteChoice::Local => match view.download {
            LocalDownloadState::Downloading { done, total } => {
                format_download_progress(done, total)
            }
            _ => "On this computer. The local model is not downloaded yet.".to_owned(),
        },
        provider => format!("Rewrite provider: {}.", provider.label()),
    };
    let row = setting_row(
        p,
        "rewrite-where",
        title,
        &line,
        button(
            p,
            "change-provider".into(),
            "Change in Advanced",
            |model, _| {
                model.go_to(Page::Advanced);
            },
        ),
    );
    let notice = model.info.rewrite_notice().map(|line| {
        col()
            .py(8.0)
            .child(remote_notice(p, "rewrite-remote-note", [line]))
    });
    Some(col().child(row).children(notice))
}

fn tone(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(setting_row(
        p,
        "tone",
        title,
        "Pick Concise, Friendly or Formal on the Rewrite card. gram starts with your last pick.",
        el().w(0.0).a11y_hidden(),
    ))
}

fn dictionary(_: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(pages::dictionary(model, p))
}

fn rules(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(pages::rules(p, title))
}

fn pause_apps(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .pt(20.0)
            .gap(12.0)
            .child(
                col()
                    .gap(2.0)
                    .child(subhead(p, "pause-apps-heading", title))
                    .child(note(
                        p,
                        "pause-apps-note",
                        "gram never reads these apps, not when you press a shortcut and not with Quiet hints."
                            .to_owned(),
                    )),
            )
            .child(pages::blocklist(model, p)),
    )
}

fn setup_status(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .gap(12.0)
            .child(subhead(p, "setup-heading", title))
            .child(setup::page(model, p)),
    )
}

/// The guided steps again. Only a desktop with guided steps offers it.
fn run_setup_again(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let view = &model.info.setup;
    if !crate::platform::HAS_GUIDED_SETUP || view.guided || view.steps.is_empty() {
        return None;
    }
    Some(col().pt(12.0).child(setting_row(
        p,
        "run-setup",
        title,
        "Walk through the setup steps one at a time.",
        button(p, "run-setup-again".into(), "Run setup", |model, _| {
            model.setup_action(super::SetupAction::RunAgain);
        }),
    )))
}

fn report(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    let command = crate::platform::REPORT_COMMAND;
    Some(setting_row(
        p,
        "report",
        title,
        &format!("Run `{command}` in a terminal. You review it before anything opens."),
        button(p, "copy-report".into(), "Copy command", move |_, tx| {
            tx.copy(command.to_owned())
        }),
    ))
}

fn update_ready(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let update = model.info.available_update.as_ref()?;
    let line = format!("gram {} passed the signature check.", update.version);
    let offer = update.clone();
    Some(
        col()
            .child(setting_row(
                p,
                "update-ready",
                title,
                &line,
                button(p, "install-update".into(), "Install", move |model, _| {
                    model.change(SettingsChange::InstallUpdate(offer.clone()));
                }),
            ))
            .child(pages::error_line(
                p,
                "update-error",
                model.list_error.as_deref(),
            )),
    )
}

fn update_check(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(toggle_row(
        p,
        "update-check",
        title,
        "gram checks once a day. A new version installs only when you click.",
        model.info.config.update_check,
        SettingsChange::UpdateCheck,
    ))
}

fn about(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .pt(20.0)
            .gap(8.0)
            .child(subhead(p, "about-heading", title))
            .child(pages::about(p)),
    )
}

fn credits(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .py(16.0)
            .gap(12.0)
            .child(subhead(p, "credits-heading", title))
            .child(pages::credits(p)),
    )
}

fn licences(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(pages::licences(p, title))
}

/// The local model fills in almost no punctuation (docs/held-back-edits.md).
const LOCAL_MODEL_FIXES: &str = "Fixes words, leaves most punctuation as you typed it.";

fn correction_engine(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let info = &model.info;
    let selected = info.config.correction_engine;
    let download = &info.rewrite.download;
    let name = |engine: CorrectionEngine| match engine {
        CorrectionEngine::Fast => "Fast, works offline",
        CorrectionEngine::LocalLlm => "Local AI model, works offline, slower",
        CorrectionEngine::Provider => "Rewrite provider",
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => engine.label(),
    };
    let description = |engine: CorrectionEngine| match engine {
        CorrectionEngine::Fast => "Built-in offline grammar and spelling (~60–250 ms).".to_owned(),
        CorrectionEngine::LocalLlm if info.rewrite.model_installed => {
            format!("{LOCAL_MODEL_FIXES} Qwen3.5-0.8B on this computer.")
        }
        CorrectionEngine::LocalLlm => match download {
            LocalDownloadState::Downloading { done, total } => {
                format_download_progress(*done, *total)
            }
            LocalDownloadState::Failed(message) => format!("Download failed: {message}"),
            LocalDownloadState::Idle => {
                format!("{LOCAL_MODEL_FIXES} Qwen3.5-0.8B is not downloaded yet.")
            }
        },
        CorrectionEngine::Provider => format!(
            "Uses the Rewrite provider below ({}), diff-guarded.",
            info.rewrite.provider.label()
        ),
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => engine.label().to_owned(),
    };
    let mut section = col()
        .key("correction-engine")
        .gap(8.0)
        .child(subhead(p, "correction-engine-heading", title))
        .child(
            col()
                .key("correction-engine-control")
                .role("radiogroup")
                .label(title)
                .gap(8.0)
                .children(CorrectionEngine::ALL.map(|engine| {
                    choice(
                        p,
                        format!("correction-engine-{}", engine.id()),
                        name(engine),
                        &description(engine),
                        engine == selected,
                        move |model: &mut Model| {
                            model.change(SettingsChange::CorrectionEngine(engine));
                        },
                    )
                })),
        );
    // With the Local Rewrite provider, the Local model row below downloads the same model.
    if selected == CorrectionEngine::LocalLlm
        && !info.rewrite.model_installed
        && info.rewrite.provider != RewriteChoice::Local
    {
        section = section.child(local_download_banner(p, download));
    }
    if let Some(line) = info.corrections_notice() {
        section = section.child(remote_notice(p, "correction-engine-note", [line]));
    }
    Some(section)
}

fn provider(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let notice = model
        .info
        .rewrite_notice()
        .map(|line| remote_notice(p, "provider-remote-note", [line]));
    Some(
        col()
            .pt(20.0)
            .gap(8.0)
            .child(rewrite::providers(model, p, title))
            .children(notice),
    )
}

fn provider_uses_endpoint(model: &Model) -> bool {
    model.info.rewrite.provider.uses_endpoint()
}

fn endpoint(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    provider_uses_endpoint(model).then(|| rewrite::endpoint(model, p, title))
}

fn model_name(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    (model.info.rewrite.provider != RewriteChoice::Local)
        .then(|| rewrite::model_name(model, p, title))
}

fn api_key(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    model
        .info
        .rewrite
        .provider
        .uses_key()
        .then(|| rewrite::api_key(model, p, title))
}

fn opencode(_: &'static str, model: &Model, p: Palette) -> Option<El> {
    (model.info.rewrite.provider == RewriteChoice::OpenCode).then(|| rewrite::opencode(p))
}

fn local_model(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    (model.info.rewrite.provider == RewriteChoice::Local)
        .then(|| rewrite::local_model(model, p, title))
}

fn idle_unload(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    (model.info.rewrite.provider == RewriteChoice::Local).then(|| rewrite::idle(model, p, title))
}

fn rewrite_error(_: &'static str, model: &Model, p: Palette) -> Option<El> {
    model
        .list_error
        .as_deref()
        .map(|error| pages::error_line(p, "rewrite-error", Some(error)))
}

fn settings_file(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(setting_row(
        p,
        "config-path",
        title,
        "gram applies edits to this file as you save.",
        text(model.info.config_path.clone()).font(UI).color(p.muted),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn the_table_holds_the_seven_sections_in_sidebar_order() {
        assert_eq!(
            Page::ALL.map(|page| page.section().id),
            [
                "general",
                "writing",
                "rewrite",
                "dictionary",
                "privacy",
                "help",
                "advanced",
            ]
        );
        assert_eq!(
            SECTIONS.each_ref().map(|section| section.title),
            [
                "General",
                "Writing",
                "Rewrite",
                "Personal Dictionary",
                "Privacy & Apps",
                "Help & Troubleshooting",
                "Advanced",
            ]
        );
    }

    #[test]
    fn every_entry_has_one_home() {
        let mut titles = HashSet::new();
        for section in &SECTIONS {
            for entry in section.entries {
                assert!(
                    titles.insert(entry.title),
                    "{} is listed twice",
                    entry.title
                );
            }
        }
    }
}
