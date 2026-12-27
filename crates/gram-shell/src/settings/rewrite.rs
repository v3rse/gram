//! The Rewrite Provider, its key, and the local model's files. Settings → Advanced shows them.

use rune::{El, Tx, col, el, row, text};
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
                .border(1.0, if on { p.accent } else { p.border })
                .fill(if on { p.selected } else { Color::TRANSPARENT })
                .hover(p.selected)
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

/// The same optional download on the last Mac setup sheet and in Help.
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
        .child(
            text("Local Rewrite (optional)")
                .font(ITEM_TITLE)
                .color(p.text),
        );
    let (description, action) = if view.model_installed {
        ("Installed. Rewrite runs on this computer.".to_owned(), None)
    } else if let LocalDownloadState::Downloading { done, total } = view.download {
        let cancel = |model: &mut Model, _: &mut Tx| model.cancel_local_model_download();
        (
            format_download_progress(done, total),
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
                "Rewrite offline with {} (about {} MB). Fix works without this download.",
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

pub(super) fn local_model(model: &Model, p: Palette, title: &str) -> El {
    let view = &model.info.rewrite;
    let present = view.model_installed || view.model_bytes > 0;
    let mut control = row().gap(12.0).items_center();
    let extra = match &view.download {
        LocalDownloadState::Downloading { done, total } if !view.model_installed => {
            let status = if *total > 0 {
                format!("{}%", view.download.percent())
            } else {
                "Starting…".to_owned()
            };
            control = control
                .child(text(status).key("model-status").font(UI).color(p.text))
                .child(button(
                    p,
                    "cancel-download".into(),
                    "Cancel",
                    |model: &mut Model, _: &mut Tx| model.cancel_local_model_download(),
                ));
            Some(
                row()
                    .key("model-download-progress")
                    .pb(10.0)
                    .gap(12.0)
                    .items_center()
                    .child(download_progress_bar(p, *done, *total))
                    .child(
                        text(format_download_progress(*done, *total))
                            .font(DESCRIPTION)
                            .color(p.muted),
                    ),
            )
        }
        LocalDownloadState::Failed(message) if !view.model_installed => {
            control = control
                .child(
                    text("Download failed")
                        .key("model-status")
                        .font(UI)
                        .color(p.danger),
                )
                .child(primary_button(
                    p,
                    "download-model".into(),
                    "Retry download",
                    |model: &mut Model, _: &mut Tx| model.download_local_model(),
                ));
            if present {
                control = control.child(button(
                    p,
                    "delete-model".into(),
                    "Delete model",
                    |model: &mut Model, _: &mut Tx| model.delete_local_model(),
                ));
            }
            Some(
                col().pb(10.0).child(
                    text(message.clone())
                        .key("model-download-error")
                        .font(DESCRIPTION)
                        .color(p.danger)
                        .wrap(),
                ),
            )
        }
        _ => {
            let status = if !present {
                "Not downloaded".to_owned()
            } else if view.model_installed {
                format!("Ready · {:.1} MB", megabytes(view.model_bytes))
            } else {
                format!("On this computer · {:.1} MB", megabytes(view.model_bytes))
            };
            control = control.child(text(status).key("model-status").font(UI).color(p.text));
            if !view.model_installed {
                control = control.child(primary_button(
                    p,
                    "download-model".into(),
                    "Download model",
                    |model: &mut Model, _: &mut Tx| model.download_local_model(),
                ));
            }
            if present {
                control = control.child(button(
                    p,
                    "delete-model".into(),
                    "Delete model",
                    |model: &mut Model, _: &mut Tx| model.delete_local_model(),
                ));
            }
            None
        }
    };
    let mut section = col().key("local-model").child(
        row()
            .min_h(60.0)
            .py(8.0)
            .items_center()
            .justify_between()
            .gap(24.0)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(title.to_owned()).font(ITEM_TITLE).color(p.text))
                    .child(
                        text("Qwen3.5-0.8B and runtime (~570 MB), runs offline on this computer.")
                            .font(DESCRIPTION)
                            .color(p.faint)
                            .wrap(),
                    ),
            )
            .child(control),
    );
    if let Some(extra) = extra {
        section = section.child(extra);
    }
    section.child(el().h(1.0).fill(p.border).a11y_hidden())
}

fn megabytes(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000.0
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
