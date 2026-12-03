mod confidence;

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
                if !word
                    .chars()
                    .all(|letter| letter.is_alphabetic() && letter.is_lowercase())
                {
                    return None;
                }
                let replacement = self.confident_replacement(word)?;
                Some(Correction::new(range, replacement))
            })
            .collect())
    }
}

impl SpellingCorrector {
    /// The one word to offer for a misspelling, or `None` when no suggestion is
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
        confidence::choose(word, candidates)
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
