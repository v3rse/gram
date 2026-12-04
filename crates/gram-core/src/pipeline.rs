use std::{
    collections::HashSet,
    ops::Range,
    pin::Pin,
    sync::{Arc, RwLock},
    task::{Context, Poll},
};

use futures::{Stream, stream};

use crate::protected::ProtectedText;
use crate::{Correction, CorrectionError, CorrectionStream, Corrector};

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
        Box::pin(PipelineStream {
            text,
            spelling: self.spelling.as_deref(),
            protected: ProtectedText::new(text, &self.dictionary.snapshot()),
            accepted: Vec::new(),
            deferred_case: Vec::new(),
            stage: Stage::Proofbird(proofbird.correct(text)),
        })
    }
}

enum Stage<'a> {
    Proofbird(CorrectionStream<'a>),
    Spelling(CorrectionStream<'a>),
    Deferred(std::vec::IntoIter<Correction>),
}

struct PipelineStream<'a> {
    text: &'a str,
    spelling: Option<&'a dyn Corrector>,
    protected: ProtectedText,
    accepted: Vec<(usize, Range<usize>)>,
    deferred_case: Vec<Correction>,
    stage: Stage<'a>,
}

impl Stream for PipelineStream<'_> {
    type Item = Result<Correction, CorrectionError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            match &mut this.stage {
                Stage::Proofbird(stream) => match stream.as_mut().poll_next(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                    Poll::Ready(Some(Ok(edit))) => {
                        let Some(original) = this.text.get(edit.range.clone()) else {
                            return Poll::Ready(Some(Err(CorrectionError::InvalidOutput)));
                        };
                        if original == edit.replacement
                            || this.protected.touches(&edit.range)
                            || this.accepted.iter().any(|(earlier, range)| {
                                conflicts(range, &edit.range, *earlier != 0)
                            })
                        {
                            continue;
                        }
                        // Defer Proofbird case-only edits until spelling runs so capitalizing a
                        // misspelling (e.g. "teh" -> "Teh") never shadows its spelling fix ("the").
                        if this.spelling.is_some() && is_case_only(original, &edit.replacement) {
                            if !this
                                .deferred_case
                                .iter()
                                .any(|earlier| conflicts(&earlier.range, &edit.range, false))
                            {
                                this.deferred_case.push(edit);
                            }
                            continue;
                        }
                        this.deferred_case
                            .retain(|earlier| !conflicts(&earlier.range, &edit.range, false));
                        this.accepted.push((0, edit.range.clone()));
                        return Poll::Ready(Some(Ok(edit)));
                    }
                    Poll::Ready(None) => {
                        this.stage = match this.spelling.take() {
                            Some(spelling) => Stage::Spelling(spelling.correct(this.text)),
                            None => {
                                Stage::Deferred(std::mem::take(&mut this.deferred_case).into_iter())
                            }
                        };
                    }
                },
                Stage::Spelling(stream) => match stream.as_mut().poll_next(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                    Poll::Ready(Some(Ok(mut edit))) => {
                        let Some(original) = this.text.get(edit.range.clone()) else {
                            return Poll::Ready(Some(Err(CorrectionError::InvalidOutput)));
                        };
                        if original == edit.replacement
                            || this.protected.touches(&edit.range)
                            || this.accepted.iter().any(|(earlier, range)| {
                                conflicts(range, &edit.range, *earlier != 1)
                            })
                        {
                            continue;
                        }
                        if this.deferred_case.iter().any(|deferred| {
                            conflicts(&deferred.range, &edit.range, true)
                                && !overlaps(&deferred.range, &edit.range)
                        }) {
                            continue;
                        }
                        if let Some(case_edit) = this
                            .deferred_case
                            .iter()
                            .find(|deferred| deferred.range == edit.range)
                        {
                            edit.replacement =
                                apply_case_like(&edit.replacement, &case_edit.replacement);
                        }
                        this.deferred_case
                            .retain(|deferred| !overlaps(&deferred.range, &edit.range));
                        if original == edit.replacement {
                            continue;
                        }
                        this.accepted.push((1, edit.range.clone()));
                        return Poll::Ready(Some(Ok(edit)));
                    }
                    Poll::Ready(None) => {
                        this.stage =
                            Stage::Deferred(std::mem::take(&mut this.deferred_case).into_iter());
                    }
                },
                Stage::Deferred(iter) => {
                    match iter.next() {
                        Some(edit) => {
                            if this.accepted.iter().any(|(earlier, range)| {
                                conflicts(range, &edit.range, *earlier != 0)
                            }) {
                                continue;
                            }
                            this.accepted.push((0, edit.range.clone()));
                            return Poll::Ready(Some(Ok(edit)));
                        }
                        None => return Poll::Ready(None),
                    }
                }
            }
        }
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

fn is_case_only(original: &str, replacement: &str) -> bool {
    original != replacement && original.to_lowercase() == replacement.to_lowercase()
}

fn apply_case_like(word: &str, template: &str) -> String {
    let mut letters = template.chars().filter(|c| c.is_alphabetic());
    let Some(first) = letters.next() else {
        return word.to_owned();
    };
    let rest: Vec<char> = letters.collect();
    if first.is_uppercase() && !rest.is_empty() && rest.iter().all(|c| c.is_uppercase()) {
        word.to_uppercase()
    } else if first.is_lowercase() && rest.iter().all(|c| c.is_lowercase()) {
        word.to_lowercase()
    } else if first.is_uppercase() && rest.iter().all(|c| c.is_lowercase()) {
        let mut chars = word.chars();
        match chars.next() {
            Some(c) => c.to_uppercase().chain(chars).collect(),
            None => String::new(),
        }
    } else {
        word.to_owned()
    }
}

fn conflicts(a: &Range<usize>, b: &Range<usize>, across_engines: bool) -> bool {
    if across_engines || (a.is_empty() && b.is_empty()) {
        a.start <= b.end && b.start <= a.end
    } else {
        a.start < b.end && b.start < a.end
    }
}
