//! Where English sentences end.
//!
//! This is the language side of [`super::passage`]: another writing language brings its own
//! version, and the code that checks, applies and reviews stays the same (ADR 0008). Fast has
//! its own boundaries, which match Proofbird's.
//!
//! When in doubt, do not split. A piece that is too long only takes longer to check.

use std::{ops::Range, sync::LazyLock};

use regex::Regex;

static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// Abbreviations that a capital letter often follows inside a sentence (`Dr. Mensah`).
const ABBREVIATIONS: &[&str] = &[
    "approx", "apt", "ave", "capt", "cf", "co", "col", "corp", "dept", "dr", "eg", "est", "ext",
    "fig", "figs", "gen", "gov", "hon", "ie", "inc", "jr", "lt", "ltd", "maj", "messrs", "mr",
    "mrs", "ms", "mt", "prof", "rep", "rev", "sen", "sgt", "sr", "st", "vol", "vs",
];
/// Abbreviations only in front of a number, because they are also words (`No. 5`, not `No.`).
const NUMBER_ABBREVIATIONS: &[&str] = &["art", "ch", "no", "nos", "pp", "sec"];

/// A line this long without an end mark was probably wrapped by the editor.
const WRAPPED_LINE_CHARS: usize = 50;
/// A piece shorter than this is joined to its neighbour. The model answers a bare `Hi Esi,`
/// as if it were a message to it.
const MIN_WORDS: usize = 3;

/// Split `text` into pieces of one sentence, in order. The whitespace between pieces belongs to
/// none of them. A greeting, a sign-off or a one-word line is joined to the sentence beside it.
pub(super) fn sentences(text: &str) -> Vec<Range<usize>> {
    let body_start = text.len() - text.trim_start().len();
    let body_end = text.trim_end().len();
    if body_start >= body_end {
        return Vec::new();
    }
    let mut pieces: Vec<Range<usize>> = Vec::new();
    let mut start = body_start;
    for gap in GAP.find_iter(&text[..body_end]) {
        if gap.start() <= start || !ends_sentence(text, start, gap.range()) {
            continue;
        }
        if words(&text[start..gap.start()]) < MIN_WORDS {
            continue;
        }
        pieces.push(start..gap.start());
        start = gap.end();
    }
    match pieces.last_mut() {
        Some(last) if words(&text[start..body_end]) < MIN_WORDS => last.end = body_end,
        _ => pieces.push(start..body_end),
    }
    pieces
}

fn words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count()
}

/// Whether the sentence that began at `start` ends at this run of whitespace.
fn ends_sentence(text: &str, start: usize, gap: Range<usize>) -> bool {
    let before = &text[start..gap.start];
    let after = &text[gap.end..];
    let last_word = before.rsplit(char::is_whitespace).next().unwrap_or(before);
    let breaks = text[gap.clone()].matches('\n').count();
    if breaks > 1 {
        return true;
    }
    // The number of a list item, not a sentence: `1. Call the plumber`.
    if is_list_marker(last_word) && before.lines().last().is_some_and(|l| l.trim() == last_word) {
        return false;
    }
    let next_is_lowercase = first_letter(after).is_some_and(char::is_lowercase);
    // Someone who starts sentences without a capital starts the next one that way too.
    let writes_lowercase = first_letter(before).is_some_and(char::is_lowercase);
    let closed = last_word.trim_end_matches(['"', '\'', '”', '’', ')', ']', '*', '_']);
    if closed.ends_with(['.', '!', '?', '…']) {
        let trails_off = closed.ends_with("..") || closed.ends_with('…');
        if breaks == 0 && next_is_lowercase && (trails_off || !writes_lowercase) {
            return false;
        }
        return !(closed.ends_with('.') && is_abbreviation(closed, after));
    }
    if breaks == 0 {
        return false;
    }
    // A line break with no end mark: a list, a heading, or a line the editor wrapped. A list
    // whose items have no full stop is one sentence. The model fixes less in a lone item, and
    // answers a lone `Here is the plan:` with a plan of its own.
    let next_word = after.split(char::is_whitespace).next().unwrap_or(after);
    let line = before.lines().last().unwrap_or(before);
    if is_list_marker(next_word)
        || closed.ends_with([':', ',', ';'])
        || line.chars().count() >= WRAPPED_LINE_CHARS
    {
        return false;
    }
    !next_is_lowercase || writes_lowercase
}

/// The first letter, past any opening quote, bracket or mark. `None` if a digit comes first.
fn first_letter(text: &str) -> Option<char> {
    text.chars()
        .find(|c| c.is_alphanumeric())
        .filter(|c| c.is_alphabetic())
}

fn is_list_marker(word: &str) -> bool {
    if matches!(word, "-" | "*" | "+" | "•" | "–") {
        return true;
    }
    word.strip_suffix(['.', ')']).is_some_and(|number| {
        (1..=3).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit())
    })
}

/// `word` ends with a full stop. Does that stop belong to an abbreviation?
fn is_abbreviation(word: &str, after: &str) -> bool {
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

    fn split(text: &str) -> Vec<&str> {
        sentences(text)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn ends_at_full_stops_questions_and_exclamations() {
        assert_eq!(
            split("She left early today. Did you see her? What a long day!"),
            [
                "She left early today.",
                "Did you see her?",
                "What a long day!"
            ]
        );
        assert_eq!(
            split("He said “we are late.” Then he ran home."),
            ["He said “we are late.”", "Then he ran home."]
        );
    }

    #[test]
    fn abbreviations_and_initials_do_not_end_a_sentence() {
        for text in [
            "Dr. Mensah will see you at 3 p.m. on Friday.",
            "Bring a tool, e.g. a spanner or a wrench.",
            "The U.S. Army and J. K. Owusu agreed.",
            "Read No. 5 and Fig. 3 before the call.",
            "It costs 3.5 dollars vs. Four last year.",
            "Wait... maybe we should go now.",
        ] {
            assert_eq!(split(text), [text]);
        }
        assert_eq!(
            split("He arrived at 9 a.m. The door was still locked."),
            ["He arrived at 9 a.m.", "The door was still locked."]
        );
        assert_eq!(
            split("The answer is still no. We will not go."),
            ["The answer is still no.", "We will not go."]
        );
    }

    #[test]
    fn a_list_marker_stays_with_its_item() {
        assert_eq!(
            split("Here is the plan:\n1. Call the plumber today.\n2. Order the new tap.\n"),
            [
                "Here is the plan:\n1. Call the plumber today.",
                "2. Order the new tap."
            ]
        );
    }

    #[test]
    fn a_list_without_full_stops_is_one_sentence() {
        let text = "For the long trip:\n- passports and tickets\n- a warm jacket";
        assert_eq!(split(text), [text]);
        let numbered = "1. passports and tickets\n2. a warm jacket";
        assert_eq!(split(numbered), [numbered]);
    }

    #[test]
    fn a_line_wrapped_by_the_editor_is_one_sentence() {
        let text = "The old bridge was closed for most of the winter because the\nsupports were rusting near Lake\nBosomtwe.";
        assert_eq!(
            split(text),
            [
                "The old bridge was closed for most of the winter because the\nsupports were rusting near Lake\nBosomtwe."
            ]
        );
    }

    #[test]
    fn short_lines_join_the_sentence_beside_them() {
        assert_eq!(
            split("Hi Esi,\n\nThanks for your note. It looks good to me.\n\nBest,\nKofi\n"),
            [
                "Hi Esi,\n\nThanks for your note.",
                "It looks good to me.\n\nBest,\nKofi"
            ]
        );
        assert_eq!(split("Ok. Sure."), ["Ok. Sure."]);
    }

    #[test]
    fn a_writer_who_uses_no_capitals_still_gets_sentences() {
        assert_eq!(
            split("i went home late. then i fell asleep. what a day it was"),
            [
                "i went home late.",
                "then i fell asleep.",
                "what a day it was"
            ]
        );
    }

    #[test]
    fn blank_text_has_no_sentences() {
        assert!(split("").is_empty());
        assert!(split(" \n\t ").is_empty());
    }
}
