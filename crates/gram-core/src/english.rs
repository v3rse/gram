//! English checks for sentence boundaries, capitalization and edits that can change meaning.

use std::ops::Range;

use crate::{
    Correction, PassageStart,
    text::{TOKEN, WORD},
};

const OPENING_MARKS: &[char] = &['"', '\'', '“', '‘', '(', '['];
const CLOSING_MARKS: &[char] = &['"', '\'', '”', '’', ')', ']', '*', '_'];

/// A first word whose capital could come from the start of the passage.
/// Other leading syntax can mark a boundary inside the passage itself.
pub(crate) fn initial_word(text: &str) -> Option<Range<usize>> {
    let word = TOKEN
        .find_iter(text)
        .find(|token| token.as_str().starts_with(char::is_alphabetic))?;
    text[..word.start()]
        .chars()
        .all(|ch| ch.is_whitespace() || OPENING_MARKS.contains(&ch))
        .then(|| word.range())
}

/// Derive a sentence position from the visible part of the field.
pub(crate) fn passage_start(
    field: &str,
    passage: Range<usize>,
    clipped_start: bool,
) -> PassageStart {
    if passage.start == 0 && !clipped_start {
        return PassageStart::Standalone;
    }
    let text = &field[passage.clone()];
    let Some(word) = initial_word(text) else {
        return PassageStart::Standalone;
    };
    if is_sentence_start(field, passage.start + word.start, clipped_start) {
        PassageStart::Standalone
    } else {
        PassageStart::MidSentence
    }
}

/// Use the same boundaries for a selected passage and a name in a whole field.
pub(crate) fn is_sentence_start(field: &str, word_start: usize, clipped_start: bool) -> bool {
    let prefix = field[..word_start].trim_end_matches(|ch: char| {
        (ch.is_whitespace() && !matches!(ch, '\n' | '\r')) || OPENING_MARKS.contains(&ch)
    });
    let before = prefix.trim_end_matches(CLOSING_MARKS);
    let last = before.split_whitespace().next_back().unwrap_or_default();
    (before.is_empty() && !clipped_start)
        || before.ends_with(['!', '?', '\n', '\r'])
        || (before.ends_with('.') && !is_abbreviation(last, &field[word_start..]))
}

/// Remove only an unsupported initial capital on the passage's first word. Keep the rest of a
/// single-word correction, so a capitalization proposal cannot take priority over spelling.
pub(crate) fn keep_continuation_case(
    edit: &mut Correction,
    original: &str,
    first_word: Option<&Range<usize>>,
    has_lexical_capital: fn(&str) -> bool,
) {
    if first_word != Some(&edit.range) || !original.starts_with(char::is_lowercase) {
        return;
    }
    let mut chars = edit.replacement.chars();
    let Some(first) = chars.next().filter(|ch| ch.is_uppercase()) else {
        return;
    };
    if chars.clone().any(char::is_uppercase)
        || WORD
            .find(&edit.replacement)
            .is_none_or(|word| word.len() != edit.replacement.len())
        || has_lexical_capital(&edit.replacement)
    {
        return;
    }
    edit.replacement = first.to_lowercase().chain(chars).collect();
}

/// Abbreviations that a capital letter often follows inside a sentence (`Dr. Mensah`).
const ABBREVIATIONS: &[&str] = &[
    "approx", "apt", "ave", "capt", "cf", "co", "col", "corp", "dept", "dr", "eg", "est", "ext",
    "fig", "figs", "gen", "gov", "hon", "ie", "inc", "jr", "lt", "ltd", "maj", "messrs", "mr",
    "mrs", "ms", "mt", "prof", "rep", "rev", "sen", "sgt", "sr", "st", "vol", "vs",
];
/// Abbreviations only in front of a number, because they are also words (`No. 5`, not `No.`).
const NUMBER_ABBREVIATIONS: &[&str] = &["art", "ch", "no", "nos", "pp", "sec"];

/// `word` ends with a full stop. Does that stop belong to an abbreviation?
pub(crate) fn is_abbreviation(word: &str, after: &str) -> bool {
    let stem = word
        .trim_end_matches('.')
        .trim_start_matches(['"', '\'', '“', '‘', '(', '['])
        .to_lowercase();
    // `9 a.m. The door` ends a sentence. `9 a.m. on Friday` did not get this far.
    if matches!(stem.as_str(), "a.m" | "p.m") {
        return false;
    }
    // Initials: `J. Mensah`, `U.S. Army`. `I` is a word.
    if stem != "i" && stem.split('.').all(|part| part.chars().count() == 1) {
        return stem.chars().next().is_some_and(char::is_alphabetic);
    }
    ABBREVIATIONS.contains(&stem.as_str())
        || (NUMBER_ABBREVIATIONS.contains(&stem.as_str())
            && after.starts_with(|c: char| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_position_uses_the_field_prefix_and_leading_marks() {
        for (prefix, selection, expected) in [
            ("", "word", PassageStart::Standalone),
            ("A paragraph\n", "  word", PassageStart::Standalone),
            ("The dog ", "and the cat", PassageStart::MidSentence),
            ("I saw Dr. ", "“word", PassageStart::MidSentence),
            ("I saw it.” ", "“and", PassageStart::Standalone),
            ("I saw it.\u{a0}", "and", PassageStart::Standalone),
            ("I saw it", "\n  word", PassageStart::Standalone),
            ("I saw it", ". And", PassageStart::Standalone),
        ] {
            let field = format!("{prefix}{selection}");
            assert_eq!(
                passage_start(&field, prefix.len()..field.len(), false),
                expected,
                "{field}"
            );
        }
    }

    #[test]
    fn clipped_start_uses_only_boundaries_visible_in_the_snapshot() {
        for (prefix, passage, expected) in [
            ("", "send the notes.", PassageStart::MidSentence),
            (" ", "“élan", PassageStart::MidSentence),
            ("", "\r\n  send the notes.", PassageStart::Standalone),
            (
                "The courier waited. ",
                "send the notes.",
                PassageStart::Standalone,
            ),
            (
                "Please ask Dr. ",
                "moss to wait.",
                PassageStart::MidSentence,
            ),
        ] {
            let field = format!("{prefix}{passage}");
            assert_eq!(
                passage_start(&field, prefix.len()..field.len(), true),
                expected,
                "{field}"
            );
        }
    }
}
