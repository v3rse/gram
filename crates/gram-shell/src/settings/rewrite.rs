//! Settings → Rewrite: the Provider, its key, and the local model's files.

use rune::{Color, El, ScrollSpec, Tx, col, row, text};

use super::{DESCRIPTION, ITEM_TITLE, Model, Palette, RewriteChoice, UI, button, pages};

pub(super) fn page(model: &Model, p: Palette) -> El {
    let provider = model.info.rewrite.provider;
    let mut column = col()
        .key("rewrite")
        .gap(16.0)
        .grow(1.0)
        .min_h(0.0)
        .child(providers(model, p));
    column = match provider {
        RewriteChoice::Local => column.child(local_model(model, p)).child(idle(model, p)),
        RewriteChoice::OpenCode => column.child(opencode(p)).child(model_name(model, p)),
        _ => column
            .child(endpoint(model, p))
            .child(model_name(model, p))
            .child(api_key(model, p)),
    };
    column
        .child(pages::error_line(
            p,
            "rewrite-error",
            model.list_error.as_deref(),
        ))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
}

fn providers(model: &Model, p: Palette) -> El {
    let selected = model.info.rewrite.provider;
    col()
        .key("providers")
        .role("radiogroup")
        .label("Provider")
        .gap(2.0)
        .child(text("Provider").font(ITEM_TITLE).color(p.text))
        .children(RewriteChoice::ALL.map(|choice| {
            let on = choice == selected;
            row()
                .key(format!("provider-{}", choice.id()))
                .role("radio")
                .label(choice.label())
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(10.0)
                .items_center()
                .radius(6.0)
                .fill(if on { p.selected } else { Color::TRANSPARENT })
                .hover(p.selected)
                .on_press(move |model: &mut Model| model.choose_provider(choice))
                .child(
                    text(choice.label())
                        .font(UI)
                        .color(if on { p.accent_text } else { p.text })
                        .a11y_hidden(),
                )
        }))
}

fn local_model(model: &Model, p: Palette) -> El {
    let view = &model.info.rewrite;
    let present = view.model_installed || view.model_bytes > 0;
    let status = if !present {
        "Not downloaded".to_owned()
    } else if view.model_installed {
        format!("Ready · {:.1} MB", megabytes(view.model_bytes))
    } else {
        format!("On this computer · {:.1} MB", megabytes(view.model_bytes))
    };
    let mut control = row()
        .gap(12.0)
        .items_center()
        .child(text(status).key("model-status").font(UI).color(p.text));
    if present {
        control = control.child(button(
            p,
            "delete-model".into(),
            "Delete model",
            |model: &mut Model, _: &mut Tx| model.delete_local_model(),
        ));
    }
    super::setting_row(
        p,
        "local-model",
        "Local model",
        "Qwen3.5-0.8B, downloaded only after you agree.",
        control,
    )
}

fn megabytes(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000.0
}

fn idle(model: &Model, p: Palette) -> El {
    let current = model.info.rewrite.idle_minutes;
    let shown = if current == 0 {
        "Never".to_owned()
    } else {
        format!("{current} min")
    };
    super::setting_row(
        p,
        "idle-unload",
        "Idle unload",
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

fn opencode(p: Palette) -> El {
    text("OpenCode uses the app signed in on this computer. gram does not store a key for it.")
        .key("opencode-note")
        .font(UI)
        .color(p.muted)
}

fn endpoint(model: &Model, p: Palette) -> El {
    let current = if model.info.rewrite.endpoint.is_empty() {
        "Default endpoint".to_owned()
    } else {
        model.info.rewrite.endpoint.clone()
    };
    super::setting_row(
        p,
        "endpoint",
        "Endpoint",
        "Leave this empty to use the provider's own address.",
        col()
            .gap(6.0)
            .child(
                text(current)
                    .key("endpoint-current")
                    .font(UI)
                    .color(p.muted),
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

fn model_name(model: &Model, p: Palette) -> El {
    let current = if model.info.rewrite.model.is_empty() {
        "No model name yet".to_owned()
    } else {
        model.info.rewrite.model.clone()
    };
    super::setting_row(
        p,
        "model-name",
        "Model",
        "The name this provider expects.",
        col()
            .gap(6.0)
            .child(text(current).key("model-current").font(UI).color(p.muted))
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

fn api_key(model: &Model, p: Palette) -> El {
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
                        text("No system keyring is available. Save this key in a file only you can read?")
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
        "API key",
        "gram stores this outside the settings file.",
        column,
    )
}
