//! A missing space and a spelling mistake in the same word.

use harper_core::{
    Dialect,
    spell::{Dictionary, FstDictionary},
};

use super::{FUSED_COMPOUNDS, KNOWN_WORD, frequency};

/// Only called when no single word was close enough to compete. A phrase
/// already known to be written together is stronger evidence than two
/// independent dictionary hits. Allow a short omission at its join.
pub(super) fn repair(word: &str, dictionary: &FstDictionary) -> Option<String> {
    if !(7..=24).contains(&word.len()) || !word.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let mut known = FUSED_COMPOUNDS.iter().filter(|(joined, phrase)| {
        let (left, right) = phrase.split_once(' ').unwrap();
        joined.len() == word.len() + 2
            && left.len() >= 4
            && right.len() >= 4
            && (word
                .strip_suffix(right)
                .is_some_and(|stem| left.starts_with(stem))
                || word
                    .strip_prefix(left)
                    .is_some_and(|end| right.ends_with(end)))
    });
    if let Some((_, phrase)) = known.next() {
        return known.next().is_none().then(|| (*phrase).to_owned());
    }

    // Outside known phrases, require an intact common word and a damaged
    // word, each at least four letters. Don't reinterpret an exact split.
    let mut winner = None;
    for boundary in 4..=word.len() - 4 {
        let (left, right) = word.split_at(boundary);
        let (fragment, first) = match (common(left, dictionary), common(right, dictionary)) {
            (true, true) => return None,
            (true, false) => (right, false),
            (false, true) => (left, true),
            (false, false) => continue,
        };
        if dictionary.contains_word_str(fragment) || frequency(fragment).is_some() {
            continue;
        }
        // A transposition can count as two edits. Abstain on a crowded
        // search instead of deciding from a truncated list of alternatives.
        let candidates = dictionary.fuzzy_match_str(fragment, 2, 64);
        if candidates.len() == 64 {
            return None;
        }
        for candidate in candidates {
            let fixed: String = candidate.word.iter().collect();
            if !common(&fixed, dictionary) || !likely_typo(fragment, &fixed) {
                continue;
            }
            let phrase = if first {
                format!("{fixed} {right}")
            } else {
                format!("{left} {fixed}")
            };
            if winner.as_ref().is_some_and(|other| other != &phrase) {
                return None;
            }
            winner = Some(phrase);
        }
    }
    winner
}

fn common(word: &str, dictionary: &FstDictionary) -> bool {
    frequency(word).is_some_and(|log| log >= KNOWN_WORD)
        && dictionary.get_word_metadata_str(word).is_some_and(|m| {
            !m.is_proper_noun()
                && m.dialects.is_dialect_enabled(Dialect::American)
                && m.dialects.is_dialect_enabled(Dialect::British)
        })
}

fn likely_typo(fragment: &str, fixed: &str) -> bool {
    if !fixed.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    let prefix = fragment
        .bytes()
        .zip(fixed.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&fragment[prefix..], &fixed[prefix..]);
    // Adjacent swapped letters, or a gap inside a word with intact ends.
    match fixed.len().checked_sub(fragment.len()) {
        Some(0) => {
            a.len() >= 2
                && a.as_bytes()[0] == b.as_bytes()[1]
                && a.as_bytes()[1] == b.as_bytes()[0]
                && a[2..] == b[2..]
        }
        Some(gap @ 1..=2) => {
            prefix > 0 && !a.is_empty() && a == &b[gap..] && (gap == 1 || fragment.len() >= 6)
        }
        _ => false,
    }
}
