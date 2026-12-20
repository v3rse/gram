use std::{
    collections::HashSet,
    future::Future,
    ops::Range,
    pin::Pin,
    sync::{Arc, LazyLock, RwLock},
    task::{Context, Poll},
};

use futures::{Stream, StreamExt, TryStreamExt, stream};
use regex::Regex;

use crate::protected::ProtectedText;
use crate::{
    Correction, CorrectionError, CorrectionRequest, CorrectionStream, Corrector, PassageStart,
    english::{changes_final_too, initial_word, keep_continuation_case},
    logline::Flow,
};

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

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

/// Runs both engines on the original passage, giving Proofbird first claim
/// on each range.
pub struct CorrectionPipeline {
    proofbird: Option<Box<dyn Corrector>>,
    spelling: Option<Box<dyn Corrector>>,
    dictionary: Dictionary,
    has_lexical_capital: fn(&str) -> bool,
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
            has_lexical_capital: |_| false,
        }
    }

    /// Runs the built-in spelling engine alone when Proofbird assets are not installed yet.
    pub fn spelling_only(spelling: impl Corrector + 'static) -> Self {
        Self {
            proofbird: None,
            spelling: Some(Box::new(spelling)),
            dictionary: Dictionary::default(),
            has_lexical_capital: |_| false,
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
            has_lexical_capital: |_| false,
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
        let mut spelling = self.spelling.as_deref();
        let stage = if let Some(proofbird) = self.proofbird.as_deref() {
            Stage::Proofbird(proofbird.correct(text))
        } else if let Some(only_spelling) = spelling.take() {
            Stage::Spelling(only_spelling.correct(text))
        } else {
            return Box::pin(stream::iter([Err(CorrectionError::Unavailable)]));
        };
        Box::pin(PipelineStream {
            text,
            proofbird: self.proofbird.as_deref(),
            spelling,
            protected: ProtectedText::new(text, &self.dictionary.snapshot()),
            first_word: (start == PassageStart::MidSentence)
                .then(|| initial_word(text))
                .flatten(),
            has_lexical_capital: self.has_lexical_capital,
            accepted: Vec::new(),
            applied: Vec::new(),
            spelling_ranges: Vec::new(),
            deferred_case: Vec::new(),
            stage,
        })
    }
}

type FollowUpFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<Correction>, CorrectionError>> + Send + 'a>>;

struct MappedSpan {
    original: Range<usize>,
    rewritten: Range<usize>,
}

struct DirtySentence {
    offset: usize,
    rewritten: String,
    spans: Vec<MappedSpan>,
}

enum Stage<'a> {
    Proofbird(CorrectionStream<'a>),
    Spelling(CorrectionStream<'a>),
    Deferred(std::vec::IntoIter<Correction>),
    FollowUp(FollowUpFuture<'a>),
    EmitFollowUp(std::vec::IntoIter<Correction>),
}

struct PipelineStream<'a> {
    text: &'a str,
    proofbird: Option<&'a dyn Corrector>,
    spelling: Option<&'a dyn Corrector>,
    protected: ProtectedText,
    first_word: Option<Range<usize>>,
    has_lexical_capital: fn(&str) -> bool,
    accepted: Vec<(usize, Range<usize>)>,
    applied: Vec<Correction>,
    spelling_ranges: Vec<Range<usize>>,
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
                    Poll::Ready(Some(Ok(mut edit))) => {
                        let Some(original) = this.text.get(edit.range.clone()) else {
                            return Poll::Ready(Some(Err(CorrectionError::InvalidOutput)));
                        };
                        keep_continuation_case(
                            &mut edit,
                            original,
                            this.first_word.as_ref(),
                            this.has_lexical_capital,
                        );
                        if original == edit.replacement
                            || this.protected.touches(&edit.range)
                            || changes_final_too(this.text, original, &edit)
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
                        this.applied.push(edit.clone());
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
                        keep_continuation_case(
                            &mut edit,
                            original,
                            this.first_word.as_ref(),
                            this.has_lexical_capital,
                        );
                        if original == edit.replacement
                            || this.protected.touches_hard(&edit.range)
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
                        this.spelling_ranges.push(edit.range.clone());
                        this.applied.push(edit.clone());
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
                            this.applied.push(edit.clone());
                            return Poll::Ready(Some(Ok(edit)));
                        }
                        None => {
                            let Some(proofbird) = this.proofbird else {
                                return Poll::Ready(None);
                            };
                            let dirty = std::mem::take(&mut this.spelling_ranges);
                            if dirty.is_empty() {
                                return Poll::Ready(None);
                            }
                            // Re-run Proofbird only on sentences where spelling actually fixed a typo
                            // so clean sentences in a long passage pay zero extra inference latency.
                            let targets = dirty_sentences(this.text, &dirty, &this.applied);
                            if targets.is_empty() {
                                return Poll::Ready(None);
                            }
                            let future = Box::pin(async move {
                                let mut projected = Vec::new();
                                for target in targets {
                                    let edits = proofbird
                                        .correct(&target.rewritten)
                                        .try_collect::<Vec<_>>()
                                        .await?;
                                    for edit in edits {
                                        let Some(current_slice) =
                                            target.rewritten.get(edit.range.clone())
                                        else {
                                            return Err(CorrectionError::InvalidOutput);
                                        };
                                        if current_slice == edit.replacement {
                                            continue;
                                        }
                                        let Some(local_range) =
                                            map_untouched_range(&target.spans, &edit.range)
                                        else {
                                            continue;
                                        };
                                        projected.push(Correction::new(
                                            target.offset + local_range.start
                                                ..target.offset + local_range.end,
                                            edit.replacement,
                                        ));
                                    }
                                }
                                Ok(projected)
                            });
                            this.stage = Stage::FollowUp(future);
                        }
                    }
                }
                Stage::FollowUp(future) => match future.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(_)) => {
                        // First pass + spelling already succeeded; transition out of the completed
                        // future and preserve the edits already emitted.
                        this.stage = Stage::EmitFollowUp(Vec::new().into_iter());
                    }
                    Poll::Ready(Ok(edits)) => {
                        let mut emitted = Vec::new();
                        for mut edit in edits {
                            let Some(original) = this.text.get(edit.range.clone()) else {
                                this.stage = Stage::EmitFollowUp(Vec::new().into_iter());
                                return Poll::Ready(Some(Err(CorrectionError::InvalidOutput)));
                            };
                            keep_continuation_case(
                                &mut edit,
                                original,
                                this.first_word.as_ref(),
                                this.has_lexical_capital,
                            );
                            if original == edit.replacement
                                || this.protected.touches(&edit.range)
                                || changes_final_too(this.text, original, &edit)
                                || this.accepted.iter().any(|(earlier, range)| {
                                    conflicts(range, &edit.range, *earlier != 2)
                                })
                            {
                                continue;
                            }
                            this.accepted.push((2, edit.range.clone()));
                            emitted.push(edit);
                        }
                        this.stage = Stage::EmitFollowUp(emitted.into_iter());
                    }
                },
                Stage::EmitFollowUp(iter) => match iter.next() {
                    Some(edit) => return Poll::Ready(Some(Ok(edit))),
                    None => return Poll::Ready(None),
                },
            }
        }
    }
}

/// Sentences containing at least one accepted spelling edit, rewritten with all accepted edits
/// inside each sentence so Proofbird only re-checks sentences whose spelling changed.
fn dirty_sentences(
    text: &str,
    spelling_ranges: &[Range<usize>],
    applied: &[Correction],
) -> Vec<DirtySentence> {
    sentence_ranges(text)
        .into_iter()
        .filter(|sentence| {
            spelling_ranges
                .iter()
                .any(|range| range.start >= sentence.start && range.end <= sentence.end)
        })
        .map(|sentence| {
            let local_edits: Vec<Correction> = applied
                .iter()
                .filter(|edit| edit.range.start >= sentence.start && edit.range.end <= sentence.end)
                .map(|edit| {
                    Correction::new(
                        edit.range.start - sentence.start..edit.range.end - sentence.start,
                        edit.replacement.clone(),
                    )
                })
                .collect();
            let (rewritten, spans) = apply_edits(&text[sentence.clone()], &local_edits);
            DirtySentence {
                offset: sentence.start,
                rewritten,
                spans,
            }
        })
        .collect()
}

/// Split `text` into sentence ranges matching Proofbird's own sentence boundaries.
fn sentence_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for gap in WHITESPACE.find_iter(text) {
        let before = text.as_bytes()[..gap.start()].last();
        let after = text.as_bytes().get(gap.end());
        let sentence_break =
            matches!(before, Some(b'.' | b'!' | b'?')) && after.is_none_or(u8::is_ascii_uppercase);
        if sentence_break || gap.as_str().contains(['\n', '\r']) {
            ranges.push(start..gap.start());
            start = gap.end();
        }
    }
    ranges.push(start..text.len());
    ranges
}

/// Apply disjoint edits to `original` and record each `(original, rewritten)` span pair
/// in ascending order so untouched gaps can be projected back to `original`.
fn apply_edits(original: &str, edits: &[Correction]) -> (String, Vec<MappedSpan>) {
    let mut sorted: Vec<&Correction> = edits.iter().collect();
    sorted.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut out = String::with_capacity(original.len());
    let mut spans = Vec::with_capacity(sorted.len());
    let mut cursor = 0;
    for edit in sorted {
        out.push_str(&original[cursor..edit.range.start]);
        let start = out.len();
        out.push_str(&edit.replacement);
        let end = out.len();
        spans.push(MappedSpan {
            original: edit.range.clone(),
            rewritten: start..end,
        });
        cursor = edit.range.end;
    }
    out.push_str(&original[cursor..]);
    (out, spans)
}

/// Map a range in the rewritten string back to `original`, returning `None` if it overlaps or
/// touches any previously applied edit.
fn map_untouched_range(spans: &[MappedSpan], current: &Range<usize>) -> Option<Range<usize>> {
    if spans
        .iter()
        .any(|span| conflicts(&span.rewritten, current, true))
    {
        return None;
    }
    let shift = spans
        .iter()
        .rev()
        .find(|span| span.rewritten.end < current.start)
        .map(|span| span.original.end as isize - span.rewritten.end as isize)
        .unwrap_or(0);
    let start = usize::try_from(current.start as isize + shift).ok()?;
    let end = usize::try_from(current.end as isize + shift).ok()?;
    Some(start..end)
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
