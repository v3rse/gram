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
        FieldId, FixContinuation, GuardedReplace, PlatformAdapter, PlatformError, ReplaceGuard,
        TextSnapshot,
    },
    review::ReviewSession,
};

/// How long a run may take before gram cancels it and releases keys.
pub const CORRECTION_DEADLINE: Duration = Duration::from_secs(30);

/// Locate cut spans and the sentence position from the snapshot. Only passage bytes go to engines.
pub(crate) fn passage_parts<'a>(
    corrector: &'a dyn crate::Corrector,
    snapshot: &TextSnapshot,
    passage: Range<usize>,
    dictionary: &std::collections::HashSet<String>,
    flow: crate::logline::Flow,
) -> PartStream<'a> {
    let field = &snapshot.text;
    let text = &field[passage.clone()];
    let edges = crate::protected::SelectionEdges::new(field, passage.clone(), dictionary);
    if edges.covers(text.len()) {
        return stream::once(async { Ok(Vec::new()) }).boxed();
    }
    let start = crate::english::passage_start(field, passage, snapshot.start != 0);
    let parts = corrector
        .prepare_with_start(text.to_owned(), flow, start)
        .parts;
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

    /// End immediately after the final part, before a command pressed during the write.
    /// A lost caret only interrupts a Fix if there was more to do.
    pub(crate) fn should_end(&mut self) -> bool {
        if matches!(self.parts.as_mut().peek().now_or_never(), Some(None)) {
            return true;
        }
        if let Run::Fix(fix) = &mut self.run
            && fix.continuation == FixContinuation::Interrupted
        {
            fix.interrupted = true;
            return true;
        }
        false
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
    /// The previous write can require a position check or stop the next part.
    continuation: FixContinuation,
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
            continuation: FixContinuation::TextOnly,
        }
    }

    pub(crate) fn passage(&self) -> &str {
        &self.original.text[self.passage.clone()]
    }

    /// Only part of the field was read.
    pub(crate) fn truncated(&self) -> bool {
        self.original.truncated
    }

    /// The expected field and whether a write already changed it.
    pub(crate) fn snapshot(&self) -> (&TextSnapshot, bool) {
        (&self.current, !self.edits.is_empty())
    }

    /// Hand the checked input to a repeat still waiting for its field.
    pub(crate) fn into_input(self) -> (FieldId, TextSnapshot) {
        (self.field, self.original)
    }

    /// Write one part as one guarded replace. If the field no longer holds what gram last saw
    /// or wrote, nothing is written. Returns whether this part changed the field.
    pub(crate) async fn write(
        &mut self,
        platform: &impl PlatformAdapter,
        log: FlowLog<'_>,
        corrections: Vec<Correction>,
    ) -> Result<bool, SurfaceError> {
        let passage = self.passage();
        let mut edits = normalize_edits(passage, corrections).map_err(SurfaceError::Correction)?;
        for edit in &mut edits {
            edit.range.start += self.passage.start;
            edit.range.end += self.passage.start;
        }
        let Some(first) = edits.first() else {
            return Ok(false);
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
        // The editor can move between parts. Check its last confirmed position at
        // write time, keeping the passage selection in current for repeat Fix and Undo.
        let collapsed;
        let (expected, guard) = match self.continuation {
            FixContinuation::Caret(caret) => {
                collapsed = TextSnapshot {
                    selection: None,
                    caret: Some(caret),
                    ..self.current.clone()
                };
                (&collapsed, ReplaceGuard::Snapshot)
            }
            FixContinuation::Interrupted => {
                return Err(SurfaceError::Platform(PlatformError::Changed));
            }
            FixContinuation::TextOnly if self.edits.is_empty() => {
                (&self.current, ReplaceGuard::Snapshot)
            }
            FixContinuation::TextOnly => (&self.current, ReplaceGuard::TextOnly),
        };
        let outcome = log
            .replace(
                platform,
                GuardedReplace {
                    field: &self.field,
                    expected,
                    guard,
                    edits: &moved,
                },
            )
            .await?;
        if outcome.applied == 0 {
            return Err(SurfaceError::Platform(
                outcome.error.unwrap_or(PlatformError::Changed),
            ));
        }
        let applied = outcome.confirmed(&moved).map_err(SurfaceError::Platform)?;
        self.interrupted = !outcome.is_complete(moved.len());
        if outcome.normalized.is_some() {
            for (edit, actual) in edits.iter_mut().zip(applied) {
                edit.replacement.clone_from(&actual.replacement);
            }
        }
        for edit in applied.iter().rev() {
            self.current
                .text
                .replace_range(edit.range.clone(), &edit.replacement);
        }
        // All edits lie inside this passage. If the editor restores the
        // selection, its end shifts by the total confirmed length change.
        self.current.selection = self
            .original
            .selection
            .as_ref()
            .filter(|range| !range.is_empty())
            .map(|range| {
                range.start..self.current.text.len() - (self.original.text.len() - range.end)
            })
            .filter(|range| !range.is_empty());
        self.continuation = outcome.continuation;
        edits.truncate(outcome.applied);
        self.edits.append(&mut edits);
        Ok(true)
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
    use crate::{
        CorrectionPart, CorrectionPipeline, CorrectionRequest, CorrectionStream, Corrector,
        logline::Flow, testing::FakeCorrector,
    };
    use futures::executor::block_on;

    fn full_snapshot(text: impl Into<String>) -> TextSnapshot {
        TextSnapshot {
            text: text.into(),
            start: 0,
            selection: None,
            caret: None,
            truncated: false,
        }
    }

    fn check_passage(
        corrector: &impl Corrector,
        snapshot: &TextSnapshot,
        passage: Range<usize>,
    ) -> Vec<CorrectionPart> {
        block_on(
            passage_parts(corrector, snapshot, passage, &Default::default(), Flow::Fix).collect(),
        )
    }

    struct CapitalizeSend;

    impl Corrector for CapitalizeSend {
        fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a> {
            stream::iter(
                text.starts_with("send the notes.")
                    .then(|| Ok(Correction::new(0..4, "Send"))),
            )
            .boxed()
        }
    }

    #[test]
    fn spelling_keeps_the_clipped_initial_word_and_fixes_a_later_typo() {
        let typo = "Please send teh notes.";
        let clean = "Please send the notes.";
        let wide = format!("{typo} {}{typo}", format!("{clean} ").repeat(210));
        let snapshot = TextSnapshot {
            text: wide[881..].to_owned(),
            start: 881,
            selection: None,
            caret: Some(wide.len()),
            truncated: true,
        };
        assert_eq!((wide.len(), snapshot.text.len()), (4875, 3994));
        assert_eq!(&wide[snapshot.start - 7..snapshot.start], "Please ");
        assert!(snapshot.text.starts_with("send the notes."));
        let start = snapshot.text.rfind("teh").unwrap();
        let spelling = Correction::new(start..start + 3, "the");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([
            Correction::new(0..4, "Send"),
            spelling.clone(),
        ]));
        let parts = check_passage(&pipeline, &snapshot, 0..snapshot.text.len());
        assert_eq!(parts, [Ok(vec![spelling])]);
    }

    #[test]
    fn spelling_preserves_the_complete_control_and_capitalizes_an_actual_sentence_start() {
        let pipeline = CorrectionPipeline::spelling_only(CapitalizeSend);
        for (text, start, truncated, expected) in [
            ("Please send the notes.", 0, false, vec![]),
            ("send the notes.", 7, true, vec![]),
            (
                "send the notes.",
                0,
                false,
                vec![Correction::new(0..4, "Send")],
            ),
            (
                "send the notes.",
                0,
                true,
                vec![Correction::new(0..4, "Send")],
            ),
        ] {
            let snapshot = TextSnapshot {
                start,
                truncated,
                ..full_snapshot(text)
            };
            let parts = check_passage(&pipeline, &snapshot, 0..text.len());
            assert_eq!(parts, [Ok(expected)]);
        }
    }

    #[test]
    fn spelling_selection_corrects_spelling_without_inventing_a_sentence_start() {
        let spelling = FakeCorrector::new([
            Correction::new(4..11, "receive"),
            Correction::new(0..3, "And"),
        ]);
        let pipeline = CorrectionPipeline::spelling_only(spelling.clone());

        for (prefix, selected, suffix, capital) in [
            ("teh dog ", "and recieve it ", "here.", false),
            ("", "and recieve it", ". teh dog here.", true),
            ("I waited. ", "and recieve it", " here.", true),
        ] {
            let mut expected = vec![Correction::new(4..11, "receive")];
            if capital {
                expected.push(Correction::new(0..3, "And"));
            }
            let field = format!("{prefix}{selected}{suffix}");
            let parts = check_passage(
                &pipeline,
                &full_snapshot(field),
                prefix.len()..prefix.len() + selected.len(),
            );
            assert_eq!(parts, [Ok(expected)]);
            assert_eq!(spelling.requests().last().unwrap().text, selected);
        }
    }

    #[test]
    fn spelling_selection_keeps_lexical_capitals_and_protects_dictionary_words() {
        let text = "I heard i ordered gramword from london. ";
        let selected = 8..text.len();
        let grammar = FakeCorrector::new([
            Correction::new(0..1, "I"),
            Correction::new(10..18, "Gramword"),
            Correction::new(24..30, "London"),
        ]);
        let pipeline = CorrectionPipeline::spelling_only(grammar)
            .with_dictionary(["gramword".to_owned()])
            .with_lexical_capitals(|word| matches!(word, "I" | "Gramword"));
        let parts = check_passage(&pipeline, &full_snapshot(text), selected);
        assert_eq!(
            parts,
            [Ok(vec![
                Correction::new(0..1, "I"),
                Correction::new(24..30, "London"),
            ])]
        );
    }

    #[test]
    fn spelling_splits_a_selected_prose_word_but_keeps_identifier_fragments() {
        let split = Correction::new(0..7, "every time");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([split.clone()]));
        for (field, expected) in [
            ("We wave evetime we meet.", vec![split]),
            (
                "Next -> evetime we meet.",
                vec![Correction::new(0..7, "every time")],
            ),
            ("See evetime-tag.", vec![]),
            ("See test-evetime.", vec![]),
            ("See @evetime.", vec![]),
            ("See @jane.evetime.", vec![]),
            ("See #evetime.", vec![]),
            ("See $evetime.", vec![]),
            ("Use ${evetime} in the script.", vec![]),
            ("See evetime/path.", vec![]),
            ("See path/evetime.", vec![]),
            (
                "We wave / evetime we meet.",
                vec![Correction::new(0..7, "every time")],
            ),
            ("See evetime2.", vec![]),
            ("See 2evetime.", vec![]),
            ("Call parser::evetime.", vec![]),
            ("Call evetime::parse.", vec![]),
            ("See ::evetime.", vec![]),
            ("Call evetime::<usize>().", vec![]),
        ] {
            let start = field.find("evetime").unwrap();
            let parts = check_passage(&pipeline, &full_snapshot(field), start..start + 7);
            assert_eq!(parts, [Ok(expected)], "{field}");
        }

        let field = "See @evetime and teh team.";
        let typo = Correction::new(12..15, "the");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([
            Correction::new(0..7, "every time"),
            typo.clone(),
        ]));
        let parts = check_passage(&pipeline, &full_snapshot(field), 5..field.len());
        assert_eq!(parts, [Ok(vec![typo])]);

        let field = "Message @jane.teh about teh trip.";
        let start = field.find("teh").unwrap();
        let typo = Correction::new(10..13, "the");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([
            Correction::new(0..3, "the"),
            typo.clone(),
        ]));
        let parts = check_passage(&pipeline, &full_snapshot(field), start..field.len());
        assert_eq!(parts, [Ok(vec![typo])]);
    }

    #[test]
    fn spelling_keeps_nested_variables_and_member_access_across_selection_edges() {
        for literal in [
            "${meeitngnotes:-${fallback}}",
            "${first:-${meeitngnotes:=${default}}}",
            r"${first:-\} meeitngnotes ${default}}",
            "meeitngnotes->render()",
            "item->meeitngnotes",
            "list->meeitngnotes->first",
            "client::meeitngnotes->open()",
        ] {
            let field = format!("Use {literal} in teh script.");
            let start = field.find("meeitngnotes").unwrap();
            let end = start + "meeitngnotes".len();
            let typo = field.find("teh").unwrap();
            for selection in [0..field.len(), start..end, 0..end, start..typo + 3] {
                let split = Correction::new(
                    start - selection.start..end - selection.start,
                    "meeting notes",
                );
                let mut proposed = vec![split];
                let mut expected = Vec::new();
                if selection.end > typo {
                    let offset = typo - selection.start;
                    expected.push(Correction::new(offset..offset + 3, "the"));
                    proposed.extend(expected.clone());
                }
                let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new(proposed));
                let parts = check_passage(&pipeline, &full_snapshot(&field), selection.clone());
                assert_eq!(parts, [Ok(expected)], "{field} {selection:?}");
            }
        }
    }

    #[test]
    fn spelling_keeps_a_selected_name_unless_the_field_shows_a_sentence_start() {
        let split = Correction::new(0..7, "Every time");
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([split.clone()]));
        for (prefix, selected, expected) in [
            ("I installed ", "Evetime a few days ago.", vec![]),
            (
                "I called Dr. ",
                "Evetime this morning, and she answered.",
                vec![],
            ),
            ("Ask Dr. ", "Evetime what happened, please.", vec![]),
            ("I waited. ", "Evetime I visit, we walk.", vec![split]),
        ] {
            let field = full_snapshot(format!("{prefix}{selected}"));
            let parts = check_passage(&pipeline, &field, prefix.len()..field.text.len());
            assert_eq!(parts, [Ok(expected)], "{prefix}{selected}");
        }
    }

    #[test]
    fn spelling_selection_protects_the_tail_of_a_shell_assignment() {
        let prefix = "Open /opt/teh; keep PATH=/opt/";
        let selected = "teh/bin beside teh file.";
        let field = format!("{prefix}{selected}");
        let prose_start = selected.rfind("teh").unwrap();
        let typo = Correction::new(prose_start..prose_start + 3, "the");
        let spelling = FakeCorrector::new([Correction::new(0..3, "the"), typo.clone()]);
        let pipeline = CorrectionPipeline::spelling_only(spelling);
        let parts = check_passage(&pipeline, &full_snapshot(&field), prefix.len()..field.len());
        assert_eq!(parts, [Ok(vec![typo])]);
    }

    #[test]
    fn spelling_selection_preserves_spelling_when_case_and_spelling_share_a_replacement() {
        let field = "I got the mesage yesterday";
        let pipeline = CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(
            0..6,
            "Message",
        )]));
        let parts = check_passage(&pipeline, &full_snapshot(field), 10..16);
        assert_eq!(parts, [Ok(vec![Correction::new(0..6, "message")])]);
    }

    #[test]
    fn spelling_selection_drops_the_first_capital_in_a_hyphenated_word() {
        let field = "I saw a well-known dog.";
        let pipeline =
            CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..4, "Well")]));
        let parts = check_passage(&pipeline, &full_snapshot(field), 8..18);
        assert_eq!(parts, [Ok(vec![])]);
    }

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
        let check = |range| check_passage(&SelectedOnly, &full_snapshot(field), range);
        // A request for this fragment alone would fail the assertion in prepare.
        assert_eq!(check(9..15), [Ok(vec![])]);
        assert_eq!(
            check(5..15),
            [Ok(vec![Correction::new(0..3, "the")]), Ok(vec![])]
        );
    }
}
