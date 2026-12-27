//! English checks for sentence boundaries, capitalization and edits that can change meaning.

use std::{ops::Range, sync::LazyLock};

use regex::Regex;

use crate::{
    Correction, PassageStart,
    text::{TOKEN, WORD},
};

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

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

/// At a sentence ending, "too" can mean "also". Proofbird cannot establish that
/// the writer meant a final "to" instead, so leave that word as written.
pub(crate) fn changes_final_too(text: &str, original: &str, edit: &Correction) -> bool {
    if !original.eq_ignore_ascii_case("too") || !edit.replacement.eq_ignore_ascii_case("to") {
        return false;
    }

    let before = text[..edit.range.start].trim_end_matches(['\'', '’']);
    if before.ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-')) {
        return false;
    }

    let after = skip_closing_marks_and_citation(&text[edit.range.end..]);
    if after.trim().is_empty() {
        return true;
    }
    let tail = after.trim_start_matches(['.', '!', '?', '…']);
    if tail.len() == after.len() {
        return false;
    }
    let tail = skip_closing_marks_and_citation(tail);
    // An ellipsis followed by more text can be a pause before the next word.
    tail.trim().is_empty()
        || (!after.starts_with("..")
            && !after.starts_with('…')
            && tail.starts_with(char::is_whitespace))
}

// Skip a directly attached citation such as [12] when checking an English ending.
fn skip_closing_marks_and_citation(text: &str) -> &str {
    let text = text.trim_start_matches(CLOSING_MARKS);
    let Some(citation) = text.strip_prefix('[') else {
        return text;
    };
    let close = citation.trim_start_matches(|ch: char| ch.is_ascii_digit());
    if close.len() == citation.len() {
        return text;
    }
    close
        .strip_prefix(']')
        .map_or(text, |tail| tail.trim_start_matches(CLOSING_MARKS))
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

/// Sentence ranges shared by Proofbird and the spelling follow-up.
pub(crate) fn fast_sentences(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for gap in WHITESPACE.find_iter(text) {
        let prefix = &text[start..gap.start()];
        let following = &text[gap.end()..];
        let before = prefix.as_bytes().last();
        let after = following.as_bytes().first();
        let abbreviation = before == Some(&b'.')
            && after.is_some()
            && prefix
                .split_whitespace()
                .next_back()
                .is_some_and(|word| is_abbreviation(word, following));
        let sentence_break = matches!(before, Some(b'.' | b'!' | b'?'))
            && after.is_none_or(u8::is_ascii_uppercase)
            && !abbreviation;
        if sentence_break || gap.as_str().contains(['\n', '\r']) {
            ranges.push(start..gap.start());
            start = gap.end();
        }
    }
    ranges.push(start..text.len());
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_sentences_keep_titles_and_initials_with_their_names() {
        let text =
            "Did Dr. J. Wren send it? The meeting ended at 9 a.m. We left.\r\nDr. Finch stayed.";
        let parts: Vec<_> = fast_sentences(text)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(
            parts,
            [
                "Did Dr. J. Wren send it?",
                "The meeting ended at 9 a.m.",
                "We left.",
                "Dr. Finch stayed.",
            ]
        );
    }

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

    #[test]
    fn final_too_requires_a_whole_word_and_an_ending() {
        for (marked, blocked) in [
            ("They came |too|.", true),
            ("They came |too|. We stayed.", true),
            ("They came |too|[12]", true),
            ("They came |too|[12]. We stayed.", true),
            ("“They came |too|?”[12] We stayed.", true),
            ("They came |too|.[12] We stayed.", true),
            ("They came |too|  \n", true),
            ("“They came |too|?” she asked.", true),
            ("(They came |too|).", true),
            ("They came |TOO|!", true),
            ("They came |too|…", true),
            ("I want |too| leave.", false),
            ("I want |too|[12] leave.", false),
            ("I want |too|.[draft] leave.", false),
            ("I want |too|.[] leave.", false),
            ("I want |too|.[1]leave.", false),
            ("I want |too|…[12] leave.", false),
            ("I want |too|\nleave.", false),
            ("I want |too|... leave.", false),
            ("I want |too|… leave.", false),
            ("I said “|too|” out loud.", false),
            ("Visit |too|.example.", false),
            ("A tat|too|.", false),
        ] {
            let (before, rest) = marked.split_once('|').unwrap();
            let (word, after) = rest.split_once('|').unwrap();
            let text = format!("{before}{word}{after}");
            let edit = Correction::new(before.len()..before.len() + word.len(), "to");
            assert_eq!(changes_final_too(&text, word, &edit), blocked, "{text}");
        }
    }
}
