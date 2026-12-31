//! Review: the user accepts or skips Corrections one step at a time.

use std::{fmt, ops::Range, time::Duration};

use crate::{
    AppliedCorrection, Correction, CorrectionError, HotkeyOverrides, SurfaceFrame,
    command::Undo,
    flow_log::FlowLog,
    platform::{
        FieldId, GuardedReplace, PlatformAdapter, PlatformError, ReplaceGuard, ScreenRect,
        TextSnapshot,
    },
};

/// How long Review's keys stay caught after the last accept or skip. The add-on lets go by
/// itself at the deadline, so a stalled daemon can never hold Enter or Esc.
pub(crate) const REVIEW_LEASE: Duration = Duration::from_secs(60);

/// How much text to show on each side of the change.
const CONTEXT_CHARS: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    Accept,
    Skip,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewMark {
    Pending,
    Accepted,
    Skipped,
}

/// The line of text around a change, cut to one line.
#[derive(Clone, PartialEq, Eq)]
pub struct ReviewContext {
    pub before: String,
    pub after: String,
}

impl fmt::Debug for ReviewContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReviewContext")
            .finish_non_exhaustive()
    }
}

/// The keys the card shows. Where gram cannot catch keys in the field, they are the
/// trigger keys: `Esc` goes to the app, so the Rewrite shortcut closes Review.
/// The empty default keeps all hints hidden while capture is pending.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewKeys {
    /// Captured card keys stay fixed when the global shortcut labels change.
    pub captured: bool,
    pub accept: String,
    pub skip: String,
    /// `None` when gram cannot catch keys and the system uses no Rewrite shortcut.
    pub stop: Option<String>,
}

impl ReviewKeys {
    pub fn captured() -> Self {
        Self {
            captured: true,
            accept: "Enter".into(),
            skip: "Shift+Enter".into(),
            stop: Some("Esc".into()),
        }
    }
}

/// One Review step: the change, its context and how far Review has come.
#[derive(Clone, PartialEq)]
pub struct ReviewCard {
    pub frame: SurfaceFrame,
    pub rect: ScreenRect,
    /// Zero-based position of the step shown.
    pub index: usize,
    pub total: usize,
    /// The field's text this step replaces, and what it becomes.
    pub from: String,
    pub to: String,
    pub context: ReviewContext,
    /// One mark per step, in order.
    pub marks: Vec<ReviewMark>,
    pub keys: ReviewKeys,
}

impl fmt::Debug for ReviewCard {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReviewCard")
            .field("index", &self.index)
            .field("total", &self.total)
            .field("marks", &self.marks)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

/// What Review leaves behind once every step has an answer.
pub(crate) struct ReviewOutcome {
    pub changes: Vec<AppliedCorrection>,
    pub skipped: usize,
    /// Only part of the field was read or checked.
    pub partial: bool,
    /// Puts every accepted Correction back in one guarded replace. `None` if nothing was accepted.
    pub undo: Option<Undo>,
}

pub(crate) struct ReviewSession {
    field: FieldId,
    /// The text as gram read it.
    original: TextSnapshot,
    /// The text now: `original` with the accepted Corrections applied.
    current: TextSnapshot,
    /// Where the reviewed passage starts in the snapshot's text.
    base: usize,
    passage_len: usize,
    /// Part of the passage was not checked.
    missed: bool,
    /// How many steps the card on screen counts.
    shown_steps: usize,
    /// What Review asks about, in order. Ranges are relative to the passage as read.
    steps: Vec<Correction>,
    marks: Vec<ReviewMark>,
    position: usize,
    /// How far accepted Corrections moved the text after them.
    shift: isize,
    /// Confirmed replacements in original snapshot coordinates, in step order.
    accepted: Vec<Correction>,
    undo_per_step: bool,
    rect: ScreenRect,
    /// Whether gram holds Review's keys. Without them the trigger keys answer and close.
    pub(crate) catches_keys: bool,
    /// The configured shortcuts, for a card whose platform cannot say what is bound.
    pub(crate) hotkeys: Box<HotkeyOverrides>,
    /// The card now showing, and whether the shell has drawn it.
    frame: SurfaceFrame,
    drawn: bool,
}

impl ReviewSession {
    /// A Review of `passage` in the snapshot's text, with no steps yet.
    pub(crate) fn new(
        field: FieldId,
        snapshot: TextSnapshot,
        passage: Range<usize>,
        rect: ScreenRect,
    ) -> Self {
        Self {
            field,
            current: snapshot.clone(),
            original: snapshot,
            base: passage.start,
            passage_len: passage.len(),
            marks: Vec::new(),
            steps: Vec::new(),
            position: 0,
            missed: false,
            shown_steps: 0,
            shift: 0,
            accepted: Vec::new(),
            undo_per_step: false,
            rect,
            catches_keys: false,
            hotkeys: Box::default(),
            frame: SurfaceFrame::new(),
            drawn: false,
        }
    }

    /// Add the Corrections of the next part as steps after the ones there are. They are against
    /// the passage as read and may be unordered.
    pub(crate) fn add(&mut self, corrections: Vec<Correction>) -> Result<(), CorrectionError> {
        let passage = &self.original.text[self.base..self.base + self.passage_len];
        let steps = review_steps(passage, corrections)?;
        let asked_to = self.steps.last().map_or(0, |step| step.range.end);
        if steps
            .first()
            .is_some_and(|step| step.range.start < asked_to)
        {
            return Err(CorrectionError::InvalidOutput);
        }
        self.steps.extend(steps);
        self.marks.resize(self.steps.len(), ReviewMark::Pending);
        Ok(())
    }

    /// Whether the card on screen shows fewer steps than there are now.
    pub(crate) fn has_grown(&self) -> bool {
        self.steps.len() > self.shown_steps
    }

    pub(crate) fn has_steps(&self) -> bool {
        !self.steps.is_empty()
    }

    /// Only part of the field was read.
    pub(crate) fn truncated(&self) -> bool {
        self.original.truncated
    }

    /// Some of the passage could not be checked.
    pub(crate) fn mark_missed(&mut self) {
        self.missed = true;
    }

    pub(crate) fn field(&self) -> &FieldId {
        &self.field
    }

    /// A card is about to go up: the user may answer it only after `confirm_draw`.
    pub(crate) fn await_draw(&mut self) {
        self.frame = SurfaceFrame::new();
        self.drawn = false;
    }

    /// The shell drew `frame`. Returns true when that is the card now showing and this is the
    /// first report of it.
    pub(crate) fn confirm_draw(&mut self, frame: SurfaceFrame) -> bool {
        let first_time = self.frame == frame && !self.drawn;
        self.drawn |= first_time;
        first_time
    }

    pub(crate) fn is_drawn(&self) -> bool {
        self.drawn
    }

    /// Whether `frame` is the card currently showing and has been reported drawn.
    pub(crate) fn matches_drawn_card(&self, frame: SurfaceFrame) -> bool {
        self.drawn && self.frame == frame
    }

    pub(crate) fn is_done(&self) -> bool {
        self.position >= self.steps.len()
    }

    pub(crate) fn skip(&mut self) {
        if !self.is_done() {
            self.marks[self.position] = ReviewMark::Skipped;
            self.position += 1;
        }
    }

    /// Land the current step in the field as one guarded replace.
    pub(crate) async fn accept(
        &mut self,
        platform: &impl PlatformAdapter,
        log: FlowLog<'_>,
    ) -> Result<(), crate::SurfaceError> {
        let Some(step) = self.steps.get(self.position) else {
            return Ok(());
        };
        let (start, end) = (self.shifted(step.range.start), self.shifted(step.range.end));
        // The first accept checks the whole snapshot. Any write drops the toolkit's selection
        // state, so after that only the text is compared.
        let guard = if self.accepted.is_empty() {
            ReplaceGuard::Snapshot
        } else {
            ReplaceGuard::TextOnly
        };
        let edits = [Correction::new(start..end, step.replacement.clone())];
        let outcome = log
            .replace(
                platform,
                GuardedReplace {
                    field: &self.field,
                    expected: &self.current,
                    guard,
                    edits: &edits,
                },
            )
            .await?;
        if let Some(error) = outcome.error {
            return Err(crate::SurfaceError::Platform(error));
        }
        if !outcome.is_complete(1) {
            return Err(crate::SurfaceError::Platform(PlatformError::Changed));
        }
        let written = &outcome
            .confirmed(&edits)
            .map_err(crate::SurfaceError::Platform)?[0]
            .replacement;
        // Ask while the adapter still has the write target. A focus check
        // before a later Skip can refresh its metadata.
        if self.accepted.is_empty() {
            self.undo_per_step = platform.review_undo_per_step(&self.field).await;
        }
        self.current.text.replace_range(start..end, written);
        self.current.selection = None;
        self.shift += written.len() as isize - (end - start) as isize;
        self.accepted.push(Correction::new(
            self.base + step.range.start..self.base + step.range.end,
            written,
        ));
        self.marks[self.position] = ReviewMark::Accepted;
        self.position += 1;
        Ok(())
    }

    /// An offset in the passage as read, as an offset in the text now. Only offsets at or after
    /// the last accepted Correction are asked for, because steps are taken in order.
    fn shifted(&self, offset: usize) -> usize {
        (self.base as isize + offset as isize + self.shift) as usize
    }

    pub(crate) fn card(&mut self, keys: ReviewKeys) -> ReviewCard {
        self.shown_steps = self.steps.len();
        let index = self.position.min(self.steps.len() - 1);
        let step = &self.steps[index];
        let (start, end) = (self.shifted(step.range.start), self.shifted(step.range.end));
        ReviewCard {
            frame: self.frame,
            rect: self.rect,
            index,
            total: self.steps.len(),
            from: self.current.text[start..end].to_owned(),
            to: step.replacement.clone(),
            context: context(&self.current.text, start..end),
            marks: self.marks.clone(),
            keys,
        }
    }

    pub(crate) fn finish(self) -> ReviewOutcome {
        let skipped = self
            .marks
            .iter()
            .filter(|mark| **mark == ReviewMark::Skipped)
            .count();
        let original_end = self.accepted.last().map(|edit| edit.range.end);
        let (changes, mut inverse) =
            crate::correction_run::changes_and_inverse(&self.original.text, self.accepted);
        // Keep the single replacement for editors that can restore the whole span.
        if let (Some(end), [first, .., last]) = (original_end, inverse.as_slice())
            && !self.undo_per_step
        {
            inverse = vec![Correction::new(
                first.range.start..last.range.end,
                &self.original.text[first.range.start..end],
            )];
        }
        let undo = (!inverse.is_empty()).then_some(Undo {
            field: self.field,
            expected: self.current,
            inverse,
        });
        ReviewOutcome {
            changes,
            skipped,
            partial: self.original.truncated || self.missed,
            undo,
        }
    }
}

/// The steps Review asks about. Each step is one Correction, except that an article
/// and the word right after it share a step when the article changes between `a` and `an`
/// and the next Correction rewrites the word right after it.
///
/// Why: the Correction pipeline puts "a aple" → "an apple" in two Corrections, one for the
/// article and one for the spelling. Accept only the spelling and the field reads "a apple",
/// a new error. The article follows the word it stands before, so the pair goes together.
/// Merged, a step is one guarded replace, so it lands whole or not at all. The tests on real
/// engine output in `docs/review-dependencies.md` found no other pair that needs this.
///
/// `corrections` may be unordered and hold no-ops. Overlapping ranges are invalid output.
pub fn review_steps(
    passage: &str,
    corrections: Vec<Correction>,
) -> Result<Vec<Correction>, CorrectionError> {
    let corrections = crate::correction::normalize_edits(passage, corrections)?;
    let mut steps: Vec<Correction> = Vec::with_capacity(corrections.len());
    // The last step is a lone a/an change, waiting for the word after it.
    let mut article_waiting = false;
    for edit in corrections {
        let gap = steps
            .last()
            .map(|last| &passage[last.range.end..edit.range.start]);
        if article_waiting
            && gap.is_some_and(|gap| !gap.is_empty() && gap.chars().all(char::is_whitespace))
            && is_word(passage[edit.range.clone()].trim())
            && is_word(edit.replacement.trim())
        {
            let last = steps.last_mut().expect("an article step");
            last.replacement.push_str(gap.unwrap_or_default());
            last.replacement.push_str(&edit.replacement);
            last.range.end = edit.range.end;
            article_waiting = false;
        } else {
            article_waiting = is_article_change(&passage[edit.range.clone()], &edit.replacement);
            steps.push(edit);
        }
    }
    Ok(steps)
}

/// `a` becomes `an` or the other way round, in any case. A change of case alone is not one.
fn is_article_change(before: &str, after: &str) -> bool {
    (before.eq_ignore_ascii_case("a") && after.eq_ignore_ascii_case("an"))
        || (before.eq_ignore_ascii_case("an") && after.eq_ignore_ascii_case("a"))
}

/// A spelled word: letters, with apostrophes and hyphens inside. Not punctuation or nothing.
fn is_word(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_alphabetic)
        && text
            .chars()
            .all(|c| c.is_alphabetic() || c == '\'' || c == '\u{2019}' || c == '-')
}

/// A short line of the field's text around `span`, on one line.
fn context(text: &str, span: Range<usize>) -> ReviewContext {
    let flat = |c: char| if c.is_control() { ' ' } else { c };
    let before_all = &text[..span.start];
    let skip = before_all.chars().count().saturating_sub(CONTEXT_CHARS);
    let cut_before = skip > 0;
    let mut before: String = before_all.chars().skip(skip).map(flat).collect();
    if cut_before {
        before.insert(0, '…');
    }
    let after_all = &text[span.end..];
    let mut after: String = after_all.chars().take(CONTEXT_CHARS).map(flat).collect();
    if after_all.chars().count() > CONTEXT_CHARS {
        after.push('…');
    }
    ReviewContext { before, after }
}
