//! The Dictionary, Privacy and About pages.

use gram_core::{Config, app_ids_match, friendly_app_name, is_protectable_word, known_app_name};
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};

use super::{
    DESCRIPTION, DISPLAY, ITEM_TITLE, Model, OpenApp, Palette, THIRD_PARTY_LICENSES, UI, button,
    setting_row,
};

pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");
const LICENCE: &str = "Apache-2.0";
/// The tallest the open-window list grows before it scrolls: five rows.
/// A list never shrinks below two rows, whatever else the page holds.
const LIST_MIN_HEIGHT: f32 = 120.0;
pub(super) const PICKER_MAX_HEIGHT: f32 = 5.0 * 34.0;

/// One app on the Blocklist. Only IDs known to belong to one app (such as KeePassXC's short name
/// and its window class) share a row, so Settings shows it once and removes every one of its IDs
/// together. Any other ID is its own row, even when another ID ends in the same word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BlockedApp {
    pub(super) name: String,
    /// What the row is keyed by: the known app's name, or the ID itself.
    pub(super) key: String,
    pub(super) ids: Vec<String>,
}

/// The Blocklist as Settings shows it: one row per app, sorted by name then ID.
pub(super) fn blocked_apps(config: &Config) -> Vec<BlockedApp> {
    let mut apps: Vec<BlockedApp> = Vec::new();
    let mut ids: Vec<&String> = config.blocklist.iter().collect();
    ids.sort();
    for id in ids {
        let known = known_app_name(id);
        let same_app = |app: &BlockedApp| match known {
            Some(name) => app.key == name.to_lowercase(),
            None => app.ids.iter().any(|other| app_ids_match(other, id)),
        };
        match apps.iter_mut().find(|app| same_app(app)) {
            Some(app) => app.ids.push(id.clone()),
            None => apps.push(BlockedApp {
                name: friendly_app_name(id),
                key: known.map_or_else(|| id.to_lowercase(), str::to_lowercase),
                ids: vec![id.clone()],
            }),
        }
    }
    apps.sort_by(|a, b| (a.name.to_lowercase(), &a.key).cmp(&(b.name.to_lowercase(), &b.key)));
    apps
}

/// Check what the user typed is a Dictionary word gram can protect in full, as `config.toml`
/// needs. The message never quotes it.
pub(super) fn dictionary_word(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("A Dictionary word cannot be empty.".into());
    }
    if input.contains(char::is_whitespace) {
        return Err("A Dictionary word is one word, with no spaces.".into());
    }
    if !is_protectable_word(input) {
        return Err("A Dictionary word uses letters and digits, with ' or - between them.".into());
    }
    Ok(input.to_owned())
}

/// Check what the user typed is an app ID. Window classes may hold spaces. The message never
/// quotes it.
pub(super) fn app_id(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("An app class cannot be empty.".into());
    }
    if input.contains(char::is_control) {
        return Err("An app class is one line of text.".into());
    }
    Ok(input.to_owned())
}

/// A single-line field in the OpenCode look. `edit` picks the model's edit buffer.
pub(super) fn field(
    p: Palette,
    key: &str,
    placeholder: &str,
    value: &TextEdit,
    on_edit: fn(&mut Model) -> &mut TextEdit,
    on_submit: fn(&mut Model),
    width: f32,
) -> El {
    field_row(
        p,
        key,
        width,
        text_input(value, UI)
            .single_line()
            .key(format!("{key}-field"))
            .label(placeholder)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(p.text)
            .placeholder(placeholder, p.faint)
            .caret(p.text, p.selected)
            .on_edit(move |model: &mut Model| on_edit(model))
            .on_submit(move |model: &mut Model, _: &mut Tx| on_submit(model)),
    )
}

/// The API key field. The value is masked on screen and omitted from the accessibility tree.
pub(super) fn secret_field(
    p: Palette,
    key: &str,
    placeholder: &str,
    value: &TextEdit,
    on_edit: fn(&mut Model) -> &mut TextEdit,
    on_submit: fn(&mut Model),
    width: f32,
) -> El {
    field_row(
        p,
        key,
        width,
        text_input(value, UI)
            .secure()
            .single_line()
            .key(format!("{key}-field"))
            .label(placeholder)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .color(p.text)
            .placeholder(placeholder, p.faint)
            .caret(p.text, p.selected)
            .on_edit(move |model: &mut Model| on_edit(model))
            .on_submit(move |model: &mut Model, _: &mut Tx| on_submit(model)),
    )
}

fn field_row(p: Palette, key: &str, width: f32, input: El) -> El {
    row()
        .key(key)
        .role("textbox")
        .w(width)
        .h(32.0)
        .px(10.0)
        .items_center()
        .radius(6.0)
        .border(1.0, p.border)
        .child(input)
}

fn remove_button(
    p: Palette,
    key: String,
    what: &str,
    on_press: impl Fn(&mut Model) + 'static,
) -> El {
    let label = format!("Remove {what}");
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(28.0)
        .px(12.0)
        .items_center()
        .radius(6.0)
        .border(1.0, p.border)
        .hover(p.selected)
        .on_press(on_press)
        .child(text("Remove").font(UI).color(p.danger).a11y_hidden())
}

pub(super) fn error_line(p: Palette, key: &str, error: Option<&str>) -> El {
    match error {
        Some(error) => text(error.to_owned())
            .key(key)
            .role("alert")
            .font(UI)
            .color(p.danger),
        None => el().h(0.0),
    }
}

fn scrolling(list: El) -> El {
    list.scroll(ScrollSpec {
        stick_bottom: false,
    })
    .grow(1.0)
    .min_h(LIST_MIN_HEIGHT)
}

pub(super) fn dictionary(model: &Model, p: Palette) -> El {
    let mut words: Vec<&String> = model.info.config.dictionary.iter().collect();
    words.sort();
    let mut list = col().key("dictionary-list").gap(0.0);
    if words.is_empty() {
        list = list.child(
            text("No words yet. Add a name, a product or a term gram should leave alone.")
                .key("dictionary-empty")
                .font(UI)
                .color(p.faint),
        );
    }
    for word in words {
        let remove = word.clone();
        list = list.child(setting_row(
            p,
            &format!("word-{word}"),
            word,
            "gram never changes this word.",
            remove_button(
                p,
                format!("remove-word-{word}"),
                word,
                move |model: &mut Model| {
                    model.remove_dictionary_word(remove.clone());
                },
            ),
        ));
    }
    col()
        .key("dictionary")
        .gap(12.0)
        .grow(1.0)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(field(
                    p,
                    "dictionary-input",
                    "Add a word",
                    &model.dictionary_input,
                    |model| &mut model.dictionary_input,
                    Model::add_dictionary_word,
                    280.0,
                ))
                .child(button(p, "dictionary-add".into(), "Add", |model, _| {
                    model.add_dictionary_word();
                })),
        )
        .child(error_line(
            p,
            "dictionary-error",
            model.list_error.as_deref(),
        ))
        .child(scrolling(list))
}

pub(super) fn privacy(model: &Model, p: Palette) -> El {
    let config = &model.info.config;
    let mut list = col().key("blocklist").gap(0.0);
    let apps = blocked_apps(config);
    if apps.is_empty() {
        list = list.child(
            text("No apps are blocked. Password fields are still never read.")
                .key("blocklist-empty")
                .font(UI)
                .color(p.faint),
        );
    }
    for app in apps {
        let key = app.key.clone();
        let ids = app.ids.clone();
        list = list.child(setting_row(
            p,
            &format!("blocked-{key}"),
            &app.name,
            &app.ids.join(", "),
            remove_button(
                p,
                format!("unblock-{key}"),
                &app.name,
                move |model: &mut Model| {
                    model.unblock_apps(ids.clone());
                },
            ),
        ));
    }

    let mut page = col()
        .key("privacy")
        .gap(12.0)
        .grow(1.0)
        .child(rules(p))
        .child(
            col()
                .gap(2.0)
                .child(text("Blocklist").font(ITEM_TITLE).color(p.text))
                .child(
                    text(
                        "gram never reads these apps, whether you press a key or Always-on is on.",
                    )
                    .font(DESCRIPTION)
                    .color(p.faint),
                ),
        )
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(field(
                    p,
                    "app-input",
                    "App class, such as org.keepassxc.KeePassXC",
                    &model.app_input,
                    |model| &mut model.app_input,
                    Model::add_typed_app,
                    340.0,
                ))
                .child(button(p, "app-add".into(), "Add", |model, _| {
                    model.add_typed_app();
                }))
                .child(button(
                    p,
                    "app-pick".into(),
                    "Pick an open window",
                    |model, _| model.start_picking(),
                )),
        )
        .child(error_line(
            p,
            "blocklist-error",
            model.list_error.as_deref(),
        ));
    if model.picking {
        page = page.child(picker(model, p));
    }
    page.child(scrolling(list))
}

fn picker(model: &Model, p: Palette) -> El {
    let mut panel = col()
        .key("app-picker")
        .gap(2.0)
        .padding(8.0)
        .radius(8.0)
        .border(1.0, p.border);
    match &model.info.open_apps {
        None => {
            panel = panel.child(
                text("Looking at your open windows…")
                    .key("picker-loading")
                    .font(UI)
                    .color(p.faint),
            );
        }
        Some(Err(error)) => {
            panel = panel.child(
                text(error.clone())
                    .key("picker-error")
                    .role("alert")
                    .font(UI)
                    .color(p.danger),
            );
        }
        Some(Ok(apps)) => {
            let open: Vec<&OpenApp> = apps
                .iter()
                .filter(|app| !model.info.config.blocks(&app.id))
                .collect();
            if open.is_empty() {
                let line = if apps.is_empty() {
                    "No windows are open."
                } else {
                    "Every open app is already on the Blocklist."
                };
                panel = panel.child(text(line).key("picker-empty").font(UI).color(p.faint));
            }
            // A long list scrolls inside the panel, so it never pushes the Blocklist out of
            // the window.
            let mut rows = col()
                .key("picker-list")
                .gap(2.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .max_h(PICKER_MAX_HEIGHT);
            for app in open {
                let id = app.id.clone();
                rows = rows.child(
                    row()
                        .key(format!("pick-{}", app.id))
                        .role("button")
                        .label(format!("Block {}", app.name))
                        .focusable(true)
                        .h(32.0)
                        .px(8.0)
                        .gap(12.0)
                        .items_center()
                        .radius(6.0)
                        .hover(p.selected)
                        .on_press(move |model: &mut Model| model.pick_app(id.clone()))
                        .child(text(app.name.clone()).font(UI).color(p.text).a11y_hidden())
                        .child(
                            text(app.id.clone())
                                .font(DESCRIPTION)
                                .color(p.faint)
                                .a11y_hidden(),
                        ),
                );
            }
            panel = panel.child(rows);
        }
    }
    panel
}

/// What gram does whatever the Blocklist says. These cannot be changed.
fn rules(p: Palette) -> El {
    let rule = |key: &str, line: &str| {
        row()
            .key(key)
            .gap(8.0)
            .child(text("•").font(UI).color(p.faint).a11y_hidden())
            .child(text(line.to_owned()).font(UI).color(p.muted).wrap())
    };
    col()
        .key("rules")
        .gap(4.0)
        .child(text("Always true").font(ITEM_TITLE).color(p.text))
        .child(rule(
            "rule-passwords",
            "Password fields are never read, in any app.",
        ))
        .child(rule(
            "rule-triggers",
            "gram reads text only when you press a gram key, or while Always-on is on.",
        ))
        .child(rule("rule-telemetry", "There is no telemetry."))
}

pub(super) fn about(p: Palette) -> El {
    let credit = |key: &str, title: &str, line: &str| {
        col()
            .key(key)
            .gap(2.0)
            .child(text(title.to_owned()).font(ITEM_TITLE).color(p.text))
            .child(text(line.to_owned()).font(UI).color(p.muted).wrap())
    };
    col()
        .key("about")
        .gap(16.0)
        .child(
            row()
                .key("about-brand")
                .gap(14.0)
                .items_center()
                .pb(4.0)
                .child(crate::icon::brand_mark(48.0))
                .child(
                    col()
                        .gap(2.0)
                        .child(text("gram").font(DISPLAY).color(p.text))
                        .child(text("Writing assistant").font(UI).color(p.muted)),
                ),
        )
        .child(
            col()
                .child(setting_row(
                    p,
                    "about-version",
                    "Version",
                    "The gram you are running.",
                    text(VERSION).key("version").font(UI).color(p.text),
                ))
                .child(setting_row(
                    p,
                    "about-licence",
                    "Licence",
                    "gram is free software.",
                    text(LICENCE).key("licence").font(UI).color(p.text),
                )),
        )
        .child(
            col()
                .key("credits")
                .gap(12.0)
                .child(text("Credits").font(ITEM_TITLE).color(p.text))
                .child(credit(
                    "credit-proofbird",
                    "Proofbird",
                    "Grammar Corrections come from the Proofbird GECToR model (English), \
                     copyright 2026 Patrick Andrew Hartnett, under Apache-2.0. proofbird.app",
                ))
                .child(credit(
                    "credit-wikipedia",
                    "Wikipedia",
                    "Proofbird was trained on text that includes Wikipedia (© Wikipedia \
                     contributors, CC BY-SA 4.0). creativecommons.org/licenses/by-sa/4.0",
                ))
                .child(credit(
                    "credit-spelling",
                    "Harper and Rune",
                    "Spelling comes from Harper (Apache-2.0). gram draws its windows with Rune (MIT).",
                )),
        )
        .child(setting_row(
            p,
            "about-third-party",
            "Third-party licences",
            "The licences of every package gram is built from, with Proofbird's notice.",
            button(
                p,
                "copy-licences".into(),
                "Copy licences",
                |_: &mut Model, tx: &mut Tx| tx.copy(THIRD_PARTY_LICENSES.to_owned()),
            ),
        ))
}
