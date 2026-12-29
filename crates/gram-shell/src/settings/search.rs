//! The search index is the public metadata on the section entries. Availability can depend
//! on Settings state, but no field value or drawn content participates in matching.

use rune::{El, Key, KeyEvent, Mods, ScrollSpec, TextEdit, Tx, col, row, text, text_input};

use super::{DESCRIPTION, ITEM_TITLE, Model, Page, Palette, RING_ROOM, UI, sections::Entry};

const FIELD: &str = "settings-search";

struct ResultRow {
    page: Page,
    entry: &'static Entry,
    description: &'static str,
}

impl ResultRow {
    fn key(&self) -> String {
        format!("search-result-{}", self.entry.id)
    }

    fn open(&self, model: &mut Model, tx: &mut Tx) {
        model.go_to(self.page, tx);
        model.search_destination = Some(self.entry.id);
        tx.focus_when_shown(destination_key(self.entry), true);
        tx.scroll_into_view(destination_key(self.entry));
    }
}

fn matches(model: &Model) -> impl Iterator<Item = ResultRow> + '_ {
    let query = model.search_input.text.trim().to_lowercase();
    let matches = Page::ALL.into_iter().flat_map(|page| {
        let section = page.section();
        let query = &query;
        section.entries.iter().filter_map(move |entry| {
            let metadata = entry.search.as_ref()?;
            let fields = [
                entry.title,
                metadata.description,
                metadata.keywords,
                section.title,
            ];
            let searchable = fields.join(" ").to_lowercase();
            (!query.is_empty()
                && query
                    .split_whitespace()
                    .all(|word| searchable.contains(word))
                && (entry.available)(model))
            .then_some(ResultRow {
                page,
                entry,
                description: metadata.description,
            })
        })
    });
    // Enter opens the first result. Put title matches first and preserve
    // sidebar order within each group.
    let (titles, related): (Vec<_>, Vec<_>) =
        matches.partition(|row| row.entry.title.to_lowercase().contains(&query));
    titles.into_iter().chain(related)
}

pub(super) fn active(model: &Model) -> bool {
    model.search_available() && !model.search_input.text.trim().is_empty()
}

fn clear(model: &mut Model, tx: &mut Tx) {
    model.search_input = TextEdit::new("");
    tx.focus_when_shown(format!("nav-{}", model.page.section().id), true);
}

pub(super) fn escape(model: &mut Model, event: &KeyEvent, tx: &mut Tx) -> bool {
    if event.key == Key::Escape
        && event.mods == Mods::default()
        && model.search_available()
        && !model.search_input.text.is_empty()
    {
        clear(model, tx);
        true
    } else {
        false
    }
}

fn input_key(model: &mut Model, event: &KeyEvent, tx: &mut Tx) -> bool {
    if escape(model, event, tx) {
        return true;
    }
    if event.key == Key::Down
        && event.mods == Mods::default()
        && let Some(result) = matches(model).next()
    {
        let key = result.key();
        tx.focus(&key, true);
        tx.scroll_into_view(key);
        return true;
    }
    false
}

pub(super) fn field(model: &Model, p: Palette) -> El {
    let clear_button = || {
        row()
            .key("clear-settings-search")
            .role("button")
            .label("Clear search")
            .focusable(true)
            .size(26.0, 26.0)
            .items_center()
            .justify_center()
            .radius(4.0)
            .hover(p.selected)
            .focus_ring(2.0, 0.0, p.accent_text)
            .on_press_tx(clear)
            .on_key(|model: &mut Model, event: &KeyEvent, tx: &mut Tx| {
                if event.key == Key::Enter && event.mods == Mods::default() {
                    clear(model, tx);
                    return true;
                }
                false
            })
            .child(text("×").font(ITEM_TITLE).color(p.text).a11y_hidden())
    };
    row()
        .key("settings-search-box")
        .role("textbox")
        .h(34.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .radius(6.0)
        .fill(p.input_bg)
        .border(1.0, p.control)
        .focus_ring_for(FIELD, 2.0, 1.0, p.accent_text)
        .child(
            text_input(&model.search_input, UI)
                .key(FIELD)
                .single_line()
                .label("Search settings")
                .placeholder("Search settings", p.faint)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .color(p.text)
                .caret(p.text, p.selected)
                .on_edit(|model: &mut Model| &mut model.search_input)
                .on_input_key(input_key)
                .on_submit(|model: &mut Model, tx| {
                    let first = matches(model).next();
                    if let Some(result) = first {
                        result.open(model, tx);
                    }
                }),
        )
        .children((!model.search_input.text.is_empty()).then(clear_button))
}

pub(super) fn results(model: &Model, p: Palette) -> El {
    let mut found = matches(model).peekable();
    if found.peek().is_none() {
        return col().px(RING_ROOM).child(
            text("No matching settings.")
                .key("settings-search-empty")
                .role("status")
                .font(UI)
                .color(p.muted),
        );
    }
    col()
        .key("settings-search-results")
        .role("list")
        .label("Search results")
        .focus_group()
        .grow(1.0)
        .min_h(0.0)
        .padding(RING_ROOM)
        .gap(6.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .children(found.map(|result| {
            let section = result.page.section().title;
            col()
                .key(result.key())
                .role("button")
                .label(format!("{}, {section}", result.entry.title))
                .description(result.description)
                .focusable(true)
                .padding(10.0)
                .gap(3.0)
                .radius(6.0)
                .border(1.0, p.control)
                .hover(p.selected)
                .focus_fill(p.selected)
                .focus_ring(2.0, 1.0, p.accent_text)
                .child(
                    text(result.entry.title)
                        .font(ITEM_TITLE)
                        .color(p.text)
                        .a11y_hidden(),
                )
                .child(text(section).font(DESCRIPTION).color(p.muted).a11y_hidden())
                .child(
                    text(result.description)
                        .font(DESCRIPTION)
                        .color(p.muted)
                        .wrap()
                        .a11y_hidden(),
                )
                .on_press_tx(move |model, tx| result.open(model, tx))
        }))
}

pub(super) fn destination_key(entry: &Entry) -> String {
    format!("settings-entry-{}", entry.id)
}
