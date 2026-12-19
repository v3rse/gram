//! One Correction run over a passage, whose parts arrive one at a time.
//!
//! A part is finished when it arrives: it holds every linked Correction whole, so a part can be
//! offered or written before the rest of the passage was checked (ADR 0008). To the user it is
//! still one run. Fix puts everything back with one undo, and Review counts one list of steps.

use std::{ops::Range, pin::Pin, time::Duration};

use futures::{FutureExt, StreamExt, future::Either, stream, stream::Peekable};

use crate::{
    AppliedCorrection, Clock, Correction, CorrectionError, PartStream, SurfaceError,
    command::Undo,
    correction::normalize_edits,
    flow_log::FlowLog,
    platform::{
        FieldId, GuardedReplace, PlatformAdapter, PlatformError, ReplaceGuard, TextSnapshot,
    },
    review::ReviewSession,
};

/// How long a run may take before gram cancels it and releases keys.
pub const CORRECTION_DEADLINE: Duration = Duration::from_secs(30);

/// Use the field only to locate cut spans. No extra context leaves Core.
pub(crate) fn passage_parts<'a>(
    corrector: &'a impl crate::Corrector,
    field: &str,
    passage: Range<usize>,
    dictionary: &std::collections::HashSet<String>,
    flow: crate::logline::Flow,
) -> PartStream<'a> {
    let text = &field[passage.clone()];
    let edges = crate::protected::SelectionEdges::new(field, passage, dictionary);
    if edges.covers(text.len()) {
        return stream::once(async { Ok(Vec::new()) }).boxed();
    }
    let parts = corrector.prepare(text.to_owned(), flow).parts;
    if edges.is_empty() {
        return parts;
    }

    let text = text.to_owned();
    parts
        .map(move |part| {
            // Keep linked changes together even for Fix. For example, withholding a
            // spelling change must also withhold its dependent article change.
            let mut steps = crate::review_steps(&text, part?)?;
            steps.retain(|step| !edges.touches(&step.range));
            Ok(steps)
        })
        .boxed()
}

/// End the run with a timeout at the deadline. What arrived before it stays good.
pub(crate) fn within_deadline<'a>(parts: PartStream<'a>, clock: &'a impl Clock) -> PartStream<'a> {
    let timer = clock.sleep_until(clock.now() + CORRECTION_DEADLINE).boxed();
    stream::unfold(Some((parts, timer)), |running| async move {
        let (mut parts, timer) = running?;
        match futures::future::select(parts.next(), timer).await {
            Either::Left((part, timer)) => part.map(|part| (part, Some((parts, timer)))),
            Either::Right(_) => Some((Err(CorrectionError::Timeout), None)),
        }
    })
    .boxed()
}

/// A run in progress, and what its parts go to.
pub(crate) struct Check<'a> {
    pub(crate) parts: Pin<Box<Peekable<PartStream<'a>>>>,
    pub(crate) run: Run,
    /// Why the first part that was not checked failed.
    pub(crate) failed: Option<CorrectionError>,
    /// Parts that were checked, with or without Corrections.
    pub(crate) checked: usize,
}

pub(crate) enum Run {
    Fix(FixRun),
    /// The Review, while it has no card on screen. `None` while the card is up.
    Review(Option<ReviewSession>),
}

impl<'a> Check<'a> {
    pub(crate) fn new(parts: PartStream<'a>, run: Run) -> Self {
        Self {
            parts: Box::pin(parts.peekable()),
            run,
            failed: None,
            checked: 0,
        }
    }

    /// No part is left to wait for. The result then follows the last write at once, before a
    /// command that was pressed during that write.
    pub(crate) fn is_finished(&mut self) -> bool {
        matches!(self.parts.as_mut().peek().now_or_never(), Some(None))
    }

    pub(crate) fn fail(&mut self, error: CorrectionError) {
        self.failed.get_or_insert(error);
    }

    /// A Fix that already changed the field.
    pub(crate) fn written_fix(&mut self) -> Option<&mut FixRun> {
        match &mut self.run {
            Run::Fix(fix) if !fix.edits.is_empty() => Some(fix),
            _ => None,
        }
    }

    /// A Review that has shown a card and waits for the next sentence. Its field cannot catch
    /// keys, so the trigger keys belong to it.
    pub(crate) fn holds_triggers(&self) -> bool {
        matches!(&self.run, Run::Review(Some(review)) if review.has_steps() && !review.catches_keys)
    }
}

/// Writes each part of a Fix as it arrives, and remembers how to put all of them back.
pub(crate) struct FixRun {
    field: FieldId,
    /// The text as gram read it.
    original: TextSnapshot,
    /// The text now: `original` with the written Corrections applied.
    current: TextSnapshot,
    /// Where the checked passage is in the snapshot's text.
    passage: Range<usize>,
    /// What was written, in order, against `original`.
    edits: Vec<Correction>,
    /// The run stopped before its last part was written.
    pub(crate) interrupted: bool,
}

impl FixRun {
    pub(crate) fn new(field: FieldId, snapshot: TextSnapshot, passage: Range<usize>) -> Self {
        Self {
            field,
            current: snapshot.clone(),
            original: snapshot,
            passage,
            edits: Vec::new(),
            interrupted: false,
        }
    }

    /// Only part of the field was read.
    pub(crate) fn truncated(&self) -> bool {
        self.original.truncated
    }

    /// Write one part as one guarded replace. If the field no longer holds what gram last saw
    /// or wrote, nothing is written. A Correction error means that the part was unusable.
    pub(crate) async fn write(
        &mut self,
        platform: &impl PlatformAdapter,
        log: FlowLog<'_>,
        corrections: Vec<Correction>,
    ) -> Result<(), SurfaceError> {
        let passage = &self.original.text[self.passage.clone()];
        let mut edits = normalize_edits(passage, corrections).map_err(SurfaceError::Correction)?;
        for edit in &mut edits {
            edit.range.start += self.passage.start;
            edit.range.end += self.passage.start;
        }
        let Some(first) = edits.first() else {
            return Ok(());
        };
        let written_to = self.edits.last().map_or(0, |edit| edit.range.end);
        if first.range.start < written_to {
            return Err(SurfaceError::Correction(CorrectionError::InvalidOutput));
        }
        let shift = self.current.text.len() as isize - self.original.text.len() as isize;
        let moved: Vec<Correction> = edits
            .iter()
            .map(|edit| {
                let start = edit.range.start.checked_add_signed(shift);
                let end = edit.range.end.checked_add_signed(shift);
                start
                    .zip(end)
                    .map(|(start, end)| Correction::new(start..end, edit.replacement.clone()))
            })
            .collect::<Option<_>>()
            .ok_or(SurfaceError::Platform(PlatformError::InvalidRange))?;
        // gram's own write drops the selection, so after the first only the text is compared.
        let guard = if self.edits.is_empty() {
            ReplaceGuard::Snapshot
        } else {
            ReplaceGuard::TextOnly
        };
        let outcome = log
            .replace(
                platform,
                GuardedReplace {
                    field: &self.field,
                    expected: &self.current,
                    guard,
                    edits: &moved,
                },
            )
            .await
            .map_err(SurfaceError::Platform)?;
        if outcome.applied == 0 {
            return Err(SurfaceError::Platform(
                outcome.error.unwrap_or(PlatformError::Changed),
            ));
        }
        let applied = moved
            .get(..outcome.applied)
            .ok_or(SurfaceError::Platform(PlatformError::InvalidRange))?;
        self.interrupted = outcome.error.is_some() || applied.len() < moved.len();
        for edit in applied.iter().rev() {
            self.current
                .text
                .replace_range(edit.range.clone(), &edit.replacement);
        }
        self.current.selection = None;
        edits.truncate(outcome.applied);
        self.edits.append(&mut edits);
        Ok(())
    }

    /// Every change of the run and the one undo for all of them, or `None` if nothing changed.
    pub(crate) fn finish(self) -> Option<(Vec<AppliedCorrection>, Undo)> {
        if self.edits.is_empty() {
            return None;
        }
        let (changes, inverse) = changes_and_inverse(&self.original.text, self.edits);
        let undo = Undo {
            field: self.field,
            expected: self.current,
            inverse,
        };
        Some((changes, undo))
    }
}

/// Describe normalized edits and locate their inverse in the updated text.
pub(crate) fn changes_and_inverse(
    original: &str,
    edits: Vec<Correction>,
) -> (Vec<AppliedCorrection>, Vec<Correction>) {
    let mut changes = Vec::with_capacity(edits.len());
    let mut inverse = Vec::with_capacity(edits.len());
    let mut old_end = 0;
    let mut new_end = 0;
    for edit in edits {
        let before = &original[edit.range.clone()];
        let start = new_end + (edit.range.start - old_end);
        new_end = start + edit.replacement.len();
        old_end = edit.range.end;
        inverse.push(Correction::new(start..new_end, before));
        changes.push(AppliedCorrection {
            before: before.to_owned(),
            after: edit.replacement,
        });
    }
    (changes, inverse)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CorrectionRequest, CorrectionStream, Corrector, logline::Flow};

    #[test]
    fn cut_spans_never_widen_a_request_or_leak_into_later_parts() {
        struct SelectedOnly;
        impl Corrector for SelectedOnly {
            fn correct<'a>(&'a self, _: &'a str) -> CorrectionStream<'a> {
                unreachable!()
            }

            fn prepare(&self, text: String, _: Flow) -> CorrectionRequest<'_> {
                assert_eq!(text, "teh mesage");
                CorrectionRequest {
                    source: String::new(),
                    parts: stream::iter([
                        Ok(vec![Correction::new(0..3, "the")]),
                        Ok(vec![Correction::new(4..10, "message")]),
                    ])
                    .boxed(),
                }
            }
        }

        let field = "only teh mesage@example.test";
        let check = |range| {
            let parts = passage_parts(&SelectedOnly, field, range, &Default::default(), Flow::Fix);
            futures::executor::block_on(parts.collect::<Vec<_>>())
        };
        // A request for this fragment alone would fail the assertion in prepare.
        assert_eq!(check(9..15), [Ok(vec![])]);
        assert_eq!(
            check(5..15),
            [Ok(vec![Correction::new(0..3, "the")]), Ok(vec![])]
        );
    }
}
