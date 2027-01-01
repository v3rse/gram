//! Chromium and Electron fields.
//!
//! Gram reads the correction window through AT-SPI and limits it to [`READ_CAP`] bytes.
//! That is what Chromium's input method side sees, and it is
//! the limit the spec sets. Writing cannot use AT-SPI: Chromium's fields have no
//! `EditableText`. gram selects the range through AT-SPI and asks the fcitx5
//! add-on to commit the new text. Each Correction has its own edit. gram can
//! reverse the whole batch with one guarded undo.
//!
//! This module holds the decisions and the order of steps. It talks to the field
//! through [`CommitField`], so tests can drive it without a desktop.

use std::{ops::Range, time::Duration};

use gram_core::platform::{
    FixContinuation, GuardedReplace, PlatformError, PlatformResult, ReplaceGuard, ReplaceOutcome,
    TextSnapshot,
};
use tokio::time::Instant;

/// The most bytes of a field gram reads in Chromium and Electron.
pub(crate) const READ_CAP: usize = 4000;

/// How far from a window edge gram looks for a word break, so a Correction never
/// sees half a word.
const BREAK_REACH: usize = 200;

/// How long gram waits for the app to show its selection and then the edit, its reads of
/// the field included, and how long it pauses between looks.
const SETTLE_BUDGET: Duration = Duration::from_secs(1);
const SETTLE_STEP: Duration = Duration::from_millis(20);
/// A field with hundreds of paragraphs is slow to read. Each edit wait still gets this many looks.
const SETTLE_LOOKS: u32 = 3;

/// How gram writes to a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// The toolkit's own AT-SPI editing (GTK).
    Toolkit,
    /// AT-SPI selects, the fcitx5 add-on commits (Chromium and Electron).
    Commit,
}

impl Route {
    /// `toolkit` is the name an application reports on its AT-SPI root. Chromium
    /// reports `Chromium`, and so does every Electron app built on it, such as Slack
    /// and Discord, and Chromium's app windows.
    pub(crate) fn for_toolkit(toolkit: &str) -> Self {
        if toolkit.eq_ignore_ascii_case("chromium") {
            Self::Commit
        } else {
            Self::Toolkit
        }
    }
}

/// Whether a guard needs the exact selection or is waiting for it to clear.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectionRead {
    Exact,
    Collapsed,
    /// A confirmed selection changes the requested passage. An unknown
    /// position alone says nothing about a repeated Fix.
    Repeat,
}

/// What the replace steps need from a field.
pub(crate) trait CommitField {
    async fn verify_focus(&self) -> PlatformResult<()>;
    /// `None` while the selection cannot be placed, or is still present in `Collapsed` mode.
    async fn position(&self, selection: SelectionRead) -> PlatformResult<Option<FieldPosition>>;
    /// Discard the selection gram requested for the edit that just settled.
    fn clear_requested_selection(&self);
    async fn read_range(&self, range: Range<usize>) -> PlatformResult<String>;
    /// Does this range include a separator synthesized by the last measurement?
    fn crosses_block_join(&self, range: &Range<usize>) -> PlatformResult<bool>;
    async fn verify_move(
        &self,
        before: &FieldPosition,
        picked: &Range<usize>,
    ) -> PlatformResult<()>;
    async fn select(&self, range: Range<usize>) -> PlatformResult<()>;
    async fn begin_write(&self) -> PlatformResult<u64>;
    async fn write_revision(&self, token: u64) -> PlatformResult<u64>;
    /// An error means that the edit was not sent.
    async fn try_commit(&self, request: &CommitRequest<'_>) -> PlatformResult<Delivery>;
}

/// What became of an edit handed to the add-on.
pub(crate) enum Delivery {
    Sent,
    /// Not sent: the add-on has not seen gram's selection yet.
    Pending,
    /// The add-on's reply was lost, so the edit may or may not have been sent.
    Unknown(PlatformError),
}

pub(crate) struct CommitRequest<'a> {
    pub(crate) token: u64,
    pub(crate) min_revision: u64,
    pub(crate) count: usize,
    pub(crate) start: usize,
    pub(crate) range: Range<usize>,
    pub(crate) expected: &'a str,
    pub(crate) replacement: &'a str,
}

/// A field's size, caret, and selection, in AT-SPI characters.
#[derive(Clone)]
pub(crate) struct FieldPosition {
    pub(crate) count: usize,
    pub(crate) caret: usize,
    pub(crate) selection: Option<Range<usize>>,
}

impl FieldPosition {
    pub(crate) fn range(&self) -> Range<usize> {
        self.selection.clone().unwrap_or(self.caret..self.caret)
    }

    /// The same selection with the caret at the same end of it.
    fn is_at(&self, other: &Self) -> bool {
        self.count == other.count && self.caret == other.caret && self.range() == other.range()
    }
}

/// Chromium flattens adjacent static leaves into one string. Moving across
/// their boundary can reveal markup or turn a link into an object, invalidating
/// both the requested selection and the offsets needed to restore it.
/// A text leaf contributes its character count. A separator (an object
/// placeholder or a line break) contributes one character.
pub(crate) fn check_inline_move(
    block: Range<usize>,
    children: &[Option<usize>],
    before: &Range<usize>,
    picked: &Range<usize>,
) -> PlatformResult<()> {
    let start = before.start.min(picked.start);
    let end = before.end.max(picked.end);
    let mut offset = block.start;
    let mut previous_text = false;
    for child in children {
        // Moving past a separator is safe. Selecting it for replacement
        // can turn the line breaks into new blocks and invalidate Undo.
        if child.is_none() && picked.contains(&offset) {
            return Err(PlatformError::Unsupported);
        }
        if previous_text
            && child.is_some()
            && (start < block.start || end > block.end || (start..=end).contains(&offset))
        {
            return Err(PlatformError::Changed);
        }
        offset = offset
            .checked_add(child.unwrap_or(1))
            .ok_or(PlatformError::Changed)?;
        previous_text = child.is_some();
    }
    if offset != block.end {
        return Err(PlatformError::Changed);
    }
    Ok(())
}

/// Read at most `READ_CAP` bytes from AT-SPI, around the selection or caret.
///
/// The position is asked for once. gram has changed nothing yet, so a selection that
/// cannot be placed refuses the field: asking again could show only a caret where the
/// user had selected something.
pub(crate) async fn snapshot<P, F>(
    position: impl FnOnce() -> P,
    mut read: impl FnMut(Range<usize>) -> F,
) -> PlatformResult<TextSnapshot>
where
    P: Future<Output = PlatformResult<Option<FieldPosition>>>,
    F: Future<Output = PlatformResult<String>>,
{
    let position = position().await?.ok_or(PlatformError::Changed)?;
    let anchor = position.range().start;
    if position.range().end > position.count || position.caret > position.count {
        return Err(PlatformError::Changed);
    }
    let left_budget = if position.selection.is_some() {
        0
    } else {
        READ_CAP / 2
    };
    let (mut start, mut before) =
        read_bounded(&mut read, anchor, anchor, left_budget, true).await?;
    let (end, after) = read_bounded(
        &mut read,
        anchor,
        position.count - anchor,
        READ_CAP - before.len(),
        false,
    )
    .await?;
    if end == position.count {
        let (outer_start, mut extra) = read_bounded(
            &mut read,
            start,
            start,
            READ_CAP - before.len() - after.len(),
            true,
        )
        .await?;
        extra.push_str(&before);
        before = extra;
        start = outer_start;
    }
    before.push_str(&after);
    let text = before;
    let protected_start = byte_offset(&text, anchor - start);
    let protected_end = byte_offset(&text, position.range().end - start);
    let mut first = 0;
    let mut last = text.len();
    if start > 0 {
        let reach = floor_boundary(&text, BREAK_REACH.min(protected_start));
        if let Some((byte, space)) = text[..reach]
            .char_indices()
            .find(|(_, ch)| ch.is_whitespace())
        {
            first = byte + space.len_utf8();
        }
    }
    if end < position.count {
        let protected_end = if position.range().end > end {
            protected_start
        } else {
            protected_end
        };
        let reach = ceil_boundary(
            &text,
            text.len().saturating_sub(BREAK_REACH).max(protected_end),
        );
        if let Some(space) = text[reach..].rfind(char::is_whitespace)
            && reach + space > protected_start
        {
            last = reach + space;
        }
    }
    let selection = position.selection.and_then(|_| {
        let end = protected_end.min(last);
        (protected_start < end).then(|| protected_start - first..end - first)
    });
    Ok(TextSnapshot {
        text: text[first..last].to_owned(),
        start: start + text[..first].chars().count(),
        selection,
        caret: Some(position.caret),
        truncated: start > 0 || end < position.count,
    })
}

/// Request only as many characters as can fit even at four bytes each. ASCII
/// leaves room for more, so subsequent requests fill the remaining budget.
async fn read_bounded<F: Future<Output = PlatformResult<String>>>(
    read: &mut impl FnMut(Range<usize>) -> F,
    mut edge: usize,
    mut available: usize,
    mut budget: usize,
    backwards: bool,
) -> PlatformResult<(usize, String)> {
    let mut chunks = Vec::new();
    while available > 0 && budget >= 4 {
        let count = available.min(budget / 4);
        let range = if backwards {
            edge - count..edge
        } else {
            edge..edge + count
        };
        let chunk = read(range.clone()).await?;
        if chunk.chars().count() != count {
            return Err(PlatformError::Changed);
        }
        edge = if backwards { range.start } else { range.end };
        budget -= chunk.len();
        available -= count;
        chunks.push(chunk);
    }
    if backwards {
        chunks.reverse();
    }
    Ok((edge, chunks.concat()))
}

/// Apply each Correction in the original input context. Keep the unedited
/// spans between Corrections out of the input method's commits.
pub(crate) async fn replace(
    field: &impl CommitField,
    request: GuardedReplace<'_>,
) -> PlatformResult<ReplaceOutcome> {
    replace_batch(field, request, false).await
}

/// A single accepted passage and its inverse must refuse a known unsafe
/// selection move before any earlier line can change.
pub(crate) async fn replace_rewrite(
    field: &impl CommitField,
    request: GuardedReplace<'_>,
) -> PlatformResult<ReplaceOutcome> {
    replace_batch(field, request, true).await
}

async fn replace_batch(
    field: &impl CommitField,
    request: GuardedReplace<'_>,
    preflight_moves: bool,
) -> PlatformResult<ReplaceOutcome> {
    request.validate()?;
    if request
        .edits
        .iter()
        .any(|edit| edit.replacement.contains(['\0', '\r']))
    {
        return Err(PlatformError::InvalidRange);
    }
    let guard = SnapshotGuard {
        start: request.expected.start,
        truncated: request.expected.truncated,
        guard: request.guard,
        selection: request.expected.selection.as_ref(),
    };
    let mut window = request.expected.text.clone();
    let mut current = guard
        .check_initial(field, &window, request.expected.caret)
        .await?;
    if request
        .edits
        .iter()
        .all(|edit| window[edit.range.clone()] == edit.replacement)
    {
        return Ok(ReplaceOutcome::complete(request.edits.len()));
    }

    if preflight_moves && request.edits.len() > 1 {
        verify_rewrite_moves(field, &request, current.clone()).await?;
    }

    // A raw multiline commit can rebuild the editor's blocks. Check every
    // removed break before starting the batch, even when the selection
    // already matches or the add-on would delete from a collapsed caret.
    for correction in request.edits {
        let old = &window[correction.range.clone()];
        if old.contains('\n') {
            let edit = minimal_edit(old, &correction.replacement);
            if edit.removed.contains('\n') {
                let from = guard.start + char_offset(&window, correction.range.start + edit.start);
                let to = from + edit.removed.chars().count();
                // A synthetic join cannot be committed. Let the normal
                // per-edit check stop there and keep the confirmed prefix.
                if !field.crosses_block_join(&(from..to))? {
                    field.verify_move(&current, &(from..to)).await?;
                }
            }
        }
    }

    let token = field.begin_write().await?;
    let mut applied = 0;
    let mut in_doubt = false;
    let mut caret = current.caret;
    let mut old_end = 0;
    let mut new_end = 0;
    let result = async {
        for correction in request.edits {
            let start = new_end + (correction.range.start - old_end);
            let end = start + correction.range.len();
            old_end = correction.range.end;
            new_end = start + correction.replacement.len();
            let edit = minimal_edit(&window[start..end], &correction.replacement);
            if edit.removed.is_empty() && edit.inserted.is_empty() {
                applied += 1;
                continue;
            }
            if edit.removed.contains('\u{fffc}') || edit.inserted.contains('\u{fffc}') {
                return Err(PlatformError::Unsupported);
            }

            let first = start + edit.start;
            let last = first + edit.removed.len();
            let from = guard.start + char_offset(&window, first);
            let to = from + edit.removed.chars().count();
            let inserted = edit.inserted.chars().count();
            let deadline = guard
                .apply_edit(
                    field,
                    &current,
                    CommitRequest {
                        token,
                        min_revision: 0,
                        count: current.count,
                        start: guard.start,
                        range: from..to,
                        expected: &window,
                        replacement: edit.inserted,
                    },
                    &mut in_doubt,
                )
                .await?;

            let count = current.count - (to - from) + inserted;
            let collapsed = from + inserted;
            window.replace_range(first..last, edit.inserted);
            caret = shifted(caret, from..to, inserted);
            current = guard
                .settled(field, token, &window, count, collapsed..collapsed, deadline)
                .await?;
            in_doubt = false;
            applied += 1;
        }
        Ok(())
    }
    .await;

    let (error, continuation) = match result {
        Ok(()) => {
            // Even when the last edit left the caret in place, the next part must
            // still find that collapsed caret before moving the selection.
            let continuation = if caret == current.caret
                || guard
                    .restore_caret(field, token, &window, &current, caret)
                    .await
                    .is_ok()
            {
                FixContinuation::Caret(caret)
            } else {
                FixContinuation::Interrupted
            };
            (None, continuation)
        }
        Err(error) => {
            if applied == 0 && !in_doubt {
                return Err(error);
            }
            (Some(error), FixContinuation::TextOnly)
        }
    };
    Ok(ReplaceOutcome {
        applied,
        error,
        unconfirmed: in_doubt,
        reason: None,
        normalized: None,
        continuation,
    })
}

// Chromium deletes backwards from a collapsed caret for an empty commit.
fn commit_selection(range: &Range<usize>, replacement: &str) -> Range<usize> {
    if replacement.is_empty() {
        range.end..range.end
    } else {
        range.clone()
    }
}

/// Check the sequence against the layout measured by check_initial. No
/// selection moves here. apply_edit repeats each check on the live field.
async fn verify_rewrite_moves(
    field: &impl CommitField,
    request: &GuardedReplace<'_>,
    mut before: FieldPosition,
) -> PlatformResult<()> {
    let text = &request.expected.text;
    for line in request.edits {
        let edit = minimal_edit(&text[line.range.clone()], &line.replacement);
        let from = request.expected.start + char_offset(text, line.range.start + edit.start);
        let to = from + edit.removed.chars().count();
        let picked = commit_selection(&(from..to), edit.inserted);
        if before.range() != picked {
            field.verify_move(&before, &picked).await?;
        }
        // In the original layout the caret after the inserted text maps to
        // the end of the removed text, even when the lengths differ.
        before.caret = to;
        before.selection = None;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct SnapshotGuard<'a> {
    start: usize,
    truncated: bool,
    guard: ReplaceGuard,
    selection: Option<&'a Range<usize>>,
}

impl SnapshotGuard<'_> {
    /// The edits are already confirmed. Only a later automatic write depends on this result.
    async fn restore_caret(
        self,
        field: &impl CommitField,
        token: u64,
        window: &str,
        previous: &FieldPosition,
        caret: usize,
    ) -> PlatformResult<()> {
        field.write_revision(token).await?;
        if !self.check(field, window).await?.is_at(previous) {
            return Err(PlatformError::Changed);
        }
        field.select(caret..caret).await?;

        // SetSelection can return before the caret moves across paragraphs. Bound all
        // reads together, including a stalled reply. Never repeat the move or the edit.
        let restored = FieldPosition {
            count: previous.count,
            caret,
            selection: None,
        };
        tokio::time::timeout(SETTLE_BUDGET, async {
            loop {
                field.write_revision(token).await?;
                field.verify_focus().await?;
                match field.position(SelectionRead::Repeat).await? {
                    Some(state) if state.is_at(&restored) => return Ok(()),
                    Some(state) if !state.is_at(previous) => return Err(PlatformError::Changed),
                    _ => tokio::time::sleep(SETTLE_STEP).await,
                }
            }
        })
        .await
        .unwrap_or(Err(PlatformError::Changed))
    }

    async fn check_initial(
        self,
        field: &impl CommitField,
        expected: &str,
        caret: Option<usize>,
    ) -> PlatformResult<FieldPosition> {
        let state = self.check(field, expected).await?;
        if self.guard == ReplaceGuard::Snapshot
            && (caret != Some(state.caret)
                || !selection_matches(
                    state.selection.as_ref(),
                    self.start,
                    expected,
                    self.selection,
                ))
        {
            return Err(PlatformError::Changed);
        }
        Ok(state)
    }

    /// The field as it is now, if it still holds `expected`. A selection that cannot be
    /// placed counts as a change.
    async fn check(
        self,
        field: &impl CommitField,
        expected: &str,
    ) -> PlatformResult<FieldPosition> {
        self.look(field, expected, SelectionRead::Exact)
            .await?
            .ok_or(PlatformError::Changed)
    }

    /// Like [`check`](Self::check), but lets the caller retry if the position is unavailable.
    async fn look(
        self,
        field: &impl CommitField,
        expected: &str,
        selection: SelectionRead,
    ) -> PlatformResult<Option<FieldPosition>> {
        field.verify_focus().await?;
        let Some(state) = field.position(selection).await? else {
            return Ok(None);
        };
        let end = self
            .start
            .checked_add(expected.chars().count())
            .ok_or(PlatformError::InvalidRange)?;
        if state.caret > state.count
            || state.range().end > state.count
            || end > state.count
            || (!self.truncated && (self.start != 0 || end != state.count))
            || field.read_range(self.start..end).await? != expected
        {
            return Err(PlatformError::Changed);
        }
        field.verify_focus().await?;
        Ok(Some(state))
    }

    /// Send one edit. Returns the deadline of its wait, which [`settled`](Self::settled) shares.
    /// Sets `in_doubt` once the edit may be on its way.
    async fn apply_edit(
        self,
        field: &impl CommitField,
        before: &FieldPosition,
        mut request: CommitRequest<'_>,
        in_doubt: &mut bool,
    ) -> PlatformResult<Instant> {
        let picked = commit_selection(&request.range, request.replacement);
        let moved = before.range() != picked;
        if moved {
            field.verify_move(before, &picked).await?;
        }
        let revision = field.write_revision(request.token).await?;
        let current = self.check(field, request.expected).await?;
        if !current.is_at(before) {
            return Err(PlatformError::Changed);
        }
        request.min_revision = revision + u64::from(moved);
        if moved {
            // The text and focus checks happen after the position read. Recheck
            // the position before AT-SPI sets a new selection over the user's.
            if !field
                .position(SelectionRead::Exact)
                .await?
                .is_some_and(|state| state.is_at(before))
            {
                return Err(PlatformError::Changed);
            }
            field.select(picked.clone()).await?;
        }

        let picked = FieldPosition {
            count: before.count,
            // gram's selection has its caret at the end. One that gram did not have to move
            // is the user's, and can run backwards.
            caret: if moved { picked.end } else { current.caret },
            selection: Some(picked),
        };
        let result = self
            .commit(field, &current, &picked, &request, in_doubt)
            .await;
        // Restore only if our selection is still there and no user input or
        // focus change interrupted the write.
        // Moving the selection while a commit is in flight could redirect it.
        if result.is_err()
            && !*in_doubt
            && moved
            && field.write_revision(request.token).await.is_ok()
            && self
                .check(field, request.expected)
                .await
                .is_ok_and(|state| state.is_at(&picked))
            // The writer can select something else during the text and focus reads.
            && field
                .position(SelectionRead::Exact)
                .await
                .is_ok_and(|state| state.is_some_and(|state| state.is_at(&picked)))
            && field.write_revision(request.token).await.is_ok()
        {
            let _ = field.select(before.range()).await;
        }
        result
    }

    async fn commit(
        self,
        field: &impl CommitField,
        before: &FieldPosition,
        picked: &FieldPosition,
        request: &CommitRequest<'_>,
        in_doubt: &mut bool,
    ) -> PlatformResult<Instant> {
        let deadline = Instant::now() + SETTLE_BUDGET;
        let mut wait = Settle::until(deadline);
        let mut pending_revision = None;
        while wait.look_again().await {
            let mut revision = field.write_revision(request.token).await?;
            // The add-on needs new surrounding text before it can commit. Keep checking
            // focus, but only read the exact range when we can try the write.
            if revision < request.min_revision || pending_revision == Some(revision) {
                field.verify_focus().await?;
                if wait.looks > 1 {
                    continue;
                }
                // The initial selection update can arrive during the focus check.
                // Check once more before the first pause, then use the usual polling.
                revision = field.write_revision(request.token).await?;
                if revision < request.min_revision {
                    continue;
                }
            }
            // The selection gram just set can show in only part of the field at first.
            let Some(state) = self
                .look(field, request.expected, SelectionRead::Exact)
                .await?
            else {
                continue;
            };
            if state.count != before.count {
                return Err(PlatformError::Changed);
            }
            if state.is_at(picked) {
                match field.try_commit(request).await? {
                    Delivery::Sent => {
                        *in_doubt = true;
                        return Ok(deadline);
                    }
                    Delivery::Pending => pending_revision = Some(revision),
                    Delivery::Unknown(error) => {
                        *in_doubt = true;
                        return Err(error);
                    }
                }
                continue;
            }
            // The caret and the selection are separate reads, so one look can have either
            // from before gram's move and the other from after it. Anything else is the
            // user's: a caret elsewhere means that gram's selection is already gone, even
            // if the look still shows it.
            let carets = [before.caret, picked.caret];
            let ranges = [before.range(), picked.range(), picked.caret..picked.caret];
            if !carets.contains(&state.caret) || !ranges.contains(&state.range()) {
                return Err(PlatformError::Changed);
            }
        }
        Err(PlatformError::Changed)
    }

    async fn settled(
        self,
        field: &impl CommitField,
        token: u64,
        expected: &str,
        count: usize,
        range: Range<usize>,
        deadline: Instant,
    ) -> PlatformResult<FieldPosition> {
        let mut wait = Settle::until(deadline);
        while wait.look_again().await {
            field.write_revision(token).await?;
            match self.look(field, expected, SelectionRead::Collapsed).await {
                Ok(Some(state)) if state.count == count && state.range() == range => {
                    field.clear_requested_selection();
                    return Ok(state);
                }
                Ok(_) | Err(PlatformError::Changed) => {}
                Err(error) => return Err(error),
            }
        }
        Err(PlatformError::Changed)
    }
}

/// One wait for the app: look, pause, and look again until the time is up.
struct Settle {
    deadline: Instant,
    looks: u32,
}

impl Settle {
    fn until(deadline: Instant) -> Self {
        Self { deadline, looks: 0 }
    }

    async fn look_again(&mut self) -> bool {
        if self.looks >= SETTLE_LOOKS && Instant::now() >= self.deadline {
            return false;
        }
        if self.looks > 0 {
            tokio::time::sleep(SETTLE_STEP).await;
        }
        self.looks += 1;
        true
    }
}

/// A confirmed edit can grow the window beyond READ_CAP. Check exactly the
/// range we wrote, even if a new snapshot would clip it or start elsewhere.
pub(crate) async fn written_selection(
    field: &impl CommitField,
    expected: &TextSnapshot,
) -> PlatformResult<Option<Range<usize>>> {
    let guard = SnapshotGuard {
        start: expected.start,
        truncated: expected.truncated,
        guard: ReplaceGuard::TextOnly,
        selection: None,
    };
    // A confirmed Chromium commit leaves a caret. Any selection is new.
    // Checking only for its presence avoids reading a prefix for offsets.
    let position = guard
        .look(field, &expected.text, SelectionRead::Repeat)
        .await?
        .ok_or(PlatformError::Unavailable)?;
    if expected.truncated
        && !(expected.start..=expected.start + expected.text.chars().count())
            .contains(&position.caret)
    {
        return Err(PlatformError::Changed);
    }
    Ok(None)
}

/// Does `live` (field character offsets) match `expected` (UTF-8 byte offsets clipped to `window`)?
fn selection_matches(
    live: Option<&Range<usize>>,
    start: usize,
    window: &str,
    expected: Option<&Range<usize>>,
) -> bool {
    let clipped = live.and_then(|range| {
        let end = start + window.chars().count();
        let from = range.start.clamp(start, end) - start;
        let to = range.end.clamp(start, end) - start;
        (from < to).then(|| byte_offset(window, from)..byte_offset(window, to))
    });
    if live.is_some_and(|range| !range.is_empty()) && clipped.is_none() {
        return false;
    }
    clipped.as_ref() == expected
}

/// Where a caret at `caret` goes when `removed` is replaced by `inserted` characters.
fn shifted(caret: usize, removed: Range<usize>, inserted: usize) -> usize {
    if caret >= removed.end {
        caret - removed.len() + inserted
    } else if caret > removed.start {
        removed.start + inserted
    } else {
        caret
    }
}

/// The smallest change that turns `old` into `new`: what to remove, where, and
/// what to put there. Committing only that keeps the commit short and leaves the
/// rest of a rich editor's text, and its formatting, alone.
struct Edit<'old, 'new> {
    /// Bytes into `old`.
    start: usize,
    removed: &'old str,
    inserted: &'new str,
}

fn minimal_edit<'old, 'new>(old: &'old str, new: &'new str) -> Edit<'old, 'new> {
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    prefix = floor_boundary(old, prefix);
    prefix = floor_boundary(new, prefix);
    let mut suffix = old.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(new.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while suffix > 0
        && !(old.is_char_boundary(old.len() - suffix) && new.is_char_boundary(new.len() - suffix))
    {
        suffix -= 1;
    }
    Edit {
        start: prefix,
        removed: &old[prefix..old.len() - suffix],
        inserted: &new[prefix..new.len() - suffix],
    }
}

fn char_offset(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

/// The byte offset of the `chars`th character, or the end of the text.
fn byte_offset(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(byte, _)| byte)
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    mod rewrite_blocks;
    use std::sync::Mutex;

    use gram_core::Correction;
    use gram_core::platform::FieldId;

    use super::*;

    async fn capped(text: &str, caret: usize, selection: Option<Range<usize>>) -> TextSnapshot {
        let mut bytes_read = 0;
        let position = FieldPosition {
            count: text.chars().count(),
            caret,
            selection,
        };
        let result = snapshot(
            || std::future::ready(Ok(Some(position))),
            |range| {
                let read = &text[byte_offset(text, range.start)..byte_offset(text, range.end)];
                bytes_read += read.len();
                std::future::ready(Ok(read.to_owned()))
            },
        )
        .await
        .unwrap();
        assert!(bytes_read <= READ_CAP, "AT-SPI returned {bytes_read} bytes");
        result
    }

    async fn fake_snapshot(fake: &Fake) -> TextSnapshot {
        let position = fake.position(SelectionRead::Exact).await.unwrap().unwrap();
        capped(&fake.text(), position.caret, position.selection).await
    }

    #[test]
    fn chromium_and_electron_commit_and_other_toolkits_write_themselves() {
        assert_eq!(Route::for_toolkit("Chromium"), Route::Commit);
        assert_eq!(Route::for_toolkit("chromium"), Route::Commit);
        for other in ["gtk", "GTK", "Qt", "Gecko", "", "Chromium Embedded"] {
            assert_eq!(Route::for_toolkit(other), Route::Toolkit, "{other}");
        }
    }

    #[tokio::test]
    async fn a_short_field_is_read_whole() {
        let snapshot = capped("teh dog", 7, Some(0..3)).await;
        assert_eq!(snapshot.text, "teh dog");
        assert_eq!(snapshot.start, 0);
        assert!(!snapshot.truncated);
        assert_eq!(snapshot.selection, Some(0..3));
    }

    #[tokio::test]
    async fn a_selection_is_reported_in_bytes_of_the_text_not_characters() {
        // "é" is two bytes: characters 5..8 are bytes 6..9.
        let snapshot = capped("café teh dog", 11, Some(5..8)).await;
        assert_eq!(&snapshot.text[snapshot.selection.unwrap()], "teh");
    }

    #[tokio::test]
    async fn a_field_over_the_cap_is_cut_to_about_four_thousand_bytes() {
        let text = "word ".repeat(1500); // 7500 bytes
        let snapshot = capped(&text, text.chars().count(), None).await;
        assert!(snapshot.truncated);
        assert!(snapshot.text.len() <= READ_CAP);
        assert!(snapshot.text.len() > READ_CAP - 2 * BREAK_REACH);
        assert_eq!(
            &text[snapshot.start..snapshot.start + snapshot.text.len()],
            snapshot.text
        );
    }

    #[tokio::test]
    async fn the_window_follows_the_caret_and_never_cuts_a_word() {
        // The caret sits in the middle of 9000 bytes of numbered words.
        let text: String = (0..1500).map(|n| format!("w{n:04} ")).collect();
        let caret = 4500;
        let snapshot = capped(&text, caret, None).await;
        assert!(snapshot.truncated);
        assert!(snapshot.start > 0 && snapshot.start + snapshot.text.len() < text.len());
        assert!(snapshot.start <= caret && caret <= snapshot.start + snapshot.text.len());
        // Starts after a space and ends before one: only whole words.
        assert!(text[..snapshot.start].ends_with(' '));
        assert!(text[snapshot.start + snapshot.text.len()..].starts_with(' '));
    }

    #[tokio::test]
    async fn a_window_at_the_end_of_the_field_still_fills_the_cap() {
        let text = "word ".repeat(1500);
        let snapshot = capped(&text, text.chars().count(), None).await;
        assert!(snapshot.start + snapshot.text.len() >= text.len() - BREAK_REACH);
    }

    #[tokio::test]
    async fn a_selection_starts_the_window_and_is_clipped_to_it() {
        let text = "word ".repeat(1500);
        let snapshot = capped(&text, 100, Some(10..7000)).await;
        assert!(snapshot.truncated);
        assert_eq!(snapshot.start, 10);
        assert_eq!(snapshot.selection, Some(0..snapshot.text.len()));
    }

    #[tokio::test]
    async fn trimming_a_capped_window_keeps_the_users_selection() {
        let text = format!(
            "{}abc{} {}",
            "x".repeat(1001),
            "x".repeat(7),
            "x".repeat(3988)
        );
        let snapshot = capped(&text, 1003, Some(1001..1003)).await;
        assert!(snapshot.truncated);
        assert_eq!(&snapshot.text[snapshot.selection.unwrap()], "ab");
    }

    #[tokio::test]
    async fn the_window_never_splits_a_character() {
        let text = "é".repeat(4000); // 8000 bytes
        let snapshot = capped(&text, 2000, None).await;
        assert!(snapshot.truncated);
        assert!(snapshot.text.len() <= READ_CAP);
        assert!(snapshot.text.chars().all(|c| c == 'é'));
    }

    #[test]
    fn a_smallest_edit_keeps_what_both_texts_share() {
        let edit = minimal_edit("a recieve b", "a receive b");
        assert_eq!((edit.start, edit.removed, edit.inserted), (5, "ie", "ei"));

        let edit = minimal_edit("teh dog", "the dog");
        assert_eq!((edit.start, edit.removed, edit.inserted), (1, "eh", "he"));

        let edit = minimal_edit("same", "same");
        assert_eq!((edit.removed, edit.inserted), ("", ""));

        let edit = minimal_edit("ab", "abc");
        assert_eq!((edit.start, edit.removed, edit.inserted), (2, "", "c"));
    }

    #[test]
    fn a_smallest_edit_never_splits_a_character() {
        // "é" and "è" share their first byte.
        let edit = minimal_edit("é", "è");
        assert_eq!((edit.removed, edit.inserted), ("é", "è"));
        let edit = minimal_edit("aé", "aè b");
        assert_eq!((edit.removed, edit.inserted), ("é", "è b"));
    }

    #[test]
    fn a_caret_moves_with_the_edit_before_it() {
        assert_eq!(shifted(20, 5..8, 3), 20);
        assert_eq!(shifted(20, 5..8, 5), 22);
        assert_eq!(shifted(20, 5..8, 1), 18);
        assert_eq!(shifted(6, 5..8, 4), 9); // inside the edit: after the new text
        assert_eq!(shifted(2, 5..8, 4), 2); // before it: unchanged
    }

    /// An in-memory Chromium field with an add-on that behaves like the real one.
    struct Fake {
        // In this fixture each line is a separate editable block.
        grouped: bool,
        state: Mutex<State>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Read {
        Revision,
        Focus,
        Position,
    }

    struct State {
        text: String,
        caret: usize,
        selection: Option<Range<usize>>,
        focused: bool,
        calls: Vec<String>,
        /// Commits are shown only after this many reads, as an app shows them late.
        show_after_reads: usize,
        /// Selection stays at the committed range for this many reads after the text updates.
        clear_selection_after_reads: usize,
        pending: Option<(String, usize)>,
        pending_selection_clears: usize,
        refuse_commit: Option<PlatformError>,
        /// The commit that follows this many others is made, but its reply is lost.
        lose_reply_after: Option<usize>,
        type_after_select: bool,
        /// A preview exposes three adjacent text nodes. Entering the middle
        /// one reveals delimiters and moves the selected letters with it.
        inline_preview: bool,
        moves: Vec<(Range<usize>, Range<usize>)>,
        styled: Option<Range<usize>>,
        interrupt_after: Option<usize>,
        unfocus_on_select_after: Option<usize>,
        writes: usize,
        caret_after_commit: Option<usize>,
        /// This many of the next position reads cannot place the selection.
        unplaced_reads: usize,
        /// Once a call starting with this word is made, this many of the next position reads
        /// cannot place the selection.
        unplaced_after: Option<(&'static str, usize)>,
        position_takes: Duration,
        /// After each select, this many position reads show the new caret but not the
        /// selection yet.
        caret_shows_first: usize,
        caret_only_reads: usize,
        /// After each select, the reads show this caret with gram's selection.
        caret_after_select: Option<usize>,
        /// A collapsed SetSelection returns before the editor publishes the caret.
        delay_restore: bool,
        select_after_last_read: Option<Range<usize>>,
        stall_after_restore: Option<Read>,
        reads_after_commit: usize,
        position_reads: usize,
        revision: u64,
        revision_reads: usize,
        surrounding_delay: usize,
        selection_on_revision: Option<Range<usize>>,
        caret_on_revision: Option<usize>,
        caret_on_position: Option<(usize, usize)>,
        selection_on_position: Option<(usize, Range<usize>)>,
        requested: Option<Range<usize>>,
    }

    impl Fake {
        fn new(text: &str, caret: usize) -> Self {
            Self {
                grouped: false,
                state: Mutex::new(State {
                    text: text.into(),
                    caret,
                    selection: None,
                    focused: true,
                    calls: Vec::new(),
                    show_after_reads: 0,
                    clear_selection_after_reads: 0,
                    pending: None,
                    pending_selection_clears: 0,
                    refuse_commit: None,
                    lose_reply_after: None,
                    type_after_select: false,
                    inline_preview: false,
                    moves: Vec::new(),
                    styled: None,
                    interrupt_after: None,
                    unfocus_on_select_after: None,
                    writes: 0,
                    caret_after_commit: None,
                    unplaced_reads: 0,
                    unplaced_after: None,
                    position_takes: Duration::ZERO,
                    caret_shows_first: 0,
                    caret_only_reads: 0,
                    caret_after_select: None,
                    delay_restore: false,
                    select_after_last_read: None,
                    stall_after_restore: None,
                    reads_after_commit: 0,
                    position_reads: 0,
                    revision: 2,
                    revision_reads: 0,
                    surrounding_delay: 0,
                    selection_on_revision: None,
                    caret_on_revision: None,
                    caret_on_position: None,
                    selection_on_position: None,
                    requested: None,
                }),
            }
        }

        fn text(&self) -> String {
            self.state.lock().unwrap().text.clone()
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        async fn stall(&self, read: Read) {
            let stalled = {
                let state = self.state.lock().unwrap();
                state.stall_after_restore == Some(read)
                    && state.unplaced_reads == 0
                    && state.writes > 0
                    && state
                        .calls
                        .last()
                        .is_some_and(|call| call.starts_with("select "))
            };
            if stalled {
                std::future::pending::<()>().await;
            }
        }

        /// Lose the selection if the last call was the one the test waits for.
        fn unplace_after(state: &mut State) {
            if let Some((kind, reads)) = state.unplaced_after
                && state
                    .calls
                    .last()
                    .is_some_and(|call| call.starts_with(kind))
            {
                state.unplaced_reads = reads;
                state.unplaced_after = None;
            }
        }
    }

    impl CommitField for Fake {
        async fn verify_focus(&self) -> PlatformResult<()> {
            self.stall(Read::Focus).await;
            if self.state.lock().unwrap().focused {
                Ok(())
            } else {
                Err(PlatformError::Changed)
            }
        }

        async fn position(&self, mode: SelectionRead) -> PlatformResult<Option<FieldPosition>> {
            self.stall(Read::Position).await;
            let takes = self.state.lock().unwrap().position_takes;
            if !takes.is_zero() {
                tokio::time::sleep(takes).await;
            }
            let mut state = self.state.lock().unwrap();
            state.position_reads += 1;
            if let Some((read, caret)) = state.caret_on_position
                && read == state.position_reads
            {
                state.caret = caret;
                state.caret_on_position = None;
            }
            if state
                .selection_on_position
                .as_ref()
                .is_some_and(|(read, _)| *read == state.position_reads)
            {
                state.selection = state.selection_on_position.take().map(|(_, range)| range);
            }
            if state.unplaced_reads > 0 {
                state.unplaced_reads -= 1;
                return Ok(None);
            }
            if let Some((text, remaining)) = state.pending.take() {
                if remaining == 0 {
                    state.text = text;
                } else {
                    state.pending = Some((text, remaining - 1));
                }
            }
            let selection = if state.caret_only_reads > 0 {
                state.caret_only_reads -= 1;
                None
            } else if state.pending_selection_clears > 0 {
                state.pending_selection_clears -= 1;
                let current = state.selection.clone();
                if state.pending_selection_clears == 0 {
                    state.selection = None;
                }
                current
            } else {
                state.selection.clone()
            };
            // Model a selection arriving between GetNSelections and the separate
            // caret and character-count calls on the flat Chromium route.
            if mode == SelectionRead::Repeat
                && state
                    .select_after_last_read
                    .as_ref()
                    .is_some_and(|range| range.end == state.caret)
            {
                state.selection = state.select_after_last_read.take();
            }
            if mode == SelectionRead::Collapsed && selection.is_some() {
                return Ok(None);
            }
            if mode == SelectionRead::Repeat && selection.is_some() {
                return Err(PlatformError::Changed);
            }
            Ok(Some(FieldPosition {
                count: state.text.chars().count(),
                caret: state.caret,
                selection,
            }))
        }

        fn clear_requested_selection(&self) {
            self.state.lock().unwrap().requested = None;
        }

        async fn read_range(&self, range: Range<usize>) -> PlatformResult<String> {
            let mut state = self.state.lock().unwrap();
            if state.writes != 0 {
                state.reads_after_commit += 1;
            }
            Ok(state.text
                [byte_offset(&state.text, range.start)..byte_offset(&state.text, range.end)]
                .into())
        }

        fn crosses_block_join(&self, range: &Range<usize>) -> PlatformResult<bool> {
            let state = self.state.lock().unwrap();
            Ok(self.grouped
                && state.text
                    [byte_offset(&state.text, range.start)..byte_offset(&state.text, range.end)]
                    .contains('\n'))
        }

        async fn verify_move(
            &self,
            before: &FieldPosition,
            picked: &Range<usize>,
        ) -> PlatformResult<()> {
            if self.crosses_block_join(picked)? {
                return Err(PlatformError::Unsupported);
            }
            let mut state = self.state.lock().unwrap();
            state.moves.push((before.range(), picked.clone()));
            if state.inline_preview {
                // Only the last paragraph has adjacent static text nodes.
                let start = state
                    .text
                    .rsplit_once('\n')
                    .map_or(0, |(prefix, _)| prefix.chars().count() + 1);
                if before.range().end >= start || picked.end >= start {
                    check_inline_move(
                        start..before.count,
                        &[Some(12), Some(3), Some(15)],
                        &before.range(),
                        picked,
                    )?;
                }
            }
            Ok(())
        }

        async fn select(&self, range: Range<usize>) -> PlatformResult<()> {
            let mut state = self.state.lock().unwrap();
            state
                .calls
                .push(format!("select {}..{}", range.start, range.end));
            if range.is_empty() && state.delay_restore {
                state.caret_on_position = Some((state.position_reads + 2, range.end));
            } else {
                state.caret = state.caret_after_select.unwrap_or(range.end);
            }
            state.selection = (!range.is_empty()).then_some(range);
            state.requested = state.selection.clone();
            if state.inline_preview && state.selection == Some(13..15) {
                state.text.insert(15, '`');
                state.text.insert(12, '`');
                state.selection = Some(14..16);
                state.caret = 16;
            }
            state.revision += 1;
            state.caret_only_reads = state.caret_shows_first;
            if state.unfocus_on_select_after == Some(state.writes) {
                state.focused = false;
            }
            Self::unplace_after(&mut state);
            if std::mem::take(&mut state.type_after_select) {
                state.text.push('!');
                state.caret = state.text.chars().count();
                state.selection = None;
            }
            Ok(())
        }

        async fn begin_write(&self) -> PlatformResult<u64> {
            self.verify_focus().await?;
            Ok(1)
        }

        async fn write_revision(&self, _token: u64) -> PlatformResult<u64> {
            self.stall(Read::Revision).await;
            self.verify_focus().await?;
            let mut state = self.state.lock().unwrap();
            if state.interrupt_after == Some(state.writes) {
                return Err(PlatformError::Changed);
            }
            state.revision_reads += 1;
            if let Some(caret) = state.caret_on_revision.take() {
                state.caret = caret;
            }
            if state.surrounding_delay != 0 && state.revision_reads - 1 == state.surrounding_delay {
                state.revision += 1;
                if let Some(selection) = state.selection_on_revision.take() {
                    state.selection = Some(selection);
                }
            }
            Ok(state.revision)
        }

        async fn try_commit(&self, request: &CommitRequest<'_>) -> PlatformResult<Delivery> {
            let mut state = self.state.lock().unwrap();
            if state.revision_reads <= state.surrounding_delay {
                return Ok(Delivery::Pending);
            }
            let from = byte_offset(&state.text, request.range.start);
            let to = byte_offset(&state.text, request.range.end);
            let removed = &state.text[from..to];
            let replacement = request.replacement;
            let call = format!("commit {removed:?} -> {replacement:?}");
            state.calls.push(call);
            if let Some(error) = state.refuse_commit {
                return Err(error);
            }
            let mut text = state.text.clone();
            text.replace_range(from..to, replacement);
            if state.styled.as_ref().is_some_and(|style| {
                request.range.start < style.end && request.range.end > style.start
            }) {
                state.styled = None;
            }
            state.caret = state
                .caret_after_commit
                .take()
                .unwrap_or(request.range.start + replacement.chars().count());
            if state.clear_selection_after_reads > 0 {
                state.pending_selection_clears = state.clear_selection_after_reads;
            } else {
                state.selection = None;
            }
            state.writes += 1;
            Self::unplace_after(&mut state);
            state.pending = Some((text, state.show_after_reads));
            if state.show_after_reads == 0 {
                state.text = state.pending.take().unwrap().0;
            }
            if state.lose_reply_after == Some(state.writes - 1) {
                return Ok(Delivery::Unknown(PlatformError::Unavailable));
            }
            Ok(Delivery::Sent)
        }
    }

    async fn replace_one(
        field: &Fake,
        expected: &TextSnapshot,
        range: Range<usize>,
        replacement: &str,
    ) -> PlatformResult<ReplaceOutcome> {
        replace_edits(field, expected, &[Correction::new(range, replacement)]).await
    }

    async fn replace_edits(
        field: &Fake,
        expected: &TextSnapshot,
        edits: &[Correction],
    ) -> PlatformResult<ReplaceOutcome> {
        replace_with_guard(field, expected, ReplaceGuard::Snapshot, edits).await
    }

    async fn replace_with_guard(
        field: &Fake,
        expected: &TextSnapshot,
        guard: ReplaceGuard,
        edits: &[Correction],
    ) -> PlatformResult<ReplaceOutcome> {
        replace(
            field,
            GuardedReplace {
                field: &FieldId("chromium".into()),
                expected,
                guard,
                edits,
            },
        )
        .await
    }

    fn complete_at(applied: usize, caret: usize) -> ReplaceOutcome {
        ReplaceOutcome {
            continuation: FixContinuation::Caret(caret),
            ..ReplaceOutcome::complete(applied)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_delayed_caret_restore_guards_the_next_paragraph_against_a_late_selection() {
        for late_selection in [false, true] {
            let original = "I go evryday.\n\nSend teh notes.";
            let fake = Fake::new(original, original.len());
            let restored = original.len() + 2;
            let selected = late_selection.then_some(restored - 6..restored);
            {
                let mut state = fake.state.lock().unwrap();
                state.delay_restore = true;
                state.select_after_last_read = selected.clone();
            }
            let mut expected = fake_snapshot(&fake).await;
            let first = replace_one(&fake, &expected, 5..12, "every day")
                .await
                .unwrap();
            assert_eq!(first, complete_at(1, restored));
            assert_eq!(fake.state.lock().unwrap().selection, selected);
            expected.text.replace_range(5..12, "every day");
            expected.caret = Some(restored);
            let start = expected.text.find("teh").unwrap();
            let calls = fake.calls();
            let second = replace_one(&fake, &expected, start..start + 3, "the").await;
            if late_selection {
                assert_eq!(second, Err(PlatformError::Changed));
                assert_eq!(fake.calls(), calls);
                assert_eq!(fake.text(), expected.text);
                assert_eq!(fake.state.lock().unwrap().selection, selected);
                let undo = replace_with_guard(
                    &fake,
                    &expected,
                    ReplaceGuard::TextOnly,
                    &[Correction::new(5..14, "evryday")],
                )
                .await
                .unwrap();
                assert!(undo.is_complete(1));
                assert_eq!(fake.text(), original);
            } else {
                assert_eq!(second, Ok(complete_at(1, restored)));
                assert_eq!(fake.text(), "I go every day.\n\nSend the notes.");
                assert_eq!(fake.state.lock().unwrap().caret, restored);
            }
        }
    }

    #[tokio::test]
    async fn a_caret_already_at_the_edit_still_guards_the_next_part_in_field_units() {
        let original = "🙂 teh.\n\nSend teh notes.";
        let fake = Fake::new(original, 5);
        let mut expected = fake_snapshot(&fake).await;
        let first = replace_one(&fake, &expected, 5..8, "the").await.unwrap();
        assert_eq!(first, complete_at(1, 5)); // Five characters, eight bytes.
        let calls = fake.calls();
        assert_eq!(calls.len(), 2); // Select and commit. No restore needed.
        expected.text.replace_range(5..8, "the");
        fake.state.lock().unwrap().caret = 8;
        let start = expected.text.find("teh").unwrap();
        assert_eq!(
            replace_one(&fake, &expected, start..start + 3, "the").await,
            Err(PlatformError::Changed)
        );
        assert_eq!(fake.calls(), calls);
        assert_eq!(fake.text(), expected.text);
        assert_eq!(fake.state.lock().unwrap().caret, 8);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caret_restore_never_retries_the_move_or_the_confirmed_edit() {
        for moved in [Some(4..7), Some(4..4), None] {
            let fake = Fake::new("teh dog", 7);
            let expected = fake_snapshot(&fake).await;
            {
                let mut state = fake.state.lock().unwrap();
                if let Some(range) = &moved {
                    // The writer moves or selects another word as the caret comes back.
                    let read = state.position_reads + 7;
                    state.selection_on_position =
                        (!range.is_empty()).then(|| (read, range.clone()));
                    state.caret_on_position = Some((read, range.start));
                } else {
                    state.unplaced_after = Some(("select 7..7", usize::MAX));
                }
            }
            let started = Instant::now();
            let outcome = replace_one(&fake, &expected, 0..3, "the").await.unwrap();
            assert!(outcome.is_complete(1));
            assert_eq!(outcome.continuation, FixContinuation::Interrupted);
            assert_eq!(fake.text(), "the dog");
            let state = fake.state.lock().unwrap();
            assert_eq!(state.calls.len(), 3); // Select, commit, restore.
            if let Some(range) = moved {
                assert_eq!(started.elapsed(), Duration::ZERO);
                assert_eq!(state.caret, range.start);
                assert_eq!(state.selection, (!range.is_empty()).then_some(range));
            } else {
                assert!(started.elapsed() >= SETTLE_BUDGET);
                assert!(started.elapsed() <= SETTLE_BUDGET + SETTLE_STEP);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_caret_restore_limits_in_flight_reads_and_preserves_the_confirmed_edit() {
        for read in [Read::Revision, Read::Focus, Read::Position] {
            let fake = Fake::new("teh dog", 7);
            let expected = fake_snapshot(&fake).await;
            {
                let mut state = fake.state.lock().unwrap();
                // Several retries already used part of the deadline when the read stalls.
                state.unplaced_after = Some(("select 7..7", 4));
                state.stall_after_restore = Some(read);
            }
            let started = Instant::now();
            let outcome = tokio::time::timeout(
                SETTLE_BUDGET * 3,
                replace_one(&fake, &expected, 0..3, "the"),
            )
            .await
            .expect("a stalled read must not hold up the confirmed write")
            .unwrap();
            assert!(started.elapsed() >= SETTLE_BUDGET);
            assert!(started.elapsed() <= SETTLE_BUDGET + Duration::from_millis(1));
            assert!(outcome.is_complete(1));
            assert_eq!(outcome.continuation, FixContinuation::Interrupted);
            assert_eq!(fake.text(), "the dog");
            assert_eq!(fake.calls().len(), 3);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_caret_restore_stops_on_focus_loss_after_a_confirmed_edit() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().unfocus_on_select_after = Some(1);
        let outcome = replace_one(&fake, &expected, 0..3, "the").await.unwrap();
        assert!(outcome.is_complete(1));
        assert_eq!(outcome.continuation, FixContinuation::Interrupted);
        assert_eq!(fake.calls().len(), 3);
        assert_eq!(fake.text(), "the dog");
    }

    #[tokio::test]
    async fn a_caret_move_before_replace_refuses_even_when_the_text_matches() {
        let fake = Fake::new("🙂 teh dog", 9);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().caret = 8;

        assert_eq!(
            replace_one(&fake, &expected, 5..8, "the").await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty());
        assert_eq!(fake.text(), "🙂 teh dog");
        assert_eq!(fake.state.lock().unwrap().caret, 8);
    }

    #[tokio::test]
    async fn a_selection_reversed_after_preflight_refuses_before_changing_it() {
        let fake = Fake::new("teh dog", 3);
        fake.state.lock().unwrap().selection = Some(0..3);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().caret_on_revision = Some(0);

        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty());
        assert_eq!(fake.text(), "teh dog");
        assert_eq!(fake.state.lock().unwrap().caret, 0);
    }

    #[tokio::test]
    async fn a_caret_move_during_the_last_reads_refuses_before_selecting_the_edit() {
        for guard in [ReplaceGuard::Snapshot, ReplaceGuard::TextOnly] {
            let fake = Fake::new("teh dog", 7);
            let expected = fake_snapshot(&fake).await;
            {
                let mut state = fake.state.lock().unwrap();
                // The initial check and the check inside apply_edit still see the saved caret.
                state.caret_on_position = Some((state.position_reads + 3, 6));
            }

            let edits = [Correction::new(0..3, "the")];
            assert_eq!(
                replace_with_guard(&fake, &expected, guard, &edits).await,
                Err(PlatformError::Changed)
            );
            assert!(fake.calls().is_empty());
            assert_eq!(fake.text(), "teh dog");
            assert_eq!(fake.state.lock().unwrap().caret, 6);
        }
    }

    #[tokio::test]
    async fn a_selection_unplaced_on_the_first_read_refuses_the_field_even_if_a_caret_follows() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;

        // The Fix snapshot: only the break between paragraphs is selected, then it
        // collapses to a caret.
        fake.state.lock().unwrap().unplaced_reads = 1;
        let read = snapshot(
            || fake.position(SelectionRead::Exact),
            |range| fake.read_range(range),
        )
        .await;
        assert_eq!(read.err(), Some(PlatformError::Changed));

        // The last look before writing is a first read too.
        fake.state.lock().unwrap().unplaced_reads = 1;
        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
        assert_eq!(fake.text(), "teh dog");
    }

    #[tokio::test(start_paused = true)]
    async fn gram_waits_for_its_own_selection_and_edit_to_be_placed() {
        for kind in ["select", "commit"] {
            let fake = Fake::new("teh dog", 7);
            let expected = fake_snapshot(&fake).await;
            fake.state.lock().unwrap().unplaced_after = Some((kind, 4));

            assert_eq!(
                replace_one(&fake, &expected, 0..3, "the").await,
                Ok(complete_at(1, 7)),
                "{kind}"
            );
            assert_eq!(fake.text(), "the dog", "{kind}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_undo_restores_every_edit_when_the_caret_shows_before_the_selection() {
        let fake = Fake::new("The dog and receive it and receive two", 5);
        let mut expected = fake_snapshot(&fake).await;
        expected.selection = None;
        fake.state.lock().unwrap().caret_shows_first = 2;
        let inverse = [
            Correction::new(0..3, "teh"),
            Correction::new(12..19, "recieve"),
            Correction::new(27..34, "recieve"),
        ];

        assert_eq!(
            replace_with_guard(&fake, &expected, ReplaceGuard::TextOnly, &inverse).await,
            Ok(complete_at(3, 5))
        );
        assert_eq!(fake.text(), "teh dog and recieve it and recieve two");
    }

    #[tokio::test(start_paused = true)]
    async fn a_caret_that_stays_at_the_end_of_grams_selection_gets_no_edit() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().caret_shows_first = usize::MAX;
        let started = Instant::now();

        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        // It can still be gram's own selection arriving late, so gram waits before it refuses.
        assert!(started.elapsed() >= SETTLE_BUDGET);
        assert_eq!(fake.text(), "teh dog");
        // gram does not move a caret that it cannot tell from the user's.
        assert_eq!(fake.calls(), ["select 1..3"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stale_selection_with_the_users_caret_in_another_paragraph_gets_no_edit() {
        // Two equal paragraphs: the add-on cannot tell one from the other by its text.
        // The user's caret is where gram's own was, or somewhere new.
        for users_caret in [15, 12] {
            let fake = Fake::new("teh dog\nteh dog", 15);
            let expected = fake_snapshot(&fake).await;
            {
                let mut state = fake.state.lock().unwrap();
                state.unplaced_after = Some(("select", 1));
                state.caret_after_select = Some(users_caret);
            }

            assert_eq!(
                replace_one(&fake, &expected, 0..3, "the").await,
                Err(PlatformError::Changed)
            );
            assert_eq!(fake.text(), "teh dog\nteh dog");
            // Neither an edit nor a move of the user's caret.
            assert_eq!(fake.calls(), ["select 1..3"], "{users_caret}");
        }
    }

    #[tokio::test]
    async fn a_backwards_selection_that_is_exactly_the_edit_is_corrected() {
        let fake = Fake::new("teh dog", 1);
        fake.state.lock().unwrap().selection = Some(1..3);
        let expected = fake_snapshot(&fake).await;

        assert_eq!(
            replace_one(&fake, &expected, 1..3, "he").await,
            Ok(complete_at(1, 1))
        );
        assert_eq!(fake.text(), "the dog");
    }

    #[tokio::test(start_paused = true)]
    async fn a_selection_that_stays_unplaced_ends_the_write_within_the_budget() {
        // A read as slow as a large composer's, and a quick one.
        for takes in [Duration::from_millis(180), Duration::ZERO] {
            for kind in ["select", "commit"] {
                let fake = Fake::new("teh dog", 7);
                let expected = fake_snapshot(&fake).await;
                {
                    let mut state = fake.state.lock().unwrap();
                    state.unplaced_after = Some((kind, usize::MAX));
                    state.position_takes = takes;
                }
                let started = Instant::now();
                let refused = if kind == "select" {
                    Err(PlatformError::Changed)
                } else {
                    Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed))
                };

                assert_eq!(replace_one(&fake, &expected, 0..3, "the").await, refused);

                // The budget, plus three reads before the wait, the one that overran it
                // and the one that looks whether to give the selection back.
                let limit = SETTLE_BUDGET + 5 * takes + SETTLE_STEP;
                assert!(
                    started.elapsed() <= limit,
                    "{kind}: {:?}",
                    started.elapsed()
                );
                assert!(started.elapsed() >= SETTLE_BUDGET, "{kind}");
            }
        }
    }

    #[tokio::test]
    async fn one_replace_keeps_the_formatting_between_corrections() {
        let fake = Fake::new("teh dog and recieve it", 22);
        fake.state.lock().unwrap().styled = Some(4..7);
        let expected = fake_snapshot(&fake).await;
        assert_eq!(
            replace_edits(
                &fake,
                &expected,
                &[
                    Correction::new(0..3, "the"),
                    Correction::new(12..19, "receive")
                ],
            )
            .await,
            Ok(complete_at(2, 22)),
        );

        assert_eq!(fake.text(), "the dog and receive it");
        assert_eq!(fake.state.lock().unwrap().styled, Some(4..7));
    }

    #[tokio::test]
    async fn a_grouped_fix_keeps_only_the_prefix_before_a_cross_block_edit() {
        let original = "teh first\nI recieve \n teh report";
        let mut edits = gram_core::diff_llm_corrections(
            original,
            "the first\nI receive\n the report",
            &Default::default(),
        )
        .unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(&original[edits[1].range.clone()], "recieve \n teh");
        for first in ["the", "those"] {
            let mut field = Fake::new(original, original.len());
            field.grouped = true;
            let before = fake_snapshot(&field).await;
            assert_eq!(
                replace_edits(&field, &before, &edits[1..]).await,
                Err(PlatformError::Unsupported)
            );
            assert!(field.calls().is_empty());

            edits[0].replacement = first.into();
            let outcome = replace_edits(&field, &before, &edits).await.unwrap();
            assert_eq!(outcome.applied, 1);
            assert_eq!(outcome.error, Some(PlatformError::Unsupported));
            assert!(!outcome.unconfirmed);
            assert_eq!(field.state.lock().unwrap().writes, 1);
            assert_eq!(field.text(), original.replacen("teh", first, 1));

            let after = fake_snapshot(&field).await;
            let undo = [Correction::new(0..first.len(), "teh")];
            let restored = replace_with_guard(&field, &after, ReplaceGuard::TextOnly, &undo)
                .await
                .unwrap();
            assert!(restored.is_complete(1));
            let state = field.state.lock().unwrap();
            assert_eq!(state.writes, 2);
            assert_eq!(state.text, original);
            assert_eq!(state.caret, 3);
            assert_eq!(state.selection, None);
        }
    }

    #[tokio::test]
    async fn an_interrupted_batch_reports_the_prefix_it_sent() {
        let fake = Fake::new("teh dog and recieve it", 22);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().unfocus_on_select_after = Some(1);

        assert_eq!(
            replace_edits(
                &fake,
                &expected,
                &[
                    Correction::new(0..3, "the"),
                    Correction::new(12..19, "receive")
                ],
            )
            .await,
            Ok(ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Changed),
                unconfirmed: false,
                reason: None,
                normalized: None,
                continuation: FixContinuation::TextOnly,
            }),
        );
        assert_eq!(fake.text(), "the dog and recieve it");
    }

    #[tokio::test]
    async fn length_changes_shift_later_edits_and_their_inverse() {
        let fake = Fake::new("ab dog 🐶!", 9);
        let expected = fake_snapshot(&fake).await;

        assert_eq!(
            replace_edits(
                &fake,
                &expected,
                &[Correction::new(1..1, "é"), Correction::new(7..11, "")],
            )
            .await,
            Ok(complete_at(2, 9)),
        );
        assert_eq!(fake.text(), "aéb dog !");
        let after = fake_snapshot(&fake).await;

        assert_eq!(
            replace_edits(
                &fake,
                &after,
                &[Correction::new(1..3, ""), Correction::new(9..9, "🐶")],
            )
            .await,
            Ok(complete_at(2, 9)),
        );
        assert_eq!(fake.text(), "ab dog 🐶!");
    }

    #[tokio::test]
    async fn an_embedded_object_placeholder_is_never_replaced() {
        let fake = Fake::new("teh \u{fffc} and recieve it", 20);
        let expected = fake_snapshot(&fake).await;
        let at = expected.text.find('\u{fffc}').unwrap();

        let result = replace_one(&fake, &expected, at..at + '\u{fffc}'.len_utf8(), "dog").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert!(fake.calls().is_empty());
        assert_eq!(fake.text(), "teh \u{fffc} and recieve it");
    }

    #[tokio::test]
    async fn a_commit_whose_selection_collapses_late_is_waited_for() {
        let fake = Fake::new("teh dog and recieve it", 17);
        fake.state.lock().unwrap().clear_selection_after_reads = 2;
        let expected = fake_snapshot(&fake).await;

        assert_eq!(
            replace_edits(
                &fake,
                &expected,
                &[
                    Correction::new(0..3, "The"),
                    Correction::new(12..19, "receive"),
                ],
            )
            .await,
            Ok(complete_at(2, 17)),
        );
        assert_eq!(fake.text(), "The dog and receive it");
        assert_eq!(fake.state.lock().unwrap().requested, None);
    }

    #[tokio::test]
    async fn a_commit_the_app_shows_late_is_waited_for() {
        let fake = Fake::new("teh dog", 7);
        fake.state.lock().unwrap().show_after_reads = 3;
        let expected = fake_snapshot(&fake).await;
        replace_one(&fake, &expected, 0..3, "the").await.unwrap();
        assert_eq!(fake.text(), "the dog");
    }

    #[tokio::test]
    async fn typing_after_selection_cancels_an_insertion() {
        let fake = Fake::new("dog", 3);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().type_after_select = true;

        let result = replace_one(&fake, &expected, 0..0, "a ").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(fake.text(), "dog!");
        assert_eq!(fake.state.lock().unwrap().caret, 4);
    }

    #[tokio::test]
    async fn a_field_that_changed_since_the_read_is_left_alone() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().text = "teh dogs".into();

        let result = replace_one(&fake, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert!(fake.calls().is_empty(), "nothing was selected or committed");
        assert_eq!(fake.text(), "teh dogs");
    }

    #[tokio::test]
    async fn a_field_that_lost_focus_is_left_alone() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().focused = false;

        let result = replace_one(&fake, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn line_breaks_separate_text_but_do_not_hide_an_inline_boundary() {
        // A compose body above a signature. Each line break takes one offset.
        let body = 5..17;
        let lines = [Some(6), None, None, Some(4)];
        for before in [17..17, body.clone()] {
            assert_eq!(
                check_inline_move(body.clone(), &lines, &before, &(5..8)),
                Ok(())
            );
            assert_eq!(
                check_inline_move(body.clone(), &lines, &before, &(7..16)),
                Err(PlatformError::Unsupported)
            );
            // A one-letter span next to the first line is still inline text.
            let styled = [Some(5), Some(1), None, None, Some(4)];
            assert_eq!(
                check_inline_move(body.clone(), &styled, &before, &(5..8)),
                Err(PlatformError::Changed)
            );
        }
    }

    #[test]
    fn only_a_move_within_the_same_piece_of_flattened_text_is_safe() {
        let fragments = [Some(12), Some(3), Some(15)];
        // Offsets already include a preceding paragraph.
        let check = |from, to| check_inline_move(10..40, &fragments, &from, &to);
        let refused = Err(PlatformError::Changed);
        assert_eq!(check(40..40, 23..25), refused);
        assert_eq!(check(10..40, 31..33), refused);
        assert_eq!(check(23..24, 31..33), refused);
        assert_eq!(check(25..25, 31..33), refused);
        assert_eq!(check(40..40, 31..33), Ok(()));
        assert_eq!(check(26..40, 31..33), Ok(()));
        assert_eq!(check(50..50, 31..33), refused);
        assert_eq!(
            check_inline_move(10..41, &fragments, &(40..40), &(31..33)),
            refused
        );
        // A structural placeholder already separates these two pieces.
        assert_eq!(
            check_inline_move(0..28, &[Some(12), None, Some(15)], &(28..28), &(1..3)),
            Ok(())
        );
        // A container that does not occupy exactly one character cannot
        // establish that there is an object between the leaves.
        assert_eq!(
            check_inline_move(0..30, &[Some(12), None, Some(15)], &(30..30), &(1..3)),
            refused
        );
    }

    #[tokio::test]
    async fn a_refusal_leaves_a_new_selection_or_focus_alone() {
        for focus_lost in [true, false] {
            let fake = Fake::new("teh dog", 7);
            let expected = fake_snapshot(&fake).await;
            {
                let mut state = fake.state.lock().unwrap();
                if focus_lost {
                    state.unfocus_on_select_after = Some(0);
                } else {
                    // The writer selects a different word during the restoration checks.
                    state.refuse_commit = Some(PlatformError::Changed);
                    state.selection_on_position = Some((state.position_reads + 6, 4..7));
                    state.caret_on_position = Some((state.position_reads + 6, 4));
                }
            }
            assert_eq!(
                replace_one(&fake, &expected, 0..3, "the").await,
                Err(PlatformError::Changed)
            );
            assert_eq!(fake.text(), "teh dog");
            let state = fake.state.lock().unwrap();
            assert_eq!(
                state
                    .calls
                    .iter()
                    .filter(|call| call.starts_with("select"))
                    .count(),
                1
            );
            if !focus_lost {
                assert_eq!(state.selection, Some(4..7));
                assert_eq!(state.caret, 4);
            }
        }
    }

    #[tokio::test]
    async fn a_refused_inline_edit_leaves_the_next_key_at_the_original_caret() {
        for guard in [ReplaceGuard::Snapshot, ReplaceGuard::TextOnly] {
            let text = "Please send teh and teh notes.";
            let fake = Fake::new(text, text.len());
            fake.state.lock().unwrap().inline_preview = true;
            let expected = fake_snapshot(&fake).await;
            let edits = [Correction::new(12..15, "the")];
            assert_eq!(
                replace_with_guard(&fake, &expected, guard, &edits).await,
                Err(PlatformError::Changed)
            );
            let mut state = fake.state.lock().unwrap();
            let caret = state.caret;
            let range = state.selection.take().unwrap_or(caret..caret);
            state.text.replace_range(range, "x");
            assert_eq!(state.text, format!("{text}x"));
            assert!(state.calls.is_empty());
        }
    }

    #[tokio::test]
    async fn a_refused_commit_gives_the_selection_back() {
        let fake = Fake::new("teh dog", 7);
        fake.state.lock().unwrap().refuse_commit = Some(PlatformError::Changed);
        let expected = fake_snapshot(&fake).await;

        let result = replace_one(&fake, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(fake.text(), "teh dog");
        assert_eq!(fake.calls().last().map(String::as_str), Some("select 7..7"));
    }

    #[tokio::test]
    async fn a_commit_whose_reply_is_lost_is_unconfirmed_and_not_touched_again() {
        for lost in [0, 1] {
            let fake = Fake::new("teh dog and recieve it", 22);
            let expected = fake_snapshot(&fake).await;
            fake.state.lock().unwrap().lose_reply_after = Some(lost);
            let edits = [
                Correction::new(0..3, "the"),
                Correction::new(12..19, "receive"),
            ];

            assert_eq!(
                replace_edits(&fake, &expected, &edits).await,
                Ok(ReplaceOutcome::unconfirmed(
                    lost,
                    PlatformError::Unavailable
                ))
            );
            assert!(fake.calls().last().unwrap().starts_with("commit"));
        }
    }

    #[tokio::test]
    async fn a_user_selection_comes_back_after_a_refused_commit() {
        let fake = Fake::new("teh dog", 3);
        fake.state.lock().unwrap().selection = Some(0..3);
        fake.state.lock().unwrap().refuse_commit = Some(PlatformError::Changed);
        let expected = fake_snapshot(&fake).await;

        let _ = replace_one(&fake, &expected, 0..3, "the").await;

        assert_eq!(fake.state.lock().unwrap().selection, Some(0..3));
    }

    #[tokio::test]
    async fn a_capped_read_writes_at_its_offset_in_the_whole_field() {
        let text = format!("{}teh dog {}", "é 🐶 ".repeat(1200), "word ".repeat(1200));
        let fake = Fake::new(&text, 4800);
        let expected = fake_snapshot(&fake).await;
        assert!(expected.truncated && expected.start > 0);
        let at = expected.text.find("teh").unwrap();

        replace_one(&fake, &expected, at..at + 3, "the")
            .await
            .unwrap();

        assert_eq!(fake.text(), text.replacen("teh dog", "the dog", 1));
    }

    #[tokio::test]
    async fn text_outside_a_capped_read_may_change_without_stopping_the_write() {
        // gram guards what it read. The unread end is not its to guard.
        let text = format!("teh dog {}", "word ".repeat(1500));
        let fake = Fake::new(&text, 0);
        let expected = fake_snapshot(&fake).await;
        assert!(expected.truncated);
        fake.state.lock().unwrap().text.push_str("more");

        replace_one(&fake, &expected, 0..3, "the").await.unwrap();

        assert!(fake.text().starts_with("the dog "));
    }

    #[tokio::test]
    async fn the_undo_of_a_write_is_one_commit_too() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        replace_one(&fake, &expected, 0..3, "the").await.unwrap();
        let after = fake_snapshot(&fake).await;

        replace_one(&fake, &after, 0..3, "teh").await.unwrap();

        assert_eq!(fake.text(), "teh dog");
        assert_eq!(
            fake.calls()
                .iter()
                .filter(|c| c.starts_with("commit"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn a_replacement_with_a_line_break_is_allowed_but_a_null_or_cr_is_not() {
        let fake = Fake::new("teh\ndog", 7);
        let expected = fake_snapshot(&fake).await;
        replace_one(&fake, &expected, 0..7, "the\ndog")
            .await
            .unwrap();
        assert_eq!(fake.text(), "the\ndog");

        let expected = fake_snapshot(&fake).await;
        for bad in ["a\0b", "a\rb"] {
            let result = replace_one(&fake, &expected, 0..7, bad).await;
            assert_eq!(result, Err(PlatformError::InvalidRange));
        }
    }

    #[tokio::test]
    async fn a_replacement_equal_to_the_text_writes_nothing() {
        let fake = Fake::new("same text", 9);
        let expected = fake_snapshot(&fake).await;
        replace_one(&fake, &expected, 0..4, "same").await.unwrap();
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn a_single_edit_that_fails_to_settle_or_lands_at_wrong_caret_is_sent_but_not_applied() {
        let unconfirmed = Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed));
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().interrupt_after = Some(1);
        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            unconfirmed
        );

        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().caret_after_commit = Some(0);
        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            unconfirmed
        );
    }

    #[tokio::test]
    async fn settling_does_not_read_text_while_a_selection_remains() {
        let fake = Fake::new("teh dog", 3);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().clear_selection_after_reads = 3;

        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            Ok(complete_at(1, 3))
        );
        assert_eq!(fake.text(), "the dog");
        let state = fake.state.lock().unwrap();
        assert_eq!(state.reads_after_commit, 1);
        assert_eq!(state.requested, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_revision_that_advances_during_the_first_focus_check_can_commit_without_a_pause() {
        let fake = Fake::new("teh dog", 3);
        {
            let mut state = fake.state.lock().unwrap();
            state.selection = Some(1..3);
            state.surrounding_delay = 1;
        }
        let guard = SnapshotGuard {
            start: 0,
            truncated: false,
            guard: ReplaceGuard::Snapshot,
            selection: None,
        };
        let picked = FieldPosition {
            count: 7,
            caret: 3,
            selection: Some(1..3),
        };
        let request = CommitRequest {
            token: 1,
            min_revision: 3,
            count: 7,
            start: 0,
            range: 1..3,
            expected: "teh dog",
            replacement: "he",
        };
        let start = Instant::now();
        let mut in_doubt = false;
        guard
            .commit(&fake, &picked, &picked, &request, &mut in_doubt)
            .await
            .unwrap();

        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(in_doubt);
        assert_eq!(fake.text(), "the dog");
        assert_eq!(fake.state.lock().unwrap().position_reads, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn missing_surrounding_text_restores_only_grams_own_selection() {
        let text = "Teh dog\n\ni’ve been waiting.";
        let end = text.chars().count();
        for selected in [false, true] {
            let mut fake = Fake::new(text, if selected { 3 } else { end });
            fake.grouped = true;
            {
                let mut state = fake.state.lock().unwrap();
                state.selection = selected.then_some(1..3);
                state.surrounding_delay = usize::MAX;
            }
            let expected = fake_snapshot(&fake).await;
            let start = Instant::now();
            assert_eq!(
                replace_one(&fake, &expected, 0..3, "The").await,
                Err(PlatformError::Changed)
            );
            assert_eq!(start.elapsed(), SETTLE_BUDGET);
            assert_eq!(fake.text(), text);
            if selected {
                assert!(fake.calls().is_empty());
            } else {
                assert_eq!(
                    fake.calls(),
                    ["select 1..3".into(), format!("select {end}..{end}")]
                );
            }
            let state = fake.state.lock().unwrap();
            assert_eq!(Some(state.caret), expected.caret);
            assert_eq!(state.selection, expected.selection);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_commit_rechecks_the_range_only_when_surrounding_text_advances() {
        for (delay, min_revision, change, sent, reads) in [
            (24, 2, None, true, 2),
            (24, 3, None, true, 1),
            (4, 2, Some(0..3), false, 2),
            (usize::MAX, 2, None, false, 1),
            (usize::MAX, 3, None, false, 0),
        ] {
            let fake = Fake::new("teh dog", 3);
            {
                let mut state = fake.state.lock().unwrap();
                state.selection = Some(1..3);
                state.surrounding_delay = delay;
                state.selection_on_revision = change;
            }
            let guard = SnapshotGuard {
                start: 0,
                truncated: false,
                guard: ReplaceGuard::Snapshot,
                selection: None,
            };
            let picked = FieldPosition {
                count: 7,
                caret: 3,
                selection: Some(1..3),
            };
            let request = CommitRequest {
                token: 1,
                min_revision,
                count: 7,
                start: 0,
                range: 1..3,
                expected: "teh dog",
                replacement: "he",
            };
            let mut in_doubt = false;
            let result = guard
                .commit(&fake, &picked, &picked, &request, &mut in_doubt)
                .await;

            assert_eq!(result.is_ok(), sent);
            assert_eq!(in_doubt, sent);
            assert_eq!(fake.text(), if sent { "the dog" } else { "teh dog" });
            let state = fake.state.lock().unwrap();
            if sent {
                assert_eq!(state.revision_reads, 25);
            }
            assert_eq!(state.position_reads, reads);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn accessibility_can_move_the_selection_without_a_new_surrounding_revision() {
        let guard = SnapshotGuard {
            start: 0,
            truncated: false,
            guard: ReplaceGuard::Snapshot,
            selection: None,
        };
        let request = CommitRequest {
            token: 1,
            min_revision: 2,
            count: 7,
            start: 0,
            range: 1..3,
            expected: "teh dog",
            replacement: "he",
        };
        let before = FieldPosition {
            count: 7,
            caret: 3,
            selection: Some(0..3),
        };
        let picked = FieldPosition {
            selection: Some(1..3),
            ..before
        };
        for (next, sent) in [(Some(1..3), true), (Some(0..8), false), (None, false)] {
            let fake = Fake::new("teh dog", 3);
            let changes = next.is_some();
            {
                let mut state = fake.state.lock().unwrap();
                state.selection = before.selection.clone();
                state.selection_on_position = next.map(|range| (3, range));
            }
            let start = Instant::now();
            let mut in_doubt = false;
            let result = guard
                .commit(&fake, &before, &picked, &request, &mut in_doubt)
                .await;

            assert_eq!(
                result.map(|_| ()),
                sent.then_some(()).ok_or(PlatformError::Changed)
            );
            assert_eq!(in_doubt, sent);
            assert_eq!(fake.text(), if sent { "the dog" } else { "teh dog" });
            let state = fake.state.lock().unwrap();
            assert_eq!(state.revision, request.min_revision);
            if changes {
                assert_eq!(state.position_reads, 3);
            } else {
                assert_eq!(start.elapsed(), SETTLE_BUDGET);
            }
        }
    }

    #[tokio::test]
    async fn a_second_edit_failing_after_commit_reports_one_applied_and_the_error() {
        let fake = Fake::new("teh dog and recieve it", 22);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().interrupt_after = Some(2);

        let result = replace_edits(
            &fake,
            &expected,
            &[
                Correction::new(0..3, "the"),
                Correction::new(12..19, "receive"),
            ],
        )
        .await;

        assert_eq!(
            result,
            Ok(ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Changed),
                unconfirmed: true,
                reason: None,
                normalized: None,
                continuation: FixContinuation::TextOnly,
            })
        );
    }

    #[tokio::test]
    async fn repeated_fix_checks_the_new_passage_when_typing_outside_the_window() {
        let fake = Fake::new("前αβγ after", 1);
        let expected = TextSnapshot {
            text: "αβγ".into(),
            start: 1,
            selection: None,
            caret: Some(1),
            truncated: true,
        };
        for caret in [1, 4] {
            fake.state.lock().unwrap().caret = caret;
            assert_eq!(written_selection(&fake, &expected).await, Ok(None));
        }
        fake.state.lock().unwrap().text.push_str(" teh");
        for caret in [0, 14] {
            fake.state.lock().unwrap().caret = caret;
            assert_eq!(
                written_selection(&fake, &expected).await,
                Err(PlatformError::Changed)
            );
        }
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn repeated_fix_distinguishes_an_unknown_caret_from_a_new_selection() {
        let fake = Fake::new("corrected", 4);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().unplaced_reads = 1;
        assert_eq!(
            written_selection(&fake, &expected).await,
            Err(PlatformError::Unavailable)
        );
        fake.state.lock().unwrap().selection = Some(0..4);
        assert_eq!(
            written_selection(&fake, &expected).await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn repeated_fix_checks_the_exact_grown_window_without_writing() {
        let window = format!("{}é", "a".repeat(READ_CAP - 1));
        let fake = Fake::new(&format!("前{window} tail"), 1);
        let expected = TextSnapshot {
            text: window,
            start: 1,
            selection: None,
            caret: None,
            truncated: true,
        };
        assert_eq!(written_selection(&fake, &expected).await, Ok(None));
        fake.state.lock().unwrap().selection = Some(READ_CAP..READ_CAP + 1);
        assert_eq!(
            written_selection(&fake, &expected).await,
            Err(PlatformError::Changed)
        );
        fake.state.lock().unwrap().selection = None;
        fake.state.lock().unwrap().text = format!("前{}è tail", "a".repeat(READ_CAP - 1));
        assert_eq!(
            written_selection(&fake, &expected).await,
            Err(PlatformError::Changed)
        );
        fake.state.lock().unwrap().focused = false;
        assert_eq!(
            written_selection(&fake, &expected).await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn snapshot_guard_rejects_a_changed_selection_while_text_only_allows_it() {
        let fake = Fake::new("teh dog", 7);
        let expected = fake_snapshot(&fake).await;
        fake.state.lock().unwrap().selection = Some(0..3);

        assert_eq!(
            replace_one(&fake, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        assert!(fake.calls().is_empty());

        assert_eq!(
            replace_with_guard(
                &fake,
                &expected,
                ReplaceGuard::TextOnly,
                &[Correction::new(0..3, "the")],
            )
            .await,
            Ok(complete_at(1, 7))
        );
    }

    #[tokio::test]
    async fn snapshot_guard_clips_a_capped_selection_and_rejects_selection_outside_the_window() {
        let text = "word ".repeat(1500);
        let fake = Fake::new(&text, 100);
        fake.state.lock().unwrap().selection = Some(10..7000);
        let expected = fake_snapshot(&fake).await;
        assert!(expected.truncated);
        assert_eq!(expected.selection, Some(0..expected.text.len()));

        // Matching clipped selection succeeds.
        assert_eq!(
            replace_one(&fake, &expected, 0..4, "WORD").await,
            Ok(complete_at(1, 100))
        );

        // Selection outside the read window when snapshot expected None is rejected.
        let fake = Fake::new(&text, 7500);
        let expected = fake_snapshot(&fake).await;
        assert!(expected.start > 10 && expected.selection.is_none());
        fake.state.lock().unwrap().selection = Some(0..4);
        assert_eq!(
            replace_one(&fake, &expected, 0..4, "WORD").await,
            Err(PlatformError::Changed)
        );
    }
}
