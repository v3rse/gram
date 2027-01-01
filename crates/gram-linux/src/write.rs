//! The guarded range write behind `LinuxPlatform::replace`.
//!
//! AT-SPI has no replace-range method. A deletion is one `DeleteText` call.
//! A replacement is committed one of two ways:
//!
//! * Most fields get the whole new value from one `SetTextContents` call, so
//!   no other edit can land between two halves of the write.
//! * GTK text views get a range edit instead. `SetTextContents` resets the
//!   whole `GtkTextBuffer`: it drops formatting outside the corrected word and
//!   clears the app's native undo history. The range edit inserts the
//!   replacement after the old word, then deletes the old word. That order
//!   means a failure never loses text. A failed delete is rolled back.
//!
//! Known limit: AT-SPI cannot make "check the text, then write" atomic. A
//! keystroke typed in the instant between gram's last guard check and the
//! write can be erased by `SetTextContents`. The check after the write still
//! sees a changed field and reports `Changed`, so the user is told. gram does
//! not route these toolkits through the input-method add-on to close that gap.

use std::ops::Range;

use gram_core::platform::{
    GuardedReplace, LINE_BREAKS, PlatformError, PlatformResult, ReplaceGuard, ReplaceOutcome,
    TextSnapshot,
};

/// What a toolkit counts when AT-SPI talks about offsets.
#[derive(Clone, Copy)]
pub(crate) enum TextOffsets {
    Characters,
    Utf16,
}

impl TextOffsets {
    pub(crate) fn count(self, text: &str) -> PlatformResult<i32> {
        let count = match self {
            Self::Characters => text.chars().count(),
            Self::Utf16 => text.encode_utf16().count(),
        };
        i32::try_from(count).map_err(|_| PlatformError::InvalidRange)
    }

    pub(crate) fn byte(self, text: &str, offset: i32) -> PlatformResult<usize> {
        let mut position = 0;
        for (byte, ch) in text.char_indices() {
            if position == offset {
                return Ok(byte);
            }
            position += match self {
                Self::Characters => 1,
                Self::Utf16 => ch.len_utf16() as i32,
            };
        }
        if position == offset {
            Ok(text.len())
        } else {
            Err(PlatformError::InvalidRange)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineMode {
    Single,
    Multi,
    Preserve,
}

impl LineMode {
    fn accepts(self, original: &str, replacement: &str) -> bool {
        match self {
            Self::Multi => true,
            Self::Preserve if original.contains('\n') => {
                // A collapsed batch includes the unchanged gaps between edits.
                // Only breaks inside this span can justify breaks in its replacement.
                let blank = |line: &str| line.trim().is_empty();
                !replacement.contains('\r')
                    && original
                        .matches(LINE_BREAKS)
                        .eq(replacement.matches(LINE_BREAKS))
                    && original
                        .split(LINE_BREAKS)
                        .map(blank)
                        .eq(replacement.split(LINE_BREAKS).map(blank))
            }
            Self::Single | Self::Preserve => !replacement.contains(['\n', '\r']),
        }
    }
}

/// One focused, editable text field as the write path sees it. Offsets are in
/// the toolkit's units ([`TextOffsets`]).
pub(crate) trait GuardedField {
    fn offsets(&self) -> TextOffsets;
    fn line_mode(&self) -> LineMode;
    /// Fails with `Changed` or `AccessDenied` unless focus is still on the field.
    async fn verify(&self) -> PlatformResult<()>;
    async fn snapshot(&self) -> PlatformResult<TextSnapshot>;
    async fn caret(&self) -> Option<i32>;
    async fn selection(&self) -> Option<Option<(i32, i32)>>;
    /// `Ok(false)`: the toolkit refused.
    async fn delete(&self, start: i32, end: i32) -> PlatformResult<bool>;
    /// `Ok(false)`: the toolkit refused. `text` is inserted at `position`.
    async fn insert(&self, position: i32, text: &str) -> PlatformResult<bool>;
    async fn set_text(&self, text: &str) -> PlatformResult<bool>;
    /// True where `SetTextContents` would drop formatting or native undo, so a
    /// replacement is written as an insert and a delete instead.
    fn edits_in_place(&self) -> bool;
    /// The field text after a write. `before` is the text the write started
    /// from. Toolkits that apply edits late may take a moment to differ from it.
    async fn text_after_write(&self, before: &str) -> PlatformResult<String>;
    async fn set_caret(&self, offset: i32);
    async fn set_selection(&self, anchor: i32, cursor: i32, existing: bool);
    /// Wait for a late toolkit to apply a caret or selection change.
    async fn settle(&self);
}

pub(crate) struct Cursor {
    caret: Option<i32>,
    selection: Option<Range<i32>>,
}

impl Cursor {
    /// Only the native write spans the gaps between edits. Map each endpoint
    /// in UTF-8 bytes, then convert it back to the toolkit's units.
    fn after_edits(
        &self,
        request: &GuardedReplace<'_>,
        replaced: &str,
        offsets: TextOffsets,
    ) -> PlatformResult<Self> {
        let adjust = |position| {
            let mut byte = offsets.byte(&request.expected.text, position)?;
            // Work backwards so each edit still has its original range.
            for edit in request.edits.iter().rev() {
                if byte > edit.range.start {
                    // Inside the edit, land at its new end. Beyond it, keep the gap.
                    let gap = byte.saturating_sub(edit.range.end);
                    byte = edit.range.start + edit.replacement.len() + gap;
                }
            }
            offsets.count(&replaced[..byte])
        };
        Ok(Self {
            caret: self.caret.map(adjust).transpose()?,
            selection: match &self.selection {
                Some(range) => Some(adjust(range.start)?..adjust(range.end)?),
                None => None,
            },
        })
    }

    async fn restore(self, field: &impl GuardedField) {
        let Some(current) = field.selection().await else {
            return;
        };
        let caret = field.caret().await;
        if let Some(selection) = self.selection.filter(|range| !range.is_empty()) {
            let Range { start, end } = selection;
            if current == Some((start, end)) && caret == self.caret {
                return;
            }
            let (anchor, cursor) = if self.caret == Some(start) {
                (end, start)
            } else {
                (start, end)
            };
            field.set_selection(anchor, cursor, current.is_some()).await;
            // Toolkits disagree on which end of SetSelection becomes the
            // caret (GTK3 takes the second, GTK4 text views the first).
            // Swap the ends once if the caret landed on the wrong side.
            if self
                .caret
                .is_some_and(|wanted| wanted != start && wanted != end)
            {
                return;
            }
            field.settle().await;
            if self.caret.is_some() && field.caret().await != self.caret {
                field.set_selection(cursor, anchor, true).await;
            }
        } else if let Some(offset) = self.caret
            && (caret != Some(offset) || current.is_some())
        {
            field.set_caret(offset).await;
        }
    }
}

/// Replace `range` of `expected.text` with `replacement`, only while the field
/// still holds `expected`. The caret and selection are kept where the toolkit
/// allows.
pub(crate) async fn replace_range(
    field: &impl GuardedField,
    request: GuardedReplace<'_>,
) -> PlatformResult<ReplaceOutcome> {
    let count = request.edits.len();
    let mut in_doubt = false;
    match write_range(field, request, &mut in_doubt).await {
        Ok(()) => Ok(ReplaceOutcome::complete(count)),
        Err(error) if in_doubt => Ok(ReplaceOutcome::unconfirmed(0, error)),
        Err(error) => Err(error),
    }
}

/// `in_doubt` is set from the first write on, and cleared when gram has seen that the
/// field holds the original text again and no write is on its way.
async fn write_range(
    field: &impl GuardedField,
    request: GuardedReplace<'_>,
    in_doubt: &mut bool,
) -> PlatformResult<()> {
    let (range, replacement_text) = collapsed(&request)?;
    let replacement = replacement_text.as_str();
    let GuardedReplace {
        expected, guard, ..
    } = request;
    if expected.start != 0 || expected.truncated || replacement.contains('\0') {
        return Err(PlatformError::InvalidRange);
    }
    let text = &expected.text;
    let original = text.get(range.clone()).ok_or(PlatformError::InvalidRange)?;
    if !field.line_mode().accepts(original, replacement) {
        return Err(PlatformError::InvalidRange);
    }
    let current = field.snapshot().await?;
    if current.text != *text
        || guard == ReplaceGuard::Snapshot && current.selection != expected.selection
    {
        return Err(PlatformError::Changed);
    }

    let offsets = field.offsets();
    let count = |value: &str| offsets.count(value);
    let start = count(&text[..range.start])?;
    let end = count(&text[..range.end])?;
    let total = count(text)?;
    let inserted = count(replacement)?;
    let selection = current
        .selection
        .map(|range| -> PlatformResult<_> {
            Ok(count(&text[..range.start])?..count(&text[..range.end])?)
        })
        .transpose()?;
    let mut replaced = text.clone();
    replaced.replace_range(range.clone(), replacement);
    let replaced_len = count(&replaced)?;

    field.verify().await?;
    // Check the position after the last focus lookup. The editor can move its
    // caret or selection while that lookup or the snapshot read is pending.
    if guard == ReplaceGuard::Snapshot {
        let actual = field.selection().await.ok_or(PlatformError::Changed)?;
        let actual = actual
            .map(|(a, b)| a.min(b)..a.max(b))
            .filter(|range| !range.is_empty());
        if actual != selection {
            return Err(PlatformError::Changed);
        }
    }
    let caret = field
        .caret()
        .await
        .filter(|offset| offsets.byte(text, *offset).is_ok());
    if guard == ReplaceGuard::Snapshot
        && (expected.caret.is_none()
            || caret.and_then(|offset| usize::try_from(offset).ok()) != expected.caret)
    {
        return Err(PlatformError::Changed);
    }
    let cursor = Cursor { caret, selection };
    if original == replacement {
        return Ok(());
    }
    // The text interface can represent embedded objects as a placeholder.
    // Deleting one would lose it.
    if original.contains('\u{fffc}') {
        return Err(PlatformError::Unsupported);
    }
    let updated_cursor = cursor.after_edits(&request, &replaced, offsets)?;
    if !replacement.is_empty() && field.edits_in_place() {
        // A range edit leaves embedded objects and formatting elsewhere alone.
        let edit = InPlace {
            text,
            replaced: &replaced,
            replacement,
            at: end,
            old: start..end,
            inserted,
        };
        edit.commit(field, in_doubt).await?;
        field.verify().await?;
        updated_cursor.restore(field).await;
        return Ok(());
    }
    // Setting the whole value would replace embedded objects with plain text.
    if !replacement.is_empty() && text.contains('\u{fffc}') {
        return Err(PlatformError::Unsupported);
    }
    *in_doubt = true;
    let write = if replacement.is_empty() {
        field.delete(start, end).await
    } else {
        field.set_text(&replaced).await
    };
    let actual = field.text_after_write(text).await?;
    if actual != replaced {
        // A length-limited entry can accept only a prefix and still report
        // success. A prefix alone is not proof: the user may have pressed
        // Backspace right after a full write. Restore only when the field
        // also refuses to grow past that prefix.
        if !replacement.is_empty()
            && replaced_len > total
            && write == Ok(true)
            && actual != *text
            && replaced.starts_with(&actual)
            && count(&actual)? >= total
            && at_length_limit(field, &actual, count(&actual)?).await?
        {
            field.verify().await?;
            if field.snapshot().await?.text != actual {
                return Err(PlatformError::Changed);
            }
            field.verify().await?;
            field.set_text(text).await?;
            if field.text_after_write(&actual).await? != *text {
                return Err(PlatformError::Changed);
            }
            *in_doubt = false;
            field.verify().await?;
            cursor.restore(field).await;
            return Err(PlatformError::Unsupported);
        }
        return match write {
            Ok(true) => Err(PlatformError::Changed),
            Ok(false) => {
                *in_doubt = actual != *text;
                Err(PlatformError::Unsupported)
            }
            Err(error) => Err(error),
        };
    }

    field.verify().await?;
    updated_cursor.restore(field).await;
    Ok(())
}

/// One span from the first edit through the last. The text between edits stays
/// in the replacement, so a toolkit that has only a single write call still
/// changes the same characters the batch names.
fn collapsed(request: &GuardedReplace<'_>) -> PlatformResult<(Range<usize>, String)> {
    request.validate()?;
    let Some(first) = request.edits.first() else {
        return Ok((0..0, String::new()));
    };
    let start = first.range.start;
    let end = request.edits.last().expect("edits is not empty").range.end;
    let updated = request.updated_text()?;
    let shift: isize = request
        .edits
        .iter()
        .map(|edit| edit.replacement.len() as isize - (edit.range.end - edit.range.start) as isize)
        .sum();
    let new_end = usize::try_from(end as isize + shift).map_err(|_| PlatformError::InvalidRange)?;
    let replacement = updated
        .get(start..new_end)
        .ok_or(PlatformError::InvalidRange)?
        .to_owned();
    Ok((start..end, replacement))
}

/// Does the field refuse to grow past `actual`? Insert one character at the end.
/// A field at its length limit keeps `actual`. A field that took the character
/// was edited by the user, not truncated, so the probe is taken out again, with
/// the whole-value write if the delete is refused. `Ok(false)` means "no proof
/// of a limit", and the field is left as it was found; a field that cannot be
/// restored reports `Changed` rather than leave gram's own character behind.
async fn at_length_limit(
    field: &impl GuardedField,
    actual: &str,
    end: i32,
) -> PlatformResult<bool> {
    const PROBE: &str = "x";
    field.verify().await?;
    if field.snapshot().await?.text != actual {
        return Ok(false);
    }
    if field.insert(end, PROBE).await != Ok(true) {
        return Ok(false);
    }
    let after = field.snapshot().await?.text;
    if after == actual {
        return Ok(true);
    }
    // Take the probe out only if it is exactly where we put it.
    if after.strip_suffix(PROBE) == Some(actual) && field.delete(end, end + 1).await != Ok(true) {
        // A refused delete would leave the probe in the field. This branch only
        // runs on fields whose native write is SetTextContents, so restoring the
        // whole value puts the field back where the probe found it.
        field.set_text(actual).await?;
        if field.text_after_write(actual).await? != *actual {
            return Err(PlatformError::Changed);
        }
    }
    Ok(false)
}

/// A replacement written as an insert and a delete.
struct InPlace<'a> {
    /// The field text before the write.
    text: &'a str,
    /// The wanted text after the write.
    replaced: &'a str,
    replacement: &'a str,
    /// Offset of the end of the old word, where the replacement goes first.
    at: i32,
    /// Offsets of the old word.
    old: Range<i32>,
    /// Length of the replacement, in toolkit units.
    inserted: i32,
}

impl InPlace<'_> {
    /// Insert the replacement after the old word, then delete the old word.
    /// After the first call the write finishes or is undone, whatever happens
    /// to focus. Text the user types is never deleted: if the field is not
    /// what gram expects, gram stops and leaves both words in place.
    async fn commit(&self, field: &impl GuardedField, in_doubt: &mut bool) -> PlatformResult<()> {
        let mut grown = self.text.to_owned();
        // The replacement goes after the old word, in the grown text.
        let byte_at = field.offsets().byte(self.text, self.at)?;
        grown.insert_str(byte_at, self.replacement);

        *in_doubt = true;
        let write = field.insert(self.at, self.replacement).await;
        let actual = field.snapshot().await?.text;
        if actual != grown {
            return match write {
                _ if actual != self.text => Err(PlatformError::Changed),
                Ok(true) => Err(PlatformError::Changed),
                Ok(false) => {
                    *in_doubt = false;
                    Err(PlatformError::Unsupported)
                }
                Err(error) => Err(error),
            };
        }

        let write = field.delete(self.old.start, self.old.end).await;
        let actual = field.snapshot().await?.text;
        if actual == self.replaced {
            return Ok(());
        }
        if actual == grown {
            // The delete did nothing. Take the insert back out.
            let _ = field.delete(self.at, self.at + self.inserted).await;
            let restored = field.snapshot().await?.text;
            return match write {
                _ if restored != self.text => Err(PlatformError::Changed),
                Err(error) => Err(error),
                Ok(_) => {
                    *in_doubt = false;
                    Err(PlatformError::Unsupported)
                }
            };
        }
        Err(PlatformError::Changed)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gram_core::{Correction, platform::FieldId};

    use super::*;

    type Edit = Box<dyn FnOnce(&mut State)>;

    #[derive(Default)]
    struct State {
        text: String,
        caret: i32,
        selection: Option<(i32, i32)>,
        calls: Vec<&'static str>,
        focused: bool,
        during_verify: Option<Edit>,
        after_write: Option<Edit>,
        /// Runs after the first `insert` call, like a keystroke arriving then.
        after_insert: Option<Edit>,
        /// Runs after the first `delete` call.
        after_delete: Option<Edit>,
        refuse_write: bool,
        /// Refuse `insert` and `delete` only.
        refuse_insert: bool,
        /// Refuse this many `delete` calls, then accept.
        refuse_deletes: u8,
        /// `delete` reports success and changes nothing.
        ignore_delete: bool,
        /// Snapshots fail once the text has been grown by an insert.
        fail_snapshot_after_insert: bool,
        inserted: bool,
        max_chars: Option<usize>,
        fail_read_after_write: bool,
        /// SetSelection(a, b) puts the caret at `a` instead of `b`.
        selection_caret_first: bool,
    }

    struct Fake {
        state: RefCell<State>,
        offsets: TextOffsets,
        line_mode: LineMode,
        in_place: bool,
    }

    impl Fake {
        fn new(text: &str, offsets: TextOffsets, multiline: bool) -> Self {
            Self {
                state: RefCell::new(State {
                    text: text.into(),
                    focused: true,
                    ..State::default()
                }),
                offsets,
                line_mode: if multiline {
                    LineMode::Multi
                } else {
                    LineMode::Single
                },
                in_place: false,
            }
        }

        fn gecko(text: &str) -> Self {
            Self {
                line_mode: LineMode::Preserve,
                ..Self::new(text, TextOffsets::Utf16, false)
            }
        }

        fn in_place(mut self) -> Self {
            self.in_place = true;
            self
        }

        fn text(&self) -> String {
            self.state.borrow().text.clone()
        }

        fn calls(&self) -> Vec<&'static str> {
            self.state.borrow().calls.clone()
        }

        fn selected(&self, caret: i32, selection: Option<(i32, i32)>) {
            let mut state = self.state.borrow_mut();
            state.caret = caret;
            state.selection = selection;
        }

        fn snapshot_now(&self) -> TextSnapshot {
            let state = self.state.borrow();
            TextSnapshot {
                text: state.text.clone(),
                start: 0,
                selection: state.selection.map(|(a, b)| {
                    self.offsets.byte(&state.text, a.min(b)).unwrap()
                        ..self.offsets.byte(&state.text, a.max(b)).unwrap()
                }),
                caret: usize::try_from(state.caret).ok(),
                truncated: false,
            }
        }
    }

    impl GuardedField for Fake {
        fn offsets(&self) -> TextOffsets {
            self.offsets
        }

        fn line_mode(&self) -> LineMode {
            self.line_mode
        }

        async fn verify(&self) -> PlatformResult<()> {
            let mut state = self.state.borrow_mut();
            if let Some(edit) = state.during_verify.take() {
                edit(&mut state);
            }
            if state.focused {
                Ok(())
            } else {
                Err(PlatformError::Changed)
            }
        }

        async fn snapshot(&self) -> PlatformResult<TextSnapshot> {
            let mut state = self.state.borrow_mut();
            state.calls.push("snapshot");
            if state.fail_snapshot_after_insert && state.inserted {
                return Err(PlatformError::Unavailable);
            }
            drop(state);
            Ok(self.snapshot_now())
        }

        async fn caret(&self) -> Option<i32> {
            Some(self.state.borrow().caret)
        }

        async fn selection(&self) -> Option<Option<(i32, i32)>> {
            Some(self.state.borrow().selection)
        }

        async fn delete(&self, start: i32, end: i32) -> PlatformResult<bool> {
            let mut state = self.state.borrow_mut();
            state.calls.push("delete");
            if state.refuse_write {
                return Ok(false);
            }
            if state.refuse_deletes > 0 {
                state.refuse_deletes -= 1;
                return Ok(false);
            }
            if state.ignore_delete {
                return Ok(true);
            }
            let from = self.offsets.byte(&state.text, start)?;
            let to = self.offsets.byte(&state.text, end)?;
            state.text.replace_range(from..to, "");
            // Toolkits drop the selection and park the caret at the cut.
            state.caret = start;
            state.selection = None;
            if let Some(edit) = state
                .after_write
                .take()
                .or_else(|| state.after_delete.take())
            {
                edit(&mut state);
            }
            Ok(true)
        }

        async fn insert(&self, position: i32, text: &str) -> PlatformResult<bool> {
            let mut state = self.state.borrow_mut();
            state.calls.push("insert");
            if state.refuse_write || state.refuse_insert {
                return Ok(false);
            }
            let at = self.offsets.byte(&state.text, position)?;
            let room = state.max_chars.map_or(usize::MAX, |max| {
                max.saturating_sub(state.text.chars().count())
            });
            let accepted: String = text.chars().take(room).collect();
            state.text.insert_str(at, &accepted);
            state.inserted |= !accepted.is_empty();
            state.caret = position + self.offsets.count(&accepted)?;
            state.selection = None;
            if let Some(edit) = state
                .after_write
                .take()
                .or_else(|| state.after_insert.take())
            {
                edit(&mut state);
            }
            Ok(true)
        }

        fn edits_in_place(&self) -> bool {
            self.in_place
        }

        async fn set_text(&self, text: &str) -> PlatformResult<bool> {
            let mut state = self.state.borrow_mut();
            state.calls.push("set_text");
            if state.refuse_write {
                return Ok(false);
            }
            state.text = text
                .chars()
                .take(state.max_chars.unwrap_or(usize::MAX))
                .collect();
            state.caret = 0;
            state.selection = None;
            if let Some(edit) = state.after_write.take() {
                edit(&mut state);
            }
            Ok(true)
        }

        async fn text_after_write(&self, _: &str) -> PlatformResult<String> {
            self.verify().await?;
            if self.state.borrow().fail_read_after_write {
                return Err(PlatformError::Unavailable);
            }
            Ok(self.text())
        }

        async fn set_caret(&self, offset: i32) {
            let mut state = self.state.borrow_mut();
            state.calls.push("set_caret");
            state.caret = offset;
            state.selection = None;
        }

        async fn settle(&self) {}

        async fn set_selection(&self, anchor: i32, cursor: i32, _: bool) {
            let mut state = self.state.borrow_mut();
            state.calls.push("set_selection");
            state.selection = Some((anchor.min(cursor), anchor.max(cursor)));
            state.caret = if state.selection_caret_first {
                anchor
            } else {
                cursor
            };
        }
    }

    fn word(text: &str, word: &str) -> Range<usize> {
        let start = text.find(word).unwrap();
        start..start + word.len()
    }

    async fn replace_range(
        field: &Fake,
        expected: &TextSnapshot,
        range: Range<usize>,
        replacement: &str,
    ) -> PlatformResult<()> {
        let before = field.text();
        let outcome = replace_outcome(field, expected, range, replacement).await;
        match outcome {
            Ok(ReplaceOutcome { error: None, .. }) => Ok(()),
            Ok(ReplaceOutcome {
                error: Some(error), ..
            }) => Err(error),
            Err(error) => {
                assert_eq!(field.text(), before, "an error means nothing was written");
                Err(error)
            }
        }
    }

    async fn replace_outcome(
        field: &Fake,
        expected: &TextSnapshot,
        range: Range<usize>,
        replacement: &str,
    ) -> PlatformResult<ReplaceOutcome> {
        let edits = [Correction::new(range, replacement)];
        replace_batch(field, expected, ReplaceGuard::Snapshot, &edits).await
    }

    async fn replace_batch(
        field: &Fake,
        expected: &TextSnapshot,
        guard: ReplaceGuard,
        edits: &[Correction],
    ) -> PlatformResult<ReplaceOutcome> {
        super::replace_range(
            field,
            GuardedReplace {
                field: &FieldId("test-field".into()),
                expected,
                guard,
                edits,
            },
        )
        .await
    }

    #[tokio::test]
    async fn a_batch_keeps_the_caret_between_corrections_with_one_write() {
        let text = "Teh lantern lit teh path.";
        let field = Fake::new(text, TextOffsets::Utf16, true);
        field.selected(12, None);
        let edits = [Correction::new(0..3, "The"), Correction::new(16..19, "the")];
        let expected = field.snapshot_now();
        let outcome = replace_batch(&field, &expected, ReplaceGuard::Snapshot, &edits).await;

        assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
        assert_eq!(field.text(), "The lantern lit the path.");
        assert_eq!(field.calls(), ["snapshot", "set_text", "set_caret"]);
        assert_eq!(field.state.borrow().caret, 12);
    }

    #[tokio::test]
    async fn gecko_batch_undo_restores_both_paragraphs_and_the_end_caret_in_one_write() {
        let text = "I can receive it.\n\nI will receive it.";
        let field = Fake::gecko(text);
        field.selected(37, None);
        let edits = [
            Correction::new(6..13, "recieve"),
            Correction::new(26..33, "recieve"),
        ];
        let expected = field.snapshot_now();
        let outcome = replace_batch(&field, &expected, ReplaceGuard::TextOnly, &edits).await;

        assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
        assert_eq!(field.text(), "I can recieve it.\n\nI will recieve it.");
        assert_eq!(field.calls(), ["snapshot", "set_text", "set_caret"]);
        assert_eq!(field.state.borrow().caret, 37);
        assert_eq!(field.state.borrow().selection, None);
    }

    #[tokio::test]
    async fn gecko_batch_undo_maps_utf16_caret_across_changes_in_length() {
        let text = "😀 their dog\n\nthe cat";
        let field = Fake::gecko(text);
        field.selected(21, None);
        let edits = [
            Correction::new(word(text, "their"), "teh"),
            Correction::new(word(text, "the cat"), "teh cats"),
        ];
        let expected = field.snapshot_now();
        let outcome = replace_batch(&field, &expected, ReplaceGuard::TextOnly, &edits).await;

        assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
        assert_eq!(field.text(), "😀 teh dog\n\nteh cats");
        assert_eq!(field.state.borrow().caret, 20);
    }

    #[tokio::test]
    async fn gecko_batch_undo_still_checks_focus_and_text_before_writing() {
        let text = "one\n\ntwo";
        for lose_focus in [true, false] {
            let field = Fake::gecko(text);
            let expected = field.snapshot_now();
            if lose_focus {
                field.state.borrow_mut().focused = false;
            } else {
                field.state.borrow_mut().text.push('!');
            }
            let edits = [Correction::new(0..3, "One"), Correction::new(5..8, "Two")];
            let outcome = replace_batch(&field, &expected, ReplaceGuard::TextOnly, &edits).await;

            assert_eq!(outcome, Err(PlatformError::Changed));
            assert_eq!(field.calls(), ["snapshot"]);
        }
    }

    #[tokio::test]
    async fn gecko_child_cannot_borrow_breaks_or_change_the_blank_line() {
        let text = "one\n\ntwo";
        for (range, replacement) in [
            (0..3, "One\ntwo"),
            (0..8, "One two"),
            (0..8, "One\n\n\ntwo"),
            (0..8, "One\ntwo\n"),
            (0..8, "One\nnew\ntwo"),
            (0..8, "One\r\n\ntwo"),
            (0..8, "One\n\nt\u{2028}wo"),
        ] {
            let field = Fake::gecko(text);
            let result = replace_range(&field, &field.snapshot_now(), range, replacement).await;
            assert_eq!(result, Err(PlatformError::InvalidRange));
            assert!(field.calls().is_empty());
        }
    }

    #[tokio::test]
    async fn a_batch_maps_each_edit_boundary_in_the_toolkits_units() {
        let text = "😀 foxx café teh!";
        let edits = [
            Correction::new(word(text, "foxx"), "🦊"),
            Correction::new(word(text, "teh"), "their"),
        ];
        // Each pair gives the text before the caret on either side of the write.
        for (before, after) in [
            ("😀 ", "😀 "),
            ("😀 f", "😀 🦊"),
            ("😀 foxx", "😀 🦊"),
            ("😀 foxx ca", "😀 🦊 ca"),
            ("😀 foxx café ", "😀 🦊 café "),
            ("😀 foxx café t", "😀 🦊 café their"),
            ("😀 foxx café teh", "😀 🦊 café their"),
            (text, "😀 🦊 café their!"),
        ] {
            for field in [view(text), Fake::new(text, TextOffsets::Utf16, true)] {
                let from = field.offsets.count(before).unwrap();
                let to = field.offsets.count(after).unwrap();
                field.selected(from, None);
                let expected = field.snapshot_now();
                let outcome =
                    replace_batch(&field, &expected, ReplaceGuard::Snapshot, &edits).await;
                assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
                assert_eq!(field.text(), "😀 🦊 café their!");
                assert_eq!(field.state.borrow().caret, to, "from {before:?}");
            }
        }
    }

    #[tokio::test]
    async fn batch_undo_follows_a_caret_moved_between_a_deletion_and_an_insertion() {
        let field = view("An owl sings.");
        let expected = field.snapshot_now();
        let edits = [Correction::new(1..2, ""), Correction::new(6..6, " ")];
        // Move to the end of "owl", immediately before the inserted space.
        field.selected(6, None);
        let outcome = replace_batch(&field, &expected, ReplaceGuard::TextOnly, &edits).await;

        assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
        assert_eq!(field.text(), "A owl  sings.");
        assert_eq!(field.state.borrow().caret, 5);
    }

    #[tokio::test]
    async fn batch_undo_maps_both_ends_of_a_new_selection_and_keeps_its_direction() {
        let text = "😀 🦊 café their!";
        let edits = [
            Correction::new(word(text, "🦊"), "foxx"),
            Correction::new(word(text, "their"), "teh"),
        ];
        for (active, restored) in [(6, 8), (10, 12)] {
            let field = Fake::new(text, TextOffsets::Utf16, true);
            let expected = field.snapshot_now();
            field.selected(active, Some((6, 10)));
            let outcome = replace_batch(&field, &expected, ReplaceGuard::TextOnly, &edits).await;

            assert_eq!(outcome, Ok(ReplaceOutcome::complete(2)));
            assert_eq!(field.text(), "😀 foxx café teh!");
            let state = field.state.borrow();
            assert_eq!(state.selection, Some((8, 12)));
            assert_eq!(state.caret, restored);
        }
    }

    #[tokio::test]
    async fn replaces_a_word_in_a_multiline_view_and_keeps_the_caret() {
        let text = "first line\nteh quick fox\nlast line";
        let field = Fake::new(text, TextOffsets::Characters, true);
        field.selected(30, None);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, word(text, "teh"), "the")
            .await
            .unwrap();

        assert_eq!(field.text(), "first line\nthe quick fox\nlast line");
        assert_eq!(field.state.borrow().caret, 30);
    }

    #[tokio::test]
    async fn a_longer_replacement_moves_a_later_caret_along() {
        let text = "teh fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "their")
            .await
            .unwrap();

        assert_eq!(field.text(), "their fox");
        assert_eq!(field.state.borrow().caret, 9);
    }

    #[tokio::test]
    async fn a_caret_inside_the_replaced_word_lands_after_it() {
        let text = "teh fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        field.selected(1, None);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the").await.unwrap();

        assert_eq!(field.state.borrow().caret, 3);
    }

    #[tokio::test]
    async fn a_selection_elsewhere_is_selected_again_after_the_write() {
        let text = "teh quick fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        field.selected(13, Some((4, 13)));
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "their")
            .await
            .unwrap();

        let state = field.state.borrow();
        assert_eq!(state.text, "their quick fox");
        assert_eq!(state.selection, Some((6, 15)));
        assert_eq!(state.caret, 15);
    }

    #[tokio::test]
    async fn a_backwards_selection_keeps_its_caret_end() {
        let text = "teh quick fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        field.selected(4, Some((4, 13)));
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the").await.unwrap();

        let state = field.state.borrow();
        assert_eq!(state.selection, Some((4, 13)));
        assert_eq!(state.caret, 4);
    }

    #[tokio::test]
    async fn a_backwards_selection_keeps_its_caret_end_where_the_toolkit_takes_the_first_end() {
        let text = "teh quick fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        field.selected(4, Some((4, 13)));
        field.state.borrow_mut().selection_caret_first = true;
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the").await.unwrap();

        let state = field.state.borrow();
        assert_eq!(state.selection, Some((4, 13)));
        assert_eq!(state.caret, 4);
    }

    #[tokio::test]
    async fn counts_utf16_units_where_the_toolkit_does() {
        let text = "😀 teh fox";
        let field = Fake::new(text, TextOffsets::Utf16, false);
        field.selected(0, None);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, word(text, "teh"), "the")
            .await
            .unwrap();

        assert_eq!(field.text(), "😀 the fox");
    }

    #[tokio::test]
    async fn counts_characters_where_the_toolkit_does() {
        let text = "😀 teh fox";
        let field = Fake::new(text, TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, word(text, "teh"), "the")
            .await
            .unwrap();

        assert_eq!(field.text(), "😀 the fox");
    }

    #[tokio::test]
    async fn a_field_that_changed_since_read_is_not_written() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().text = "teh foxes".into();

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "teh foxes");
        assert!(!field.calls().contains(&"delete"));
        assert!(!field.calls().contains(&"set_text"));
    }

    #[tokio::test]
    async fn a_selection_that_moved_since_read_is_not_written() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, Some((4, 7)));
        let expected = field.snapshot_now();
        field.selected(3, Some((0, 3)));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "teh fox");
        assert!(!field.calls().contains(&"delete"));
    }

    #[tokio::test]
    async fn typing_after_the_first_mutation_keeps_the_complete_correction_and_the_new_text() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_write = Some(Box::new(|state| {
            state.text.push('!');
        }));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "the fox!");
    }

    #[tokio::test]
    async fn a_write_is_refused_or_unconfirmed_by_what_gram_saw_in_the_field() {
        // The user typed right after the write, so the text is not what gram expects.
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_write = Some(Box::new(|state| state.text.push('!')));
        assert_eq!(
            replace_outcome(&field, &expected, 0..3, "the").await,
            Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed))
        );

        // The text changed before the write, so there was none.
        let field = Fake::new("teh fox!", TextOffsets::Characters, false);
        assert_eq!(
            replace_outcome(&field, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
    }

    #[tokio::test]
    async fn losing_focus_after_the_first_mutation_leaves_a_complete_correction() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_write = Some(Box::new(|state| state.focused = false));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "the fox");
    }

    #[tokio::test]
    async fn an_unavailable_read_after_the_first_mutation_leaves_a_complete_correction() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().fail_read_after_write = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unavailable));
        assert_eq!(field.text(), "the fox");
    }

    #[tokio::test]
    async fn a_length_limit_that_accepts_only_part_of_the_write_restores_the_original() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();
        field.state.borrow_mut().max_chars = Some(8);

        let result = replace_range(&field, &expected, 0..3, "their").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh fox");
        assert_eq!(field.state.borrow().caret, 7);
    }

    #[tokio::test]
    async fn a_new_selection_refuses_apply_and_keeps_the_field_text() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.selected(7, Some((4, 7)));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "teh fox");
        assert_eq!(field.state.borrow().selection, Some((4, 7)));
    }

    #[tokio::test]
    async fn a_caret_move_during_the_final_focus_check_refuses_a_text_view_write() {
        let field = view("teh fox");
        field.selected(7, None);
        let expected = field.snapshot_now();
        field.state.borrow_mut().during_verify = Some(Box::new(|state| state.caret = 6));

        assert_eq!(
            replace_range(&field, &expected, 0..3, "the").await,
            Err(PlatformError::Changed)
        );
        assert!(!field.calls().contains(&"insert"));
        assert_eq!(field.state.borrow().caret, 6);
    }

    #[tokio::test]
    async fn missing_or_invalid_caret_refuses_a_snapshot_write() {
        let field = Fake::new("🙂 teh fox", TextOffsets::Utf16, false);
        field.selected(10, None);
        let expected = field.snapshot_now();
        let range = word(&expected.text, "teh");
        for (saved, current) in [(None, 10), (expected.caret, -1), (Some(1), 1)] {
            let mut expected = expected.clone();
            expected.caret = saved;
            field.selected(current, None);

            assert_eq!(
                replace_range(&field, &expected, range.clone(), "the").await,
                Err(PlatformError::Changed)
            );
        }
        assert!(!field.calls().contains(&"set_text"));
    }

    #[tokio::test]
    async fn undo_checks_the_text_even_if_the_user_selects_a_passage_after_apply() {
        let field = Fake::new("the fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.selected(7, Some((4, 7)));

        let edits = [Correction::new(0..3, "teh")];
        super::replace_range(
            &field,
            GuardedReplace {
                field: &FieldId("test-field".into()),
                expected: &expected,
                guard: ReplaceGuard::TextOnly,
                edits: &edits,
            },
        )
        .await
        .unwrap();

        assert_eq!(field.text(), "teh fox");
        assert_eq!(field.state.borrow().selection, Some((4, 7)));
    }

    #[tokio::test]
    async fn a_refused_replace_keeps_the_original_text_and_caret() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();
        field.state.borrow_mut().refuse_write = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh fox");
        assert_eq!(field.state.borrow().caret, 7);
    }

    #[tokio::test]
    async fn a_refused_delete_changes_nothing() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();
        field.state.borrow_mut().refuse_write = true;

        let result = replace_range(&field, &expected, 0..3, "").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh fox");
    }

    #[tokio::test]
    async fn a_single_line_field_refuses_a_newline() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        let result = replace_range(&field, &expected, 0..3, "the\nfox").await;

        assert_eq!(result, Err(PlatformError::InvalidRange));
        assert_eq!(field.text(), "teh fox");
    }

    #[tokio::test]
    async fn a_multiline_field_accepts_a_newline() {
        let field = Fake::new("teh fox", TextOffsets::Characters, true);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the\n")
            .await
            .unwrap();

        assert_eq!(field.text(), "the\n fox");
    }

    #[tokio::test]
    async fn deleting_a_range_writes_no_insert() {
        let field = Fake::new("the the fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 3..7, "").await.unwrap();

        assert_eq!(field.text(), "the fox");
        assert!(!field.calls().contains(&"set_text"));
    }

    #[tokio::test]
    async fn an_empty_range_inserts_without_deleting() {
        let field = Fake::new("the fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 3..3, " quick")
            .await
            .unwrap();

        assert_eq!(field.text(), "the quick fox");
        assert!(!field.calls().contains(&"delete"));
    }

    #[tokio::test]
    async fn a_field_with_an_embedded_object_is_not_reset_to_plain_text() {
        let field = Fake::new("teh \u{fffc} fox", TextOffsets::Characters, true);
        let expected = field.snapshot_now();

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh \u{fffc} fox");
    }

    #[tokio::test]
    async fn an_identical_replacement_writes_nothing() {
        let field = Fake::new("the fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the").await.unwrap();

        assert!(!field.calls().contains(&"delete"));
        assert!(!field.calls().contains(&"set_text"));
    }

    #[tokio::test]
    async fn a_truncated_snapshot_is_refused() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        let mut expected = field.snapshot_now();
        expected.truncated = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::InvalidRange));
    }

    #[tokio::test]
    async fn an_off_boundary_range_is_refused() {
        let field = Fake::new("é fox", TextOffsets::Characters, false);
        let expected = field.snapshot_now();

        let result = replace_range(&field, &expected, 1..3, "x").await;

        assert_eq!(result, Err(PlatformError::InvalidRange));
    }

    // ---- Range edit for GTK text views --------------------------------------

    fn view(text: &str) -> Fake {
        Fake::new(text, TextOffsets::Characters, true).in_place()
    }

    #[tokio::test]
    async fn a_text_view_edits_the_range_and_never_sets_the_whole_text() {
        let text = "first\nteh quick fox";
        let field = view(text);
        field.selected(14, None);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, word(text, "teh"), "the")
            .await
            .unwrap();

        assert_eq!(field.text(), "first\nthe quick fox");
        assert!(!field.calls().contains(&"set_text"));
        let calls = field.calls();
        let insert = calls.iter().position(|call| *call == "insert").unwrap();
        let delete = calls.iter().position(|call| *call == "delete").unwrap();
        assert!(insert < delete, "insert first so a failure loses no text");
        assert_eq!(field.state.borrow().caret, 14);
    }

    #[tokio::test]
    async fn a_text_view_keeps_a_selection_elsewhere() {
        let text = "teh quick fox";
        let field = view(text);
        field.selected(13, Some((4, 13)));
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "their")
            .await
            .unwrap();

        let state = field.state.borrow();
        assert_eq!(state.text, "their quick fox");
        assert_eq!(state.selection, Some((6, 15)));
        assert_eq!(state.caret, 15);
    }

    #[tokio::test]
    async fn a_text_view_edit_leaves_embedded_objects_alone() {
        let text = "teh \u{fffc} fox";
        let field = view(text);
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 0..3, "the").await.unwrap();

        assert_eq!(field.text(), "the \u{fffc} fox");
    }

    #[tokio::test]
    async fn a_text_view_refuses_to_replace_an_embedded_object() {
        let text = "a \u{fffc} fox";
        let field = view(text);
        let expected = field.snapshot_now();

        let result = replace_range(&field, &expected, word(text, "\u{fffc}"), "the").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), text);
    }

    #[tokio::test]
    async fn a_refused_insert_leaves_the_text_view_untouched() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().refuse_insert = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh fox");
        assert!(!field.calls().contains(&"delete"));
    }

    #[tokio::test]
    async fn typing_between_the_insert_and_the_delete_loses_nothing() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_insert = Some(Box::new(|state| state.text.push('!')));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        let text = field.text();
        assert!(text.contains("teh") && text.contains("the") && text.ends_with('!'));
        assert!(
            !field.calls().contains(&"delete"),
            "stale offsets must not delete"
        );
    }

    #[tokio::test]
    async fn focus_lost_after_the_insert_still_finishes_the_edit() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_insert = Some(Box::new(|state| state.focused = false));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "the fox");
    }

    #[tokio::test]
    async fn an_unreadable_field_after_the_insert_loses_nothing() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().fail_snapshot_after_insert = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unavailable));
        assert_eq!(field.text(), "tehthe fox");
    }

    #[tokio::test]
    async fn a_refused_delete_takes_the_insert_back_out() {
        let field = view("teh fox");
        field.selected(7, None);
        let expected = field.snapshot_now();
        field.state.borrow_mut().refuse_deletes = 1;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Unsupported));
        assert_eq!(field.text(), "teh fox");
    }

    #[tokio::test]
    async fn a_delete_that_changes_nothing_takes_the_insert_back_out_only_if_unchanged() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().ignore_delete = true;

        let result = replace_range(&field, &expected, 0..3, "the").await;

        // The fake ignores the rollback delete too, so the field keeps both
        // words and nothing is lost.
        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "tehthe fox");
    }

    #[tokio::test]
    async fn typing_after_the_delete_keeps_the_complete_correction_and_the_new_text() {
        let field = view("teh fox");
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_delete = Some(Box::new(|state| state.text.push('!')));

        let result = replace_range(&field, &expected, 0..3, "the").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.text(), "the fox!");
    }

    #[tokio::test]
    async fn a_text_view_deletion_is_one_delete_call() {
        let field = view("the the fox");
        let expected = field.snapshot_now();

        replace_range(&field, &expected, 3..7, "").await.unwrap();

        assert_eq!(field.text(), "the fox");
        assert!(!field.calls().contains(&"insert"));
    }

    #[tokio::test]
    async fn a_text_view_counts_utf16_units_where_the_toolkit_does() {
        let text = "😀 teh fox";
        let field = Fake::new(text, TextOffsets::Utf16, true).in_place();
        let expected = field.snapshot_now();

        replace_range(&field, &expected, word(text, "teh"), "the")
            .await
            .unwrap();

        assert_eq!(field.text(), "😀 the fox");
    }

    // ---- Length-limit recovery needs proof of truncation -----------------------

    #[tokio::test]
    async fn a_backspace_after_a_full_write_is_not_taken_for_truncation() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();
        field.state.borrow_mut().after_write = Some(Box::new(|state| {
            state.text.pop();
        }));

        let result = replace_range(&field, &expected, 0..3, "their").await;

        assert_eq!(result, Err(PlatformError::Changed));
        // The write and the user's Backspace both stand, and no probe is left.
        assert_eq!(field.text(), "their fo");
    }

    #[tokio::test]
    async fn a_refused_probe_delete_leaves_no_probe_character_in_the_field() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();
        {
            let mut state = field.state.borrow_mut();
            // The user Backspaces right after the full write, so the probe is
            // accepted (no length limit) and has to be taken out again.
            state.after_write = Some(Box::new(|state| {
                state.text.pop();
            }));
            // The toolkit refuses the delete that removes the probe.
            state.refuse_deletes = 1;
        }

        let result = replace_range(&field, &expected, 0..3, "their").await;

        assert_eq!(result, Err(PlatformError::Changed));
        // The probe is gram's own character: never left in the field. The
        // user's Backspace stands.
        assert_eq!(field.text(), "their fo");
    }

    #[tokio::test]
    async fn typing_during_the_length_probe_stops_the_restore() {
        let field = Fake::new("teh fox", TextOffsets::Characters, false);
        field.selected(7, None);
        let expected = field.snapshot_now();
        {
            let mut state = field.state.borrow_mut();
            state.max_chars = Some(8);
            state.after_insert = Some(Box::new(|state| state.text.push('!')));
        }

        let result = replace_range(&field, &expected, 0..3, "their").await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert!(field.text().ends_with('!'), "the user's text stays");
    }

    #[tokio::test]
    async fn gecko_rewrites_only_the_selected_paragraphs_and_undo_restores_the_draft() {
        let passage = "Teh peoples jumps evertime their workin were they are staying.\n\n\
                       i’ve been thinging about christmas allday";
        let preview = "The people jump every time they’re working where they’re staying.\n\n\
                       I’ve been thinking about Christmas all day.";
        let prefix = "Keep teh draft. ";
        let suffix = " Keep teh ending.";
        let draft = format!("{prefix}{passage}{suffix}");
        let field = Fake::gecko(&draft);
        let start = prefix.encode_utf16().count() as i32;
        let end = start + passage.encode_utf16().count() as i32;
        field.selected(end, Some((start, end)));
        let original = field.snapshot_now();

        let edit = Correction::new(word(&draft, passage), preview);
        let applied = replace_batch(&field, &original, ReplaceGuard::Snapshot, &[edit]).await;
        assert_eq!(applied, Ok(ReplaceOutcome::complete(1)));
        assert_eq!(field.calls(), ["snapshot", "set_text", "set_selection"]);
        let accepted = field.snapshot_now();
        assert_eq!(accepted.text, format!("{prefix}{preview}{suffix}"));
        let range = word(&accepted.text, preview);
        assert_eq!(accepted.selection, Some(range.clone()));
        assert_eq!(
            accepted.caret,
            Some(start as usize + preview.encode_utf16().count())
        );

        let undo = Correction::new(range, passage);
        let restored = replace_batch(&field, &accepted, ReplaceGuard::TextOnly, &[undo]).await;
        assert_eq!(restored, Ok(ReplaceOutcome::complete(1)));
        assert!(field.snapshot_now() == original);
    }

    #[tokio::test]
    async fn gecko_refuses_a_rewrite_if_only_the_selection_start_moved() {
        let text = "one\n\ntwo";
        let field = Fake::gecko(text);
        field.selected(8, Some((0, 8)));
        let original = field.snapshot_now();
        let edit = Correction::new(0..text.len(), "One\n\nTwo.");
        field.selected(8, Some((1, 8)));
        let moved = field.snapshot_now();

        let result = replace_batch(&field, &original, ReplaceGuard::Snapshot, &[edit]).await;

        assert_eq!(result, Err(PlatformError::Changed));
        assert_eq!(field.calls(), ["snapshot"]);
        assert!(field.snapshot_now() == moved);
    }
}
