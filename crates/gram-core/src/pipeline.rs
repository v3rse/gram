use std::{
    collections::HashSet,
    ops::Range,
    sync::{Arc, RwLock},
};

use futures::{StreamExt, TryStreamExt, stream};

use crate::protected::ProtectedText;
use crate::{
    CorrectionError, CorrectionRequest, CorrectionStream, Corrector, PassageStart,
    english::{initial_word, keep_continuation_case},
    logline::Flow,
};

/// A shared handle to the words protected by the Correction pipeline.
#[derive(Clone, Default)]
pub struct Dictionary(Arc<RwLock<Arc<HashSet<String>>>>);

impl Dictionary {
    /// Replace the Dictionary for subsequent Correction requests.
    pub fn replace(&self, words: impl IntoIterator<Item = String>) {
        let snapshot = Arc::new(words.into_iter().map(|word| word.to_lowercase()).collect());
        *self.0.write().unwrap_or_else(|error| error.into_inner()) = snapshot;
    }

    pub fn snapshot(&self) -> Arc<HashSet<String>> {
        self.0
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

/// Filter built-in spelling suggestions against the passage and the user's Dictionary.
pub struct CorrectionPipeline {
    spelling: Box<dyn Corrector>,
    dictionary: Dictionary,
    has_lexical_capital: fn(&str) -> bool,
}

impl CorrectionPipeline {
    pub fn spelling_only(spelling: impl Corrector + 'static) -> Self {
        Self {
            spelling: Box::new(spelling),
            dictionary: Dictionary::default(),
            has_lexical_capital: |_| false,
        }
    }

    pub fn with_dictionary(self, words: impl IntoIterator<Item = String>) -> Self {
        self.dictionary.replace(words);
        self
    }

    pub fn share_dictionary(mut self, dictionary: Dictionary) -> Self {
        self.dictionary = dictionary;
        self
    }

    /// Recognize capital forms that the language needs within a sentence.
    pub fn with_lexical_capitals(mut self, has_lexical_capital: fn(&str) -> bool) -> Self {
        self.has_lexical_capital = has_lexical_capital;
        self
    }

    pub fn dictionary(&self) -> Dictionary {
        self.dictionary.clone()
    }
}

impl Corrector for CorrectionPipeline {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        self.correct_with_start(text, PassageStart::Standalone)
    }

    fn prepare_with_start(
        &self,
        text: String,
        _: Flow,
        start: PassageStart,
    ) -> CorrectionRequest<'_> {
        CorrectionRequest {
            source: self.source(),
            parts: stream::once(async move {
                self.correct_with_start(&text, start).try_collect().await
            })
            .boxed(),
        }
    }
}

impl CorrectionPipeline {
    pub fn correct_with_start<'a>(
        &'a self,
        text: &'a str,
        start: PassageStart,
    ) -> CorrectionStream<'a> {
        let protected = ProtectedText::new(text, &self.dictionary.snapshot());
        let first_word = (start == PassageStart::MidSentence)
            .then(|| initial_word(text))
            .flatten();
        let mut accepted = Vec::new();
        self.spelling
            .correct(text)
            .try_filter_map(move |mut edit| {
                let Some(original) = text.get(edit.range.clone()) else {
                    return futures::future::ready(Err(CorrectionError::InvalidOutput));
                };
                keep_continuation_case(
                    &mut edit,
                    original,
                    first_word.as_ref(),
                    self.has_lexical_capital,
                );
                // A clipped passage can begin with a name. Only a true
                // sentence start allows spelling to override that protection.
                let blocked = if first_word.as_ref() == Some(&edit.range) {
                    protected.touches(&edit.range)
                } else {
                    protected.touches_hard(&edit.range)
                };
                if original == edit.replacement
                    || blocked
                    || accepted.iter().any(|range| overlaps(range, &edit.range))
                {
                    return futures::future::ready(Ok(None));
                }
                accepted.push(edit.range.clone());
                futures::future::ready(Ok(Some(edit)))
            })
            .boxed()
    }
}

fn overlaps(first: &Range<usize>, second: &Range<usize>) -> bool {
    if first.is_empty() && second.is_empty() {
        first.start == second.start
    } else if first.is_empty() {
        second.start < first.start && first.start < second.end
    } else if second.is_empty() {
        first.start < second.start && second.start < first.end
    } else {
        first.start < second.end && second.start < first.end
    }
}
