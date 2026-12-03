use std::{collections::HashSet, ops::Range, sync::LazyLock};

use pulldown_cmark::{Event, Options, Parser, Tag};
use regex::Regex;

use crate::text::WORD;

static STRUCTURED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i:(?:[a-z][a-z0-9+.-]*://|mailto:|www\.)[^\s<>"\x60]+)"#,
        r"|[\p{L}\p{M}\p{N}.!#$%&'*+/=?^_{}|~-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)+",
        r"|(?i:\b(?:[a-z0-9-]+\.)+[a-z]{2,}(?:/[^\s<>`]+)?)",
        r"|(?:[+#−-]?\p{Sc}?|\p{Sc}[+−-])\p{N}+(?:[.,:/−-]\p{N}+)*(?:[eE][+−-]?\p{N}+)?(?:%|\p{Sc})?",
        r"|\b[\p{L}\p{N}]+(?:_[\p{L}\p{N}]+)+\b",
        r"|\b[\p{L}_][\p{L}\p{N}_]*\([^\s()]*\)",
    ))
    .unwrap()
});

static MARKERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]{0,3}(?:[#]{1,6}[ \t]+|>[ \t]*|[-+*][ \t]+|[0-9]+[.)][ \t]+)",
        r"|(?m)^[ \t]{0,3}\[[^\]\n]+\]:[^\n]*",
        r"|(?m)[ \t]+#+[ \t]*$",
        r"|\\[[:punct:]]|[`|*_~]|&(?:[a-zA-Z][a-zA-Z0-9]+|#[0-9]+|#x[0-9a-fA-F]+);",
    ))
    .unwrap()
});

/// A Dictionary entry as the matcher reads it: letters and digits, joined by single `'`, `’` or
/// `-`. Wider than `WORD`, so `teh2` is one token and is protected whole, not just its `teh`.
static ENTRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{M}\p{N}]+(?:['’\-][\p{L}\p{M}\p{N}]+)*").unwrap());

/// Whether the Dictionary can protect this entry in full. Settings refuses anything else, so an
/// entry it accepts is never protected only in part.
pub fn is_protectable_word(entry: &str) -> bool {
    ENTRY
        .find(entry)
        .is_some_and(|found| found.range() == (0..entry.len()))
}

pub(crate) struct ProtectedText(Vec<Range<usize>>);

impl ProtectedText {
    pub(crate) fn new(text: &str, dictionary: &HashSet<String>) -> Self {
        let mut spans: Vec<_> = STRUCTURED
            .find_iter(text)
            .map(|item| item.range())
            .collect();
        spans.extend(MARKERS.find_iter(text).map(|marker| marker.range()));
        spans.extend(
            Parser::new_ext(
                text,
                Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS,
            )
            .into_offset_iter()
            .filter_map(|(event, range)| match event {
                Event::Code(_)
                | Event::Html(_)
                | Event::InlineHtml(_)
                | Event::TaskListMarker(_)
                | Event::HardBreak
                | Event::Rule
                | Event::Start(
                    Tag::CodeBlock(_)
                    | Tag::Link { .. }
                    | Tag::Image { .. }
                    | Tag::Emphasis
                    | Tag::Strong
                    | Tag::Strikethrough
                    | Tag::Table(_),
                ) => Some(range),
                _ => None,
            }),
        );

        for token in ENTRY.find_iter(text) {
            if dictionary.contains(&token.as_str().to_lowercase()) {
                spans.push(token.range());
            }
        }

        let mut previous_name: Option<Range<usize>> = None;
        for word in WORD.find_iter(text) {
            let value = word.as_str();
            if dictionary.contains(&value.to_lowercase()) {
                spans.push(word.range());
            }
            if likely_name(value) {
                if let Some(previous) = &previous_name
                    && name_separator(&text[previous.end..word.start()])
                {
                    spans.push(previous.end..word.start());
                }
                spans.push(word.range());
                previous_name = Some(word.range());
            } else if !name_particle(value) {
                previous_name = None;
            }
        }

        // Union spans so one binary search covers even nested Markdown and URLs.
        spans.sort_unstable_by_key(|range| range.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for range in spans {
            if let Some(previous) = merged.last_mut()
                && range.start <= previous.end
            {
                previous.end = previous.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        Self(merged)
    }

    pub(crate) fn touches(&self, edit: &Range<usize>) -> bool {
        if edit.is_empty() {
            let i = self.0.partition_point(|span| span.end < edit.start);
            self.0.get(i).is_some_and(|span| span.start <= edit.start)
        } else {
            let i = self.0.partition_point(|span| span.end <= edit.start);
            self.0.get(i).is_some_and(|span| span.start < edit.end)
        }
    }
}

fn name_separator(gap: &str) -> bool {
    !gap.is_empty()
        && gap
            .split([' ', '\t'])
            .filter(|part| !part.is_empty())
            .all(name_particle)
}

fn name_particle(word: &str) -> bool {
    matches!(
        word,
        "al" | "bin"
            | "da"
            | "de"
            | "del"
            | "della"
            | "der"
            | "di"
            | "du"
            | "la"
            | "le"
            | "van"
            | "von"
    )
}

fn likely_name(word: &str) -> bool {
    // Protect capitalized and internally capitalized tokens, including a name
    // at the beginning of a sentence. Common sentence starters are exempt.
    // This is deliberately broad: any other capitalised token (`I'm`, `It's`,
    // a sentence-initial `Yesterday`) counts as a name, so an insertion right
    // after it is dropped. That costs little on the corpus and protects real
    // names. Do not tighten it without re-running the composed corpus and the
    // Protected samples (docs/correction-benchmark.md).
    const SENTENCE_STARTERS: &str = concat!(
        "A An And Are As At But By Can Could Did Do Does For Had Has Have He Her Here His ",
        "However I If In Is It Its May My No Not Of On Or Our Please She So Some That The ",
        "Their Them Then There These They This Those To Was We Were What When Where Which ",
        "Who Why Will With Would Yes You Your",
    );
    word.chars().any(char::is_uppercase) && !SENTENCE_STARTERS.split(' ').any(|start| start == word)
}
