//! The Rewrite Provider, its key, and the local model's files. Settings → Models shows them.

use super::onboarding::press_on_enter;
use gram_core::LocalModelTier;
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};
#[cfg(not(feature = "local-only"))]
use {super::RewriteChoice, rune::Color};

use super::{
    DESCRIPTION, ITEM_TITLE, LocalDownloadState, Model, Palette, UI, button, download_progress_bar,
    format_download_progress, pages, primary_button,
};

#[cfg(not(feature = "local-only"))]
pub(super) fn providers(model: &Model, p: Palette, title: &str) -> El {
    let selected = model.info.rewrite.provider;
    let choices = row()
        .flex_wrap()
        .gap(6.0)
        .children(RewriteChoice::ALL.map(|choice| {
            let on = choice == selected;
            row()
                .key(format!("provider-{}", choice.id()))
                .role("radio")
                .label(choice.label())
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(12.0)
                .items_center()
                .radius(6.0)
                .border(1.0, if on { p.accent_text } else { p.control })
                .fill(if on { p.selected } else { Color::TRANSPARENT })
                .hover(p.hover(on))
                .on_press(move |model: &mut Model| model.choose_provider(choice))
                .child(
                    text(choice.label())
                        .font(UI)
                        .color(if on { p.accent_text } else { p.text })
                        .a11y_hidden(),
                )
        }));
    col()
        .key("providers")
        .role("radiogroup")
        .label(title)
        .gap(8.0)
        .child(
            text(title.to_owned())
                .role("heading")
                .level(2)
                .font(ITEM_TITLE)
                .color(p.text),
        )
        .child(choices)
}

/// Download status and actions in Help on macOS.
pub(super) fn setup_offer(model: &Model, p: Palette) -> Option<El> {
    let view = &model.info.rewrite;
    if !model.guided_accessibility_setup || view.provider != super::RewriteChoice::Local {
        return None;
    }

    let mut card = col()
        .key("setup-rewrite")
        .w_full()
        .gap(6.0)
        .padding(12.0)
        .radius(8.0)
        .fill(p.input_bg)
        .border(1.0, p.border)
        .child(text("Local AI").font(ITEM_TITLE).color(p.text));
    let (description, action) = if view.model_installed {
        (
            "Installed. Local AI runs on this computer.".to_owned(),
            None,
        )
    } else if let LocalDownloadState::Downloading { done, total } = view.download {
        let cancel = |model: &mut Model, _: &mut Tx| model.cancel_local_model_download();
        (
            format_download_progress(view.local_model, done, total),
            Some(super::onboarding::press_on_enter(
                button(p, "setup-cancel-download".into(), "Cancel", cancel),
                cancel,
            )),
        )
    } else {
        let offer = view.offer.as_ref()?;
        let label = if let LocalDownloadState::Failed(message) = &view.download {
            card = card.child(
                text(message.clone())
                    .role("alert")
                    .font(DESCRIPTION)
                    .color(p.danger)
                    .wrap(),
            );
            "Retry download"
        } else {
            "Download model"
        };
        let download = |model: &mut Model, _: &mut Tx| model.download_local_model();
        (
            format!(
                "Use {} (about {} MB) for local AI. Practice works without this download.",
                offer.name,
                offer.bytes.div_ceil(1_000_000)
            ),
            Some(super::onboarding::press_on_enter(
                button(p, "setup-download".into(), label, download),
                download,
            )),
        )
    };
    Some(
        card.child(
            row()
                .items_center()
                .gap(12.0)
                .child(
                    text(description)
                        .key("setup-rewrite-status")
                        .role("status")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(DESCRIPTION)
                        .color(p.muted)
                        .wrap(),
                )
                .children(action),
        ),
    )
}

pub(super) fn model_key(tier: LocalModelTier) -> String {
    format!("local-model-{}", tier.id())
}

fn select_tier(model: &mut Model, tier: LocalModelTier) {
    if model.info.rewrite.local_model != tier {
        model.list_error = None;
        model.change(super::SettingsChange::LocalModel(tier));
    }
}

// Keep the action on the tier list's right edge as the download size arrives.
fn model_action_row() -> El {
    row()
        .w_full()
        .min_h(30.0)
        .gap(12.0)
        .items_center()
        .justify_between()
}

pub(super) fn model_picker(model: &Model, p: Palette, title: &str) -> El {
    let view = &model.info.rewrite;
    // Setup uses one tab stop per radio group. Settings tabs through every control.
    let setup = model.onboarding.step() == gram_core::OnboardingStep::Model;
    let choices = col()
        .key("model-tiers")
        .role("radiogroup")
        .label(title)
        .gap(6.0)
        .children(LocalModelTier::ALL.map(|tier| {
            let on = view.local_model == tier;
            let ready = if view.ready_models.contains(&tier) {
                " · Ready"
            } else {
                ""
            };
            let select = move |model: &mut Model, _: &mut Tx| select_tier(model, tier);
            press_on_enter(
                super::sections::choice(
                    p,
                    model_key(tier),
                    &format!(
                        "{} · {} · {}{ready}",
                        tier.label(),
                        tier.model_name(),
                        tier.size_label()
                    ),
                    tier.description(),
                    on,
                    select,
                )
                .tab_index(if on || !setup { 0 } else { -1 }),
                select,
            )
        }))
        .on_key(|model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
            if tx.key_repeat()
                || event.mods.shift
                || event.mods.ctrl
                || event.mods.alt
                || event.mods.cmd
            {
                return false;
            }
            let tiers = LocalModelTier::ALL;
            let offset = match event.key {
                Key::Left | Key::Up => tiers.len() - 1,
                Key::Right | Key::Down => 1,
                _ => return false,
            };
            let Some(current) = tiers
                .iter()
                .position(|tier| tx.focused() == Some(model_key(*tier).as_str()))
            else {
                return false;
            };
            let next = tiers[(current + offset) % tiers.len()];
            select_tier(model, next);
            tx.focus_when_shown(model_key(next), true);
            true
        });
    let mut error = None;
    let mut control = model_action_row();
    if view.model_installed {
        control = control.child(
            text("Ready")
                .role("status")
                .key("model-status")
                .font(UI)
                .color(p.text),
        );
    } else if let LocalDownloadState::Downloading { done, total } = view.download {
        let cancel = |model: &mut Model, _: &mut Tx| model.cancel_local_model_download();
        control = control
            .child(
                col()
                    .shrink()
                    .gap(4.0)
                    .child(
                        text(format_download_progress(view.local_model, done, total))
                            .key("model-download-progress")
                            .role("status")
                            .font(DESCRIPTION)
                            .color(p.muted)
                            .wrap(),
                    )
                    .child(download_progress_bar(p, done, total)),
            )
            .child(press_on_enter(
                button(p, "cancel-download".into(), "Cancel", cancel),
                cancel,
            ));
    } else {
        let (status, action) = if let LocalDownloadState::Failed(message) = &view.download {
            error = Some(
                text(message.clone())
                    .key("model-download-error")
                    .role("alert")
                    .font(DESCRIPTION)
                    .color(p.danger)
                    .wrap_anywhere(),
            );
            ("Download failed", "Retry download")
        } else {
            ("Not downloaded", "Download model")
        };
        let status = match &view.offer {
            Some(offer) => format!(
                "{status} · {} MB to download",
                offer.bytes.div_ceil(1_000_000)
            ),
            None => status.to_owned(),
        };
        let download = |model: &mut Model, _: &mut Tx| model.download_local_model();
        control = control
            .child(
                text(status)
                    .key("model-status")
                    .role("status")
                    .font(UI)
                    .color(p.text)
                    .shrink()
                    .wrap(),
            )
            .child(press_on_enter(
                primary_button(p, "download-model".into(), action, download),
                download,
            ));
    }
    col()
        .w_full()
        .gap(8.0)
        .child(choices)
        .child(control)
        .children(error)
}

pub(super) fn local_model(model: &Model, p: Palette, title: &str) -> El {
    let view = &model.info.rewrite;
    let mut section = col()
        .key("local-model")
        .gap(8.0)
        .py(10.0)
        .child(text(title.to_owned()).font(ITEM_TITLE).color(p.text))
        .child(model_picker(model, p, title));
    if view.model_bytes > 0 || view.model_installed {
        section = section.child(
            model_action_row()
                .child(
                    text(format!(
                        "Models and runtime · {:.1} MB on disk",
                        view.model_bytes as f64 / 1_000_000.0
                    ))
                    .key("model-disk")
                    .font(DESCRIPTION)
                    .color(p.muted)
                    .shrink()
                    .wrap(),
                )
                .child(button(
                    p,
                    "delete-model".into(),
                    "Delete all models",
                    |model: &mut Model, _: &mut Tx| model.delete_local_model(),
                )),
        );
    }
    section.child(el().h(1.0).fill(p.border).a11y_hidden())
}

pub(super) fn idle(model: &Model, p: Palette, title: &str) -> El {
    let current = model.info.rewrite.idle_minutes;
    let shown = if current == 0 {
        "Never".to_owned()
    } else {
        format!("{current} min")
    };
    super::setting_row(
        p,
        "idle-unload",
        title,
        "How long the local model may sit unused. 0 keeps it loaded.",
        row()
            .gap(8.0)
            .items_center()
            .child(text(shown).key("idle-current").font(UI).color(p.text))
            .child(pages::field(
                p,
                "idle-input",
                "Minutes, or 0",
                &model.idle_input,
                |model| &mut model.idle_input,
                Model::save_idle,
                140.0,
            )),
    )
}

#[cfg(not(feature = "local-only"))]
pub(super) fn opencode(p: Palette) -> El {
    text("OpenCode uses the app signed in on this computer. gram does not store a key for it.")
        .key("opencode-note")
        .font(UI)
        .color(p.muted)
        .wrap()
}

#[cfg(not(feature = "local-only"))]
pub(super) fn endpoint(model: &Model, p: Palette, title: &str) -> El {
    let current = if model.info.rewrite.endpoint.is_empty() {
        "Default endpoint".to_owned()
    } else {
        model.info.rewrite.endpoint.clone()
    };
    super::setting_row(
        p,
        "endpoint",
        title,
        "Leave this empty to use the provider's own address.",
        col()
            .w(280.0)
            .gap(6.0)
            .child(
                text(current)
                    .key("endpoint-current")
                    .font(UI)
                    .color(p.muted)
                    .wrap_anywhere(),
            )
            .child(pages::field(
                p,
                "endpoint-input",
                "Endpoint",
                &model.endpoint_input,
                |model| &mut model.endpoint_input,
                Model::save_endpoint,
                280.0,
            )),
    )
}

#[cfg(not(feature = "local-only"))]
pub(super) fn model_name(model: &Model, p: Palette, title: &str) -> El {
    let opencode = model.info.rewrite.provider == RewriteChoice::OpenCode;
    let current = if !model.info.rewrite.model.is_empty() {
        model.info.rewrite.model.clone()
    } else if opencode {
        "OpenCode's default model".to_owned()
    } else {
        "No model name yet".to_owned()
    };
    let description = if opencode {
        "Optional. Leave this empty to use OpenCode's default model."
    } else {
        "The name this provider expects."
    };
    super::setting_row(
        p,
        "model-name",
        title,
        description,
        col()
            .w(280.0)
            .gap(6.0)
            .child(
                text(current)
                    .key("model-current")
                    .font(UI)
                    .color(p.muted)
                    .wrap_anywhere(),
            )
            .child(pages::field(
                p,
                "model-input",
                "Model name",
                &model.model_input,
                |model| &mut model.model_input,
                Model::save_model_name,
                280.0,
            )),
    )
}

#[cfg(not(feature = "local-only"))]
pub(super) fn api_key(model: &Model, p: Palette, title: &str) -> El {
    let view = &model.info.rewrite;
    let mut column = col().key("api-key-block").gap(6.0);
    if view.key_read_only {
        let variable = view.provider.env_var().unwrap_or("GRAM_API_KEY");
        column = column.child(
            text(format!("Using {variable}. This cannot be edited here."))
                .key("api-key-locked")
                .font(UI)
                .color(p.text),
        );
    } else {
        column = column.child(
            row()
                .gap(8.0)
                .items_center()
                .child(pages::secret_field(
                    p,
                    "api-key",
                    "API key",
                    &model.key_input,
                    |model| &mut model.key_input,
                    Model::save_api_key,
                    280.0,
                ))
                .child(button(
                    p,
                    "save-key".into(),
                    "Save key",
                    |model: &mut Model, _: &mut Tx| model.save_api_key(),
                )),
        );
        if model.confirm_file_key {
            column = column.child(
                col()
                    .key("file-key-consent")
                    .gap(6.0)
                    .child(
                        text(crate::platform::NO_SECRET_STORE_PROMPT)
                            .font(DESCRIPTION)
                            .color(p.text),
                    )
                    .child(
                        row()
                            .gap(8.0)
                            .child(button(
                                p,
                                "confirm-file-key".into(),
                                "Save to file",
                                |model: &mut Model, _: &mut Tx| model.confirm_api_key_file(),
                            ))
                            .child(button(
                                p,
                                "cancel-file-key".into(),
                                "Cancel",
                                |model: &mut Model, _: &mut Tx| model.cancel_file_key(),
                            )),
                    ),
            );
        }
        if view.key_present && view.key_line.is_empty() {
            column = column.child(
                text("A key is saved.")
                    .key("key-saved")
                    .font(DESCRIPTION)
                    .color(p.faint),
            );
        }
    }
    if !view.key_line.is_empty() {
        column = column.child(
            text(view.key_line.clone())
                .key("key-line")
                .font(DESCRIPTION)
                .color(p.muted),
        );
    }
    if !view.key_note.is_empty() {
        column = column.child(
            text(view.key_note.clone())
                .key("key-note")
                .font(DESCRIPTION)
                .color(p.muted),
        );
    }
    super::setting_row(
        p,
        "api-key-row",
        title,
        "gram stores this outside the settings file.",
        column,
    )
}
