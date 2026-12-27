mod cluster;
mod confidence;

pub use cluster::LocalSpellingInput;

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

use futures::{StreamExt, TryStreamExt, stream};
use gram_core::{Correction, CorrectionError, CorrectionStream, Corrector};
use harper_core::{
    Dialect, Document,
    linting::{LintGroup, Linter},
    spell::{Dictionary, FstDictionary, spelling_candidates},
};

/// Harper candidates to rank for one misspelled word.
const CANDIDATES: usize = 50;

/// Offline spelling rules shared by Fix and the combined Correction engine.
pub struct SpellingCorrector {
    dictionary: Arc<FstDictionary>,
    linters: Mutex<[LintGroup; 2]>,
}

impl SpellingCorrector {
    pub fn new() -> Self {
        let dictionary = FstDictionary::curated();
        let linters = [Dialect::American, Dialect::British].map(|dialect| {
            let mut linter = LintGroup::new_curated_empty_config(dictionary.clone(), dialect);
            linter.config.set_rule_enabled("SpellCheck", true);
            linter
        });
        Self {
            dictionary,
            linters: Mutex::new(linters),
        }
    }

    fn check(&self, text: &str) -> Result<Vec<Correction>, CorrectionError> {
        let document = Document::new_plain_english_curated(text);
        // Harper indexes Unicode scalar values. The core indexes UTF-8 bytes.
        let offsets: Vec<_> = text
            .char_indices()
            .map(|(byte, _)| byte)
            .chain(std::iter::once(text.len()))
            .collect();
        let mut linters = self
            .linters
            .lock()
            .map_err(|_| CorrectionError::Unavailable)?;
        let british_spans: HashSet<_> = linters[1]
            .lint(&document)
            .into_iter()
            .map(|lint| (lint.span.start, lint.span.end))
            .collect();

        Ok(linters[0]
            .lint(&document)
            .into_iter()
            .filter_map(|lint| {
                let (start, end) = (lint.span.start, lint.span.end);
                if !british_spans.contains(&(start, end)) {
                    return None;
                }
                let range = *offsets.get(start)?..*offsets.get(end)?;
                let word = text.get(range.clone())?;
                let replacement = if is_all_lowercase(word) {
                    self.confident_replacement(word)?
                } else {
                    self.capitalized_replacement(text, &range, word)?
                };
                if replacement.contains(' ') {
                    let attached = |ch: char| ch.is_numeric() || matches!(ch, '_' | '-' | '/');
                    if text[..range.start].ends_with(attached)
                        || text[range.end..].starts_with(attached)
                    {
                        return None;
                    }
                }
                Some(Correction::new(range, replacement))
            })
            .collect())
    }
}

impl SpellingCorrector {
    fn capitalized_replacement(
        &self,
        text: &str,
        range: &std::ops::Range<usize>,
        word: &str,
    ) -> Option<String> {
        let lower = word.to_lowercase();
        if is_sentence_start_titlecase(text, range, word)
            && let Some(explicit) = confidence::choose_sentence_start(&lower)
        {
            return Some(capitalize_first(&explicit));
        }
        // A pair of dictionary words alone is weak evidence against a name.
        // Require a spelling repair to a known sentence-initial pair, with
        // clause context. A space alone could undo the exclusions above.
        if !is_sentence_start(text, range.start)
            || word != capitalize_first(&lower)
            || !introduces_clause(&text[range.end..], &self.dictionary)
        {
            return None;
        }
        let split = self.confident_replacement(&lower)?;
        let (first, second) = split.split_once(' ')?;
        let joined = format!("{first}{second}");
        (joined != lower && confidence::choose_sentence_start(&joined).as_ref() == Some(&split))
            .then(|| capitalize_first(&split))
    }

    /// The replacement to offer for a misspelling, or `None` when no suggestion is
    /// clearly right. Both dictionaries must accept it (see `confidence`).
    fn confident_replacement(&self, word: &str) -> Option<String> {
        let letters: Vec<char> = word.chars().collect();
        let candidates =
            spelling_candidates(&letters, &*self.dictionary, Dialect::American, CANDIDATES)
                .into_iter()
                .filter(|(candidate, _)| {
                    self.dictionary
                        .get_word_metadata(candidate)
                        .is_some_and(|meta| meta.dialects.is_dialect_enabled(Dialect::British))
                })
                .map(|(candidate, score)| {
                    (candidate.iter().collect::<String>().to_lowercase(), score)
                });
        confidence::choose(word, candidates, &self.dictionary)
    }
}

/// Whether Harper records this capitalization independently of sentence position.
pub fn has_lexical_capital(word: &str) -> bool {
    if !word.starts_with(char::is_uppercase) {
        return false;
    }
    let word = word.replace('’', "'");
    let dictionary = FstDictionary::curated();
    let letters: Vec<_> = word.chars().collect();
    dictionary
        .get_word_metadata_exact(&letters)
        .is_some_and(|meta| {
            meta.is_pronoun() || !dictionary.contains_exact_word_str(&word.to_lowercase())
        })
}

fn is_all_lowercase(word: &str) -> bool {
    word.chars()
        .all(|letter| letter.is_alphabetic() && letter.is_lowercase())
}

// A capitalized spelling can be a name. Look for an introductory
// clause with a likely subject and a main clause in the same sentence.
fn introduces_clause(rest: &str, dictionary: &FstDictionary) -> bool {
    let sentence = rest
        .split(['.', '!', '?', '\n', '\r'])
        .next()
        .unwrap_or_default();
    let Some((intro, main)) = sentence.split_once(',') else {
        return false;
    };
    starts_with_clause(intro, dictionary) && starts_with_clause(main, dictionary)
}

fn starts_with_clause(text: &str, dictionary: &FstDictionary) -> bool {
    let mut words = text.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let Some(next) = words.next() else {
        return false;
    };
    let mut parts = first.split(['\'', '’']);
    let subject = parts.next().unwrap();
    let contracted = matches!(parts.next(), Some("re" | "m" | "ve" | "ll" | "d" | "s"));
    let Some(subject) = dictionary.get_word_metadata_str(subject) else {
        return false;
    };
    if !subject.is_pronoun() && !subject.is_determiner() {
        return false;
    }
    // A determiner followed by a possible noun can be a date or a
    // scheduling note, even if the same word can also be a verb.
    contracted
        || dictionary
            .get_word_metadata_str(next)
            .is_some_and(|next| next.is_verb() && !(subject.is_determiner() && next.is_noun()))
}

/// Standalone TitleCase word at the start of a sentence (not part of a multi-word proper name).
fn is_sentence_start_titlecase(text: &str, range: &std::ops::Range<usize>, word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_alphabetic() && first.is_uppercase()) {
        return false;
    }
    let rest_len = chars
        .try_fold(0usize, |count, letter| {
            (letter.is_alphabetic() && letter.is_lowercase()).then_some(count + 1)
        })
        .unwrap_or(0);
    // Skip 1- and 2-letter capitalized tokens (`I`, `Im`, `Jo`, `Li`).
    if rest_len < 2 {
        return false;
    }
    if !is_sentence_start(text, range.start) {
        return false;
    }
    // Skip hyphenated/apostrophe compounds and multi-word capitalized names at sentence start
    // (`Teh-Foo`, `Renée Okafor`, `Priya Raghunathan`).
    let rest = &text[range.end..];
    if rest.starts_with(['-', '\'', '’']) {
        return false;
    }
    let after = rest.trim_start_matches([' ', '\t']);
    !after.chars().next().is_some_and(char::is_uppercase)
}

fn is_sentence_start(text: &str, byte_offset: usize) -> bool {
    let prefix = text[..byte_offset].trim_end_matches([' ', '\t', '"', '\'', '“', '‘', '(', '[']);
    prefix.is_empty() || prefix.ends_with(['.', '!', '?', '\n', '\r'])
}

fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Default for SpellingCorrector {
    fn default() -> Self {
        Self::new()
    }
}

impl Corrector for SpellingCorrector {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        stream::once(async move { self.check(text) })
            .map_ok(|edits| stream::iter(edits.into_iter().map(Ok)))
            .try_flatten()
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::has_lexical_capital;

    #[test]
    fn recognizes_caps_that_english_uses_inside_a_sentence() {
        for word in ["I", "I’m", "London"] {
            assert!(has_lexical_capital(word), "{word}");
        }
        for word in ["And", "A", "Teh", "london"] {
            assert!(!has_lexical_capital(word), "{word}");
        }
    }
}
