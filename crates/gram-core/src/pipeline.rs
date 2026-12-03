use std::{
    collections::HashSet,
    ops::Range,
    sync::{Arc, RwLock},
};

use futures::{StreamExt, stream};

use crate::protected::ProtectedText;
use crate::{CorrectionError, CorrectionStream, Corrector};

/// A shared handle to the words protected by the Correction pipeline.
#[derive(Clone, Default)]
pub struct Dictionary(Arc<RwLock<Arc<HashSet<String>>>>);

impl Dictionary {
    /// Replace the Dictionary for subsequent Correction requests.
    pub fn replace(&self, words: impl IntoIterator<Item = String>) {
        let snapshot = Arc::new(words.into_iter().map(|word| word.to_lowercase()).collect());
        *self.0.write().unwrap_or_else(|error| error.into_inner()) = snapshot;
    }

    fn snapshot(&self) -> Arc<HashSet<String>> {
        self.0
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

/// Runs both engines on the original passage, giving Proofbird first claim
/// on each range.
pub struct CorrectionPipeline {
    proofbird: Option<Box<dyn Corrector>>,
    spelling: Option<Box<dyn Corrector>>,
    dictionary: Dictionary,
}

impl CorrectionPipeline {
    pub fn new(proofbird: impl Corrector + 'static, spelling: impl Corrector + 'static) -> Self {
        Self {
            spelling: Some(Box::new(spelling)),
            ..Self::proofbird_only(proofbird)
        }
    }

    pub fn proofbird_only(proofbird: impl Corrector + 'static) -> Self {
        Self {
            proofbird: Some(Box::new(proofbird)),
            spelling: None,
            dictionary: Dictionary::default(),
        }
    }

    /// A placeholder pipeline when Correction assets failed to load at startup.
    /// Every Correction request yields [`CorrectionError::Unavailable`], leaving
    /// Rewrites and Settings running.
    pub fn unavailable() -> Self {
        Self {
            proofbird: None,
            spelling: None,
            dictionary: Dictionary::default(),
        }
    }

    pub fn is_available(&self) -> bool {
        self.proofbird.is_some()
    }

    pub fn with_dictionary(self, words: impl IntoIterator<Item = String>) -> Self {
        self.dictionary.replace(words);
        self
    }

    pub fn share_dictionary(mut self, dictionary: Dictionary) -> Self {
        self.dictionary = dictionary;
        self
    }

    pub fn dictionary(&self) -> Dictionary {
        self.dictionary.clone()
    }
}

impl Corrector for CorrectionPipeline {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
        let Some(proofbird) = self.proofbird.as_deref() else {
            return Box::pin(stream::iter([Err(CorrectionError::Unavailable)]));
        };
        let engines = [proofbird]
            .into_iter()
            .chain(self.spelling.as_deref())
            .enumerate();
        let protected = ProtectedText::new(text, &self.dictionary.snapshot());
        let mut accepted: Vec<(usize, Range<usize>)> = Vec::new();
        Box::pin(
            stream::iter(engines)
                .flat_map(move |(priority, engine)| {
                    engine.correct(text).map(move |edit| (priority, edit))
                })
                .filter_map(move |(priority, edit)| {
                    let result = edit.and_then(|edit| {
                        let original = text
                            .get(edit.range.clone())
                            .ok_or(CorrectionError::InvalidOutput)?;
                        if original == edit.replacement
                            || protected.touches(&edit.range)
                            || accepted.iter().any(|(earlier, range)| {
                                conflicts(range, &edit.range, *earlier != priority)
                            })
                        {
                            return Ok(None);
                        }
                        accepted.push((priority, edit.range.clone()));
                        Ok(Some(edit))
                    });
                    std::future::ready(result.transpose())
                }),
        )
    }
}

fn conflicts(a: &Range<usize>, b: &Range<usize>, across_engines: bool) -> bool {
    if across_engines || (a.is_empty() && b.is_empty()) {
        a.start <= b.end && b.start <= a.end
    } else {
        a.start < b.end && b.start < a.end
    }
}
