//! The seven sidebar sections and their entries, in one table. The sidebar and the content
//! panel draw from it, so each setting has one home and one title.

use gram_core::{Config, CorrectionEngine, Pause};
use rune::{Color, El, col, el, row, text};

const LOCAL_ONLY: bool = cfg!(feature = "local-only");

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
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    /// Public copy only. A transient status line has no search description.
    pub(crate) search: Option<SearchMetadata>,
    pub(crate) available: fn(&Model) -> bool,
    pub(crate) draw: fn(&'static str, &Model, Palette) -> Option<El>,
}

pub(crate) struct SearchMetadata {
    pub(crate) description: &'static str,
    pub(crate) keywords: &'static str,
}

const fn entry(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    draw: fn(&'static str, &Model, Palette) -> Option<El>,
) -> Entry {
    Entry {
        id,
        title,
        search: Some(SearchMetadata {
            description,
            keywords,
        }),
        available: |_| true,
        draw,
    }
}

impl Entry {
    const fn when(mut self, available: fn(&Model) -> bool) -> Self {
        self.available = available;
        self
    }
}

/// The sections in sidebar order, the order of [`Page`].
const SECTIONS: [Section; 7] = [
    Section {
        id: "general",
        title: "General",
        description: "Startup, sounds and your shortcuts.",
        entries: &[
            entry(
                "launch-at-login",
                "Launch at login",
                "Start gram when you sign in.",
                "autostart startup",
                launch_at_login,
            ),
            entry(
                "sounds",
                "Sounds",
                "Play a short sound when gram starts, finishes or fails.",
                "audio mute",
                sounds,
            ),
            entry(
                "shortcuts",
                "Shortcuts",
                "Change or restore the Fix, Review and Rewrite shortcuts.",
                "hotkey keyboard keybind key binding",
                shortcuts,
            ),
        ],
    },
    Section {
        id: "writing",
        title: "Writing",
        description: "How much gram helps while you write.",
        entries: &[
            #[cfg(not(feature = "local-only"))]
            entry(
                "provider-notice",
                "Text sent to a Provider",
                "See when gram sends text to a remote Provider.",
                "online cloud network",
                writing_notice,
            )
            .when(|m| m.info.corrections_notice().is_some() || m.info.rewrite_notice().is_some()),
            entry(
                "how-much-help",
                "How much help",
                "Choose Only when asked or Quiet hints.",
                "always-on automatic assistance",
                how_much_help,
            ),
            entry(
                "pause",
                "Pause before checking",
                "How long to wait after you stop typing.",
                "delay quiet hints idle",
                pause,
            )
            .when(|m| m.info.config.always_on),
            entry(
                "writing-practice",
                "Try it here",
                "Practice checking, fixing and undoing text on this computer.",
                "practice demo offline assistance live",
                super::writing::view,
            ),
            entry(
                "spelling-other-apps",
                "Spelling in other apps",
                "Show a local spelling suggestion beside the word. Make the change yourself in the editor.",
                "live offline typing",
                spelling_other_apps,
            ).when(|_| cfg!(target_os = "linux")),
        ],
    },
    Section {
        id: "rewrite",
        title: "Rewrite",
        description: "A new version of a passage, when you ask for one.",
        entries: &[
            entry(
                "rewrite-where",
                "Where Rewrites run",
                if LOCAL_ONLY {
                    "Rewrites run on this computer."
                } else {
                    "See whether Rewrites run here or through a Provider."
                },
                if LOCAL_ONLY {
                    "local offline"
                } else {
                    "local remote online offline"
                },
                rewrite_where,
            ),
            entry(
                "tone",
                "Tone",
                "Pick Concise, Friendly or Formal on the Rewrite card.",
                "style voice",
                tone,
            ),
        ],
    },
    Section {
        id: "dictionary",
        title: "Personal Dictionary",
        description: "Words gram treats as correct and never changes.",
        entries: &[entry(
            "dictionary",
            "Dictionary words",
            "Add or remove words that gram treats as correct.",
            "personal spelling ignore vocabulary",
            dictionary,
        )],
    },
    Section {
        id: "privacy",
        title: "Privacy & Apps",
        description: "Apps gram never reads, and what it never does.",
        entries: &[
            entry(
                "privacy-rules",
                "Always true",
                "See what gram never reads or collects.",
                "privacy protected password telemetry",
                rules,
            ),
            entry(
                "blocklist",
                "Pause gram in an app",
                "Choose apps gram never reads.",
                "blocklist exclude disable application",
                pause_apps,
            ),
        ],
    },
    Section {
        id: "help",
        title: "Help & Troubleshooting",
        description: "Setup status, reports, version and updates.",
        entries: &[
            entry(
                "setup-status",
                "Setup status",
                "Check Text access and other setup steps.",
                "permission accessibility troubleshooting repair",
                setup_status,
            ),
            entry(
                "run-setup",
                "Run setup again",
                "Walk through the setup steps one at a time.",
                "onboarding welcome practice",
                run_setup_again,
            )
            .when(can_run_setup_again),
            entry(
                "report",
                "Create a report",
                "Copy the command to create a diagnostic report.",
                "logs diagnostics troubleshooting",
                report,
            ),
            entry(
                "install-update",
                "Update",
                "Install a verified update.",
                "upgrade version",
                update_ready,
            )
            .when(|m| m.info.available_update.is_some()),
            entry(
                "update-check",
                "Check for updates",
                "gram checks once a day. A new version installs only when you click.",
                "automatic upgrade",
                update_check,
            ),
            entry(
                "about",
                "About gram",
                "See the installed version and project information.",
                "version release github",
                about,
            ),
            entry(
                "credits",
                "Credits",
                "See the projects that helped build gram.",
                "acknowledgments",
                credits,
            ),
            entry(
                "licences",
                "Third-party licences",
                "Read the notices for software and data gram uses.",
                "license open source attribution",
                licences,
            ),
        ],
    },
    Section {
        id: "advanced",
        title: "Advanced",
        description: if LOCAL_ONLY {
            "Correction engine, local model and the settings file."
        } else {
            "Correction engine, Providers, models and the settings file."
        },
        entries: &[
            entry(
                "correction-engine",
                "Correction engine",
                "Choose how gram checks grammar and spelling.",
                "fast local ai offline",
                correction_engine,
            ),
            #[cfg(not(feature = "local-only"))]
            entry(
                "rewrite-provider",
                "Rewrite provider",
                "Choose what runs Rewrites.",
                "local remote service llm ai",
                provider,
            ),
            #[cfg(not(feature = "local-only"))]
            entry(
                "endpoint",
                "Endpoint",
                "Set the address used to reach the Provider.",
                "url server api",
                endpoint,
            )
            .when(|m| m.info.rewrite.provider.uses_endpoint()),
            #[cfg(not(feature = "local-only"))]
            entry(
                "model",
                "Model",
                "Set the model that the Provider uses.",
                "model name llm",
                model_name,
            )
            .when(|m| m.info.rewrite.provider != RewriteChoice::Local),
            #[cfg(not(feature = "local-only"))]
            entry(
                "api-key",
                "API key",
                "Save a key for the selected Provider.",
                "token credential secret keyring",
                api_key,
            )
            .when(|m| m.info.rewrite.provider.uses_key()),
            #[cfg(not(feature = "local-only"))]
            entry(
                "opencode",
                "OpenCode",
                "See how gram uses the OpenCode Provider.",
                "subscription login",
                opencode,
            )
            .when(|m| m.info.rewrite.provider == RewriteChoice::OpenCode),
            entry(
                "local-model",
                "Local model",
                "Download or delete the model on this computer.",
                "offline disk storage weights",
                local_model,
            )
            .when(|m| m.info.rewrite.provider == RewriteChoice::Local),
            entry(
                "idle-unload",
                "Idle unload",
                "Set how long the local model stays in memory.",
                "timeout ram minutes",
                idle_unload,
            )
            .when(|m| m.info.rewrite.provider == RewriteChoice::Local),
            Entry {
                id: "rewrite-error",
                title: "Rewrite problem",
                search: None,
                available: |_| true,
                draw: rewrite_error,
            },
            entry(
                "settings-file",
                "Settings file",
                "Find the file that stores your settings.",
                "config configuration toml path",
                settings_file,
            ),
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
pub(super) fn remote_notice(p: Palette, key: &str, lines: impl IntoIterator<Item = String>) -> El {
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
pub(super) fn choice(
    p: Palette,
    key: String,
    title: &str,
    description: &str,
    on: bool,
    press: impl Fn(&mut Model, &mut rune::Tx) + 'static,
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
        .focus_ring(2.0, 1.0, p.accent_text)
        .fill(if on { p.selected } else { Color::TRANSPARENT })
        .hover(p.selected)
        .on_press_tx(press)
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

#[cfg(not(feature = "local-only"))]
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

pub(super) const ONLY_WHEN_ASKED: &str = "Only when asked";
pub(super) const QUIET_HINTS: &str = "Quiet hints";

fn spelling_other_apps(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(toggle_row(
        p,
        "spelling-other-apps",
        title,
        "gram checks spelling on this computer. When a suggestion appears, make the change yourself or keep typing.",
        model.info.config.live_spelling_other_apps,
        SettingsChange::LiveSpellingOtherApps,
    ))
}

fn how_much_help(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let on = model.info.config.always_on;
    let pick = |value: bool| {
        move |model: &mut Model, _: &mut rune::Tx| {
            model.set_assistance(value);
        }
    };
    Some(
        col()
            .key("how-much-help")
            .gap(8.0)
            .padding(12.0)
            .radius(10.0)
            .fill(p.surface)
            .border(1.0, p.border)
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
                        ONLY_WHEN_ASKED,
                        "Run a full check only when you press a shortcut.",
                        !on,
                        pick(false),
                    ))
                    .child(choice(
                        p,
                        "help-quiet".into(),
                        QUIET_HINTS,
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
        #[cfg(not(feature = "local-only"))]
        provider => format!("Rewrite provider: {}.", provider.label()),
        #[cfg(feature = "local-only")]
        _ => "On this computer.".to_owned(),
    };
    let row = setting_row(
        p,
        "rewrite-where",
        title,
        &line,
        button(
            p,
            "change-provider".into(),
            if LOCAL_ONLY {
                "Local model in Advanced"
            } else {
                "Change in Advanced"
            },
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
                        "gram never reads text in these apps, even when you press a shortcut."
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

fn can_run_setup_again(model: &Model) -> bool {
    let view = &model.info.setup;
    !model.onboarding.shows_sheet() && !view.guided && !view.steps.is_empty()
}

/// The guided steps again, starting at Welcome and Practice.
fn run_setup_again(title: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(col().pt(12.0).child(setting_row(
        p,
        "run-setup",
        title,
        "Walk through the setup steps one at a time.",
        button(p, "run-setup-again".into(), "Run setup", |model, tx| {
            model.onboarding_run_again(tx);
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

fn correction_engine(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    let info = &model.info;
    let selected = info.config.correction_engine;
    let download = &info.rewrite.download;
    let name = |engine: CorrectionEngine| match engine {
        CorrectionEngine::Fast => "Fast, works offline",
        CorrectionEngine::LocalLlm => "Local AI model, works offline, slower",
        #[cfg(not(feature = "local-only"))]
        CorrectionEngine::Provider => "Rewrite provider",
        #[cfg(feature = "local-only")]
        CorrectionEngine::Provider => "Local AI model",
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => engine.label(),
    };
    let description = |engine: CorrectionEngine| {
        match engine {
        CorrectionEngine::Fast => "Built-in offline grammar and spelling (~60–250 ms).".to_owned(),
        CorrectionEngine::LocalLlm if info.rewrite.model_installed => {
            "Qwen3.5-0.8B runs on this computer. gram checks its answer and applies only small corrections.".to_owned()
        }
        CorrectionEngine::LocalLlm => match download {
            LocalDownloadState::Downloading { done, total } => {
                format_download_progress(*done, *total)
            }
            LocalDownloadState::Failed(message) => format!("Download failed: {message}"),
            LocalDownloadState::Idle if LOCAL_ONLY => "Download Qwen3.5-0.8B under Local model to use it.".to_owned(),
            LocalDownloadState::Idle => "Qwen3.5-0.8B is not downloaded yet.".to_owned(),
        },
#[cfg(feature = "local-only")]
CorrectionEngine::Provider => String::new(),
#[cfg(not(feature = "local-only"))]
CorrectionEngine::Provider => format!(
            "Uses the Rewrite provider below ({}). gram checks its answer and applies only small corrections.",
            info.rewrite.provider.label()
        ),
        #[cfg(feature = "hex-spike")]
        CorrectionEngine::Hex => engine.label().to_owned(),
    }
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
                .children(
                    CorrectionEngine::ALL
                        .into_iter()
                        .filter(|engine| !LOCAL_ONLY || *engine != CorrectionEngine::Provider)
                        .map(|engine| {
                            choice(
                                p,
                                format!("correction-engine-{}", engine.id()),
                                name(engine),
                                &description(engine),
                                engine == selected,
                                move |model: &mut Model, _| {
                                    model.change(SettingsChange::CorrectionEngine(engine));
                                },
                            )
                        }),
                ),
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

#[cfg(not(feature = "local-only"))]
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

#[cfg(not(feature = "local-only"))]
fn endpoint(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(rewrite::endpoint(model, p, title))
}

#[cfg(not(feature = "local-only"))]
fn model_name(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(rewrite::model_name(model, p, title))
}

#[cfg(not(feature = "local-only"))]
fn api_key(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(rewrite::api_key(model, p, title))
}

#[cfg(not(feature = "local-only"))]
fn opencode(_: &'static str, _: &Model, p: Palette) -> Option<El> {
    Some(rewrite::opencode(p))
}

fn local_model(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(rewrite::local_model(model, p, title))
}

fn idle_unload(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(rewrite::idle(model, p, title))
}

fn rewrite_error(_: &'static str, model: &Model, p: Palette) -> Option<El> {
    model
        .list_error
        .as_deref()
        .map(|error| pages::error_line(p, "rewrite-error", Some(error)))
}

fn settings_file(title: &'static str, model: &Model, p: Palette) -> Option<El> {
    Some(
        col()
            .key("config-path")
            .py(12.0)
            .gap(4.0)
            .child(subhead(p, "settings-file-heading", title))
            .child(note(
                p,
                "settings-file-description",
                "gram applies edits to this file as you save.".into(),
            ))
            .child(
                text(model.info.config_path.clone())
                    .key("settings-file-path")
                    .font(UI)
                    .color(p.text)
                    .wrap_anywhere(),
            ),
    )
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
        let mut ids = HashSet::new();
        for section in &SECTIONS {
            for entry in section.entries {
                assert!(
                    titles.insert(entry.title),
                    "{} is listed twice",
                    entry.title
                );
                assert!(ids.insert(entry.id), "duplicate entry key {}", entry.id);
            }
        }
    }
}
