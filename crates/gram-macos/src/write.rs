//! Guarded text replacement over macOS Accessibility (`AXSelectedTextRange` +
//! `AXSelectedText`, with a guarded keyboard or `AXValue` fallback).
//!
//! Matches the Linux `PlatformAdapter::replace` contract (`docs/linux-writes.md` and
//! `docs/macos-writes.md`):
//!
//! * Never reads or writes secure fields, Secure Event Input sessions, unfocused elements,
//!   or stale `FieldId`s.
//! * Re-reads and compares the field snapshot before writing, and re-verifies focus and
//!   security between setting `AXSelectedTextRange` and writing `AXSelectedText`.
//! * Applies edits in ascending order over UTF-16 `CFRange` offsets so multi-edit batches
//!   support exact prefix partial-apply and Undo through `gram-core`.
//! * Preserves embedded-object placeholders (`U+FFFC`) and adjusts the user's caret or
//!   selection after a confirmed write.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use unicode_segmentation::UnicodeSegmentation;

use gram_core::{
    Correction,
    logline::{Flow, ReplaceReason},
    platform::{
        FixContinuation, GuardedReplace, LINE_BREAKS, PlatformError, PlatformResult, ReplaceGuard,
        ReplaceOutcome, WriteFailure,
    },
};

use crate::{
    adapter::{AttrResult, AxBackend, EditorKey, MacAdapter, Target, Utf16Range, VerifiedTarget},
    offsets,
    pasteboard::Paste,
};

enum RangeAttempt {
    Done(Result<ReplaceOutcome, WriteFailure>),
    FallbackToAxValue {
        selection_mutated: Option<Utf16Range>,
    },
}

pub(crate) const MAX_KEY_UNITS: usize = 20;
const KEY_SETTLE: Duration = Duration::from_millis(500);
const SELECTION_BACKOFF: [Duration; 2] = [Duration::from_millis(50), Duration::from_millis(100)];
// Slack can publish a straight quote, then curl it one frame later (17 ms).
const FRAME_SETTLE: Duration = Duration::from_millis(25);

/// Apply `request` to the focused macOS element behind full focus, security, and
/// snapshot-comparison guards.
pub(crate) fn replace<B: AxBackend>(
    adapter: &MacAdapter<B>,
    request: GuardedReplace<'_>,
    flow: Flow,
) -> Result<ReplaceOutcome, WriteFailure> {
    // Check target identity, focus, Accessibility trust, and secure-field guards FIRST so
    // a write targeting a password field or stale FieldId always fails closed with zero
    // content reads or writes, even if the caller never read a valid snapshot.
    let target = adapter.target_for(request.field).map_err(focus_failure)?;
    let verified = adapter.verify_writable(&target).map_err(focus_failure)?;

    validate_request(&request, verified.multiline)?;

    let (initial_raw_range, saved_range, mapping) =
        preflight(adapter, &target, &verified, &request)?;

    if request
        .edits
        .iter()
        .all(|edit| request.expected.text[edit.range.clone()] == edit.replacement)
    {
        return Ok(ReplaceOutcome::complete(request.edits.len()));
    }

    // Never delete, replace, or insert embedded-object placeholders (U+FFFC).
    if request.edits.iter().any(|edit| {
        let orig = &request.expected.text[edit.range.clone()];
        orig != edit.replacement
            && (orig.contains('\u{fffc}') || edit.replacement.contains('\u{fffc}'))
    }) {
        return Err(PlatformError::Unsupported.into());
    }

    let range_settable = match adapter
        .backend()
        .is_selected_text_range_settable(verified.element)
    {
        AttrResult::Value(v) => v,
        AttrResult::Missing => false,
        AttrResult::Denied => return Err(PlatformError::AccessDenied.into()),
        AttrResult::Error => return Err(PlatformError::Unavailable.into()),
    };
    let selected_text_settable = if range_settable {
        match adapter
            .backend()
            .is_selected_text_settable(verified.element)
        {
            AttrResult::Value(v) => v,
            AttrResult::Missing => false,
            AttrResult::Denied => return Err(PlatformError::AccessDenied.into()),
            AttrResult::Error => return Err(PlatformError::Unavailable.into()),
        }
    } else {
        false
    };

    // Web editors can ignore AXSelectedText or flatten the DOM on AXValue.
    // Choose keys before any write, while preserving capability-query errors above.
    if verified.web_editor {
        if !range_settable {
            return Err(PlatformError::Unsupported.into());
        }
        for edit in request.edits {
            let original = &request.expected.text[edit.range.clone()];
            if original != edit.replacement {
                validate_key_edit(original, &edit.replacement, verified.multiline)?;
                // A deletion needs a uniquely placeable insertion for Undo.
                if (original.is_empty() || edit.replacement.is_empty())
                    && (mapping.ambiguous_caret(edit.range.start)
                        || mapping.ambiguous_caret(edit.range.end))
                {
                    return Err(PlatformError::Unsupported.into());
                }
            }
        }
    }

    if range_settable && (selected_text_settable || verified.web_editor) {
        let mut normalized = None;
        match replace_by_range(
            adapter,
            &target,
            &verified,
            &request,
            flow,
            (initial_raw_range, saved_range.clone(), mapping),
            &mut normalized,
        ) {
            RangeAttempt::Done(result) => {
                let mut outcome = result?;
                if let Some(mut edits) = normalized {
                    edits.truncate(outcome.applied);
                    outcome.normalized = Some(edits);
                }
                return Ok(outcome);
            }
            RangeAttempt::FallbackToAxValue { selection_mutated } => {
                return replace_by_value(
                    adapter,
                    &target,
                    &verified,
                    &request,
                    initial_raw_range,
                    saved_range,
                    range_settable,
                    selection_mutated,
                );
            }
        }
    }

    replace_by_value(
        adapter,
        &target,
        &verified,
        &request,
        initial_raw_range,
        saved_range,
        range_settable,
        None,
    )
}

fn focus_failure(error: PlatformError) -> WriteFailure {
    if error == PlatformError::Changed {
        WriteFailure::changed(ReplaceReason::FocusLost)
    } else {
        error.into()
    }
}

type InitialState = (
    Option<Utf16Range>,
    Option<Range<usize>>,
    offsets::WebOffsets,
);

/// AX can publish a frame of stale text, range or paragraph coordinates.
/// Retry only before any mutation. Focus, trust and secure-input failures
/// are terminal. Never substitute the new text or selection for the snapshot.
fn preflight<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
) -> Result<InitialState, WriteFailure> {
    let read = || read_preflight(adapter, target, verified, request);
    match read() {
        Err(failure)
            if verified.web_editor
                && matches!(
                    failure.reason,
                    ReplaceReason::TextMismatch
                        | ReplaceReason::SelectionMismatch
                        | ReplaceReason::RangeUnsupported
                ) =>
        {
            std::thread::sleep(FRAME_SETTLE);
            read()
        }
        result => result,
    }
}

fn read_preflight<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
) -> Result<InitialState, WriteFailure> {
    let web = verified.web_editor;
    let element = verify_editor(adapter, target, web)?.element;
    let text = read_current_text(adapter.backend(), element)?;
    verify_editor(adapter, target, web)?;
    if text != request.expected.text {
        return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
    }
    let raw = read_selected_range(adapter.backend(), element)?;
    verify_editor(adapter, target, web)?;
    let mapping = if web {
        let map = adapter.web_offsets(target, &text, verified.multiline);
        verify_editor(adapter, target, web)?;
        map?
    } else {
        offsets::WebOffsets::default()
    };
    let saved = check_initial_selection(adapter, target, request, raw, web.then_some(&mapping))?;
    if web && saved.is_none() {
        return Err(WriteFailure {
            error: PlatformError::Unsupported,
            reason: ReplaceReason::RangeUnsupported,
        });
    }
    Ok((raw, saved, mapping))
}

fn selection_failure(error: PlatformError) -> WriteFailure {
    WriteFailure {
        error,
        reason: ReplaceReason::SelectionMismatch,
    }
}

fn validate_key_edit(original: &str, replacement: &str, multiline: bool) -> PlatformResult<()> {
    // Undo must be able to type the original under the same rules.
    for ch in original.chars().chain(replacement.chars()) {
        if LINE_BREAKS.contains(&ch) {
            if !multiline {
                return Err(PlatformError::Unsupported);
            }
        } else if ch.is_control() {
            return Err(PlatformError::Unsupported);
        }
    }
    Ok(())
}

/// A caret left by a key, in bytes of the exact expected AXValue.
/// Its position in AXSelectedTextRange can change between reads.
struct WebCaret<'a> {
    byte: usize,
    mapping: &'a mut offsets::WebOffsets,
    paste: Option<Paste<'a>>,
}

/// A web editor can briefly omit the break immediately after the posted
/// text. Only wait for that exact break. Never use this value as confirmation.
fn missing_break(actual: &str, expected: &str, end: usize) -> bool {
    let (prefix, suffix) = expected.split_at(end);
    let Some(rest) = suffix
        .strip_prefix("\r\n")
        .or_else(|| suffix.strip_prefix(['\n', '\r']))
    else {
        return false;
    };
    actual.strip_prefix(prefix) == Some(rest)
}

pub(crate) fn verify_editor<'a, B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &'a Target<B::Element>,
    web: bool,
) -> Result<VerifiedTarget<'a, B::Element>, WriteFailure> {
    match adapter.verify_writable(target) {
        Ok(verified) if verified.web_editor == web => Ok(verified),
        Ok(_) | Err(PlatformError::Changed) => Err(WriteFailure::changed(ReplaceReason::FocusLost)),
        Err(error) => Err(error.into()),
    }
}

fn set_selection<B: AxBackend>(
    backend: &B,
    element: &B::Element,
    range: Utf16Range,
) -> Result<(), WriteFailure> {
    match backend.set_selected_text_range(element, range) {
        AttrResult::Value(()) => Ok(()),
        AttrResult::Missing => Err(WriteFailure {
            error: PlatformError::Unsupported,
            reason: ReplaceReason::RangeUnsupported,
        }),
        AttrResult::Denied => Err(PlatformError::AccessDenied.into()),
        AttrResult::Error => Err(PlatformError::Unavailable.into()),
    }
}

/// Only an outstanding AX selection change or posted key can justify polling.
/// Rechecks between writes must match on the first read.
enum WebUpdate<'a> {
    Selection {
        previous: Utf16Range,
        paragraph_end: bool,
    },
    Extend(Utf16Range),
    Key {
        before: &'a str,
        selection: Utf16Range,
        inserted: Range<usize>,
        allow_quotes: bool,
        check_layout: bool,
    },
}

fn collapsed_at_edge(range: Utf16Range, selection: Utf16Range) -> bool {
    range.length == 0
        && (range.location == selection.location
            || selection.location.checked_add(selection.length) == Some(range.location))
}

// AX can publish the final caret before the value. Selection coordinates
// can omit every break, and each isolated internal LF can become two.
// These bounds only allow another poll. The final mapped caret must be exact.
fn possible_paragraph_end(text: &str, units: isize) -> bool {
    let mut shortest = 0;
    let mut longest = 0;
    let mut after_text = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let width = ch.len_utf16() as isize;
        longest += width;
        if ch == '\n' && after_text && chars.peek().is_some_and(|next| !LINE_BREAKS.contains(next))
        {
            longest += 1;
        }
        after_text = !LINE_BREAKS.contains(&ch);
        if after_text {
            shortest += width;
        }
    }
    (shortest..=longest).contains(&units)
}

impl WebUpdate<'_> {
    fn pending(
        &self,
        text: &str,
        range: Utf16Range,
        expected: (&str, Utf16Range),
    ) -> Result<(), WriteFailure> {
        let (after, wanted) = expected;
        let valid_range = match self {
            Self::Extend(previous) => {
                if text != after {
                    return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
                }
                range == *previous
            }
            Self::Selection { previous, .. } => {
                if text != after {
                    return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
                }
                range == *previous
                    || collapsed_at_edge(range, *previous)
                    || collapsed_at_edge(range, wanted)
            }
            Self::Key {
                before,
                selection,
                inserted,
                ..
            } => {
                // The posted chunk can include unchanged letters. For
                // "evertime" we replace "ever" with "every " and keep "time".
                let chunk = &after[inserted.clone()];
                let prefix = text
                    .strip_prefix(&after[..inserted.start])
                    .and_then(|rest| rest.strip_suffix(&after[inserted.end..]))
                    .filter(|part| chunk.starts_with(part));
                if text != *before && prefix.is_none() && !missing_break(text, after, inserted.end)
                {
                    return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
                }
                if range == *selection || range == wanted || collapsed_at_edge(range, *selection) {
                    return Ok(());
                }
                // Only a collapsed caret can lead the text. Inside the old
                // selection it must end a visible prefix or be a possible
                // paragraph end while the value is still catching up.
                if range.length != 0 || range.location < selection.location {
                    return Err(WriteFailure::changed(ReplaceReason::SelectionMismatch));
                }
                let units = range.location - selection.location;
                prefix.is_some_and(|part| offsets::utf16_len(part) as isize == units)
                    || (units > selection.length
                        && offsets::utf16_to_byte(chunk, units as usize).is_ok())
                    || (text != after
                        && chunk.contains(LINE_BREAKS)
                        && possible_paragraph_end(chunk, units))
            }
        };
        valid_range
            .then_some(())
            .ok_or(WriteFailure::changed(ReplaceReason::SelectionMismatch))
    }
}

/// Compare only the inserted span. A web editor can expose an internal
/// paragraph boundary as one or two LFs. Never consume a leading/trailing
/// break, a third LF, or any of the unchanged prefix and suffix.
fn normalized_insert(expected: &str, actual: &str, inserted: Range<usize>, quotes: bool) -> bool {
    let Some(part) = actual
        .strip_prefix(&expected[..inserted.start])
        .and_then(|rest| rest.strip_suffix(&expected[inserted.end..]))
    else {
        return false;
    };
    let requested = &expected[inserted];
    let mut chars = part.chars().peekable();
    let mut wanted = requested.chars().peekable();
    let mut internal = false;
    while let Some(ch) = wanted.next() {
        let Some(other) = chars.next() else {
            return false;
        };
        if ch == '\n' && other == '\n' && internal {
            let mut a = 1;
            let mut b = 1;
            while wanted.next_if_eq(&'\n').is_some() {
                a += 1;
            }
            while chars.next_if_eq(&'\n').is_some() {
                b += 1;
            }
            if a != b
                && (a > 2 || b > 2 || wanted.peek().is_none_or(|next| LINE_BREAKS.contains(next)))
            {
                return false;
            }
        } else if ch != other
            && !(quotes
                && matches!(
                    (ch, other),
                    ('\'', '‘' | '’') | ('‘' | '’', '\'') | ('"', '“' | '”') | ('“' | '”', '"')
                ))
        {
            return false;
        }
        internal = !LINE_BREAKS.contains(&ch);
    }
    chars.next().is_none()
}

/// AXValue and AXSelectedTextRange can settle in either order. Return the
/// actual text only with its exact mapped caret. Never relax a preflight.
fn check_web_state<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    expected: (&str, Utf16Range),
    waiting_on: Option<WebUpdate<'_>>,
    mut caret: Option<WebCaret<'_>>,
) -> Result<(Utf16Range, String), WriteFailure> {
    let started = Instant::now();
    let deadline = started + KEY_SETTLE;
    let mut retries = SELECTION_BACKOFF.into_iter();
    let mut retry_at = retries.next().map(|delay| started + delay);
    let verify_web = || verify_editor(adapter, target, true);
    let normalized = match &waiting_on {
        Some(WebUpdate::Key {
            inserted,
            allow_quotes,
            before,
            ..
        }) => {
            let part = &expected.0[inserted.clone()];
            let quotes = *allow_quotes && part.contains(['\'', '"', '‘', '’', '“', '”']);
            (quotes || part.contains('\n')).then_some((inserted, quotes, *before))
        }
        _ => None,
    };
    loop {
        let read_at = Instant::now();
        let element = verify_web()?.element;
        let text = match adapter.backend().value_string(element) {
            AttrResult::Value(text) => text,
            AttrResult::Denied => return Err(PlatformError::AccessDenied.into()),
            AttrResult::Missing | AttrResult::Error => {
                return Err(PlatformError::Unavailable.into());
            }
        };
        verify_web()?;
        let matches = text == expected.0
            || normalized.is_some_and(|(span, quotes, before)| {
                text != before && normalized_insert(expected.0, &text, span.clone(), quotes)
            });
        // The editor consumed the item. Do not expose it while waiting for
        // the caret, the next layout frame or a potentially slow range probe.
        if matches && let Some(paste) = caret.as_mut().and_then(|state| state.paste.take()) {
            paste.restore_now();
        }
        let range = read_selected_range(adapter.backend(), element)?
            .ok_or(WriteFailure::changed(ReplaceReason::RangeUnsupported))?;
        verify_web()?;
        let mut wanted = expected.1;
        if matches && let Some(caret) = &mut caret {
            // A DOM update can change which breaks occupy selection positions,
            // even after a key was confirmed. Never infer a gap from a moved caret.
            *caret.mapping = adapter.web_offsets(target, &text, false)?;
            // The suffix is byte-identical even when a quote grew or shrank.
            let byte = text.len() - (expected.0.len() - caret.byte);
            wanted.location = caret.mapping.location(
                byte,
                offsets::byte_to_utf16(&text, byte).map_err(PlatformError::from)? as isize,
            );
            verify_web()?;
        }
        // The deadline limits retries. An AX read already in flight can
        // still confirm the exact text and mapped caret.
        if matches && range == wanted {
            // Give smart quotes and paragraph layout one frame to settle,
            // even on the last key. A second read must still match exactly.
            let check_layout = matches!(
                waiting_on,
                Some(WebUpdate::Key {
                    check_layout: true,
                    ..
                })
            );
            if (normalized.is_some() || check_layout) && read_at < started + FRAME_SETTLE {
                std::thread::sleep(
                    (started + FRAME_SETTLE).saturating_duration_since(Instant::now()),
                );
                if Instant::now() < deadline {
                    continue;
                }
            }
            return Ok((range, text));
        }
        // The original caret can persist while AX adopts the new paragraph map.
        let Some(update) = &waiting_on else {
            return Err(WriteFailure::changed(if matches {
                ReplaceReason::SelectionMismatch
            } else {
                ReplaceReason::TextMismatch
            }));
        };
        update.pending(if matches { expected.0 } else { &text }, range, expected)?;
        if let WebUpdate::Selection {
            previous,
            paragraph_end,
        } = update
        {
            // At a paragraph end the editor can collapse a requested word
            // to either edge indefinitely. Retry the same AX range only,
            // never a navigation key. Unrelated movement failed pending().
            let retryable = range == *previous
                || collapsed_at_edge(range, *previous)
                || (*paragraph_end && collapsed_at_edge(range, wanted));
            if !retryable {
                retry_at = None;
            } else if retry_at.is_some_and(|at| read_at >= at) && Instant::now() < deadline {
                set_selection(adapter.backend(), element, wanted)?;
                retry_at = retries.next().map(|delay| Instant::now() + delay);
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
        if Instant::now() >= deadline {
            return Err(WriteFailure::changed(match update {
                WebUpdate::Selection { .. } | WebUpdate::Extend(_) => {
                    ReplaceReason::SelectionTimeout
                }
                WebUpdate::Key { .. } => ReplaceReason::KeyTimeout,
            }));
        }
    }
}

/// A numeric range can round-trip even when it selects different text.
/// A missing or mismatched selection must never trigger whole-field fallback.
fn confirm_selected_text<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    web_map: Option<(&offsets::WebOffsets, usize)>,
    range: Utf16Range,
    expected: &str,
) -> Result<(), WriteFailure> {
    let web = web_map.is_some();
    let verified = verify_editor(adapter, target, web)?;
    let selected = match adapter.backend().selected_text(verified.element) {
        // Some controls omit AXSelectedText for a collapsed selection.
        AttrResult::Missing if expected.is_empty() => {
            verify_editor(adapter, target, web)?;
            adapter.backend().string_for_range(verified.element, range)
        }
        result => result,
    };
    match selected {
        AttrResult::Value(text) => {
            if text != expected
                && !web_map
                    .is_some_and(|(map, start)| map.matches_range_text(start, expected, &text))
            {
                return Err(WriteFailure::changed(ReplaceReason::SelectedTextMismatch));
            }
        }
        AttrResult::Missing => return Err(PlatformError::Unsupported.into()),
        AttrResult::Denied => return Err(PlatformError::AccessDenied.into()),
        AttrResult::Error => return Err(PlatformError::Unavailable.into()),
    }
    // The key path checks the full web state next. Native writes must
    // also catch a selection move during the selected-text read.
    if !web {
        verify_editor(adapter, target, web)?;
        if read_selected_range(adapter.backend(), verified.element)? != Some(range) {
            return Err(WriteFailure::changed(ReplaceReason::SelectionMismatch));
        }
        verify_editor(adapter, target, web)?;
    }
    Ok(())
}

/// Keep the unchanged suffix in the editor. In particular, "i've" to
/// "I've" only types "I", so smart quotes cannot rewrite the apostrophe.
fn unchanged_suffix(before: &str, after: &str) -> usize {
    let suffix = before
        .chars()
        .rev()
        .zip(after.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum();
    // Do not turn a replacement into a bare insertion or deletion.
    if suffix == before.len() || suffix == after.len() {
        0
    } else {
        suffix
    }
}

/// Return byte counts to skip at each end. Only trim a prefix if we
/// find a differing character on both sides after excluding the suffix.
fn web_edit_trim(before: &str, after: &str) -> (usize, usize) {
    let suffix = unchanged_suffix(before, after);
    let prefix = before[..before.len() - suffix]
        .char_indices()
        .zip(after[..after.len() - suffix].chars())
        .find_map(|((byte, a), b)| (a != b).then_some(byte))
        .unwrap_or(0);
    // Keep a break at a changed edge inside its surrounding text. Trimming
    // there can split CRLF or leave only a separator with no AX position.
    for text in [before, after] {
        let changed = &text[prefix..text.len() - suffix];
        if changed.starts_with(LINE_BREAKS) || changed.ends_with(LINE_BREAKS) {
            return (0, 0);
        }
    }
    (prefix, suffix)
}

/// AXValue and AXStringForRange can both concatenate adjacent blocks.
/// Compare the two glyphs across the edit's leading edge. Absolute positions
/// can change when the editor scrolls. A wrap is also a possible boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WebBoundary {
    Unknown,
    Inline,
    NextLine,
    BlankLine,
}

impl WebBoundary {
    fn separated(self) -> bool {
        matches!(self, Self::NextLine | Self::BlankLine)
    }
}

/// Find the first non-whitespace character without crossing a break that
/// the Rewrite itself may insert or remove.
fn right_glyph(text: &str, start: usize) -> Option<(usize, char)> {
    text[start..]
        .char_indices()
        .take_while(|(_, ch)| !LINE_BREAKS.contains(ch))
        .find(|(_, ch)| !ch.is_whitespace())
        .map(|(byte, ch)| (start + byte, ch))
}

pub(crate) fn web_boundary<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    mapping: &offsets::WebOffsets,
    text: &str,
    start: usize,
) -> Result<WebBoundary, WriteFailure> {
    let left = text[..start].trim_end();
    let (Some((before, a)), Some((after, b))) =
        (left.char_indices().next_back(), right_glyph(text, start))
    else {
        return Ok(WebBoundary::Inline);
    };
    let bounds = |byte, ch: char| {
        let location = mapping.location(
            byte,
            offsets::byte_to_utf16(text, byte).map_err(PlatformError::from)? as isize,
        );
        let range = Utf16Range {
            location,
            length: ch.len_utf16() as isize,
        };
        let element = verify_editor(adapter, target, true)?.element;
        let result = adapter.backend().bounds_for_range(element, range);
        verify_editor(adapter, target, true)?;
        match result {
            AttrResult::Value(rect) if rect.height > 0. && rect.bottom().is_finite() => {
                Ok(Some(rect))
            }
            AttrResult::Value(_) | AttrResult::Missing => Ok(None),
            AttrResult::Denied => Err(WriteFailure::from(PlatformError::AccessDenied)),
            AttrResult::Error => Err(WriteFailure::from(PlatformError::Unavailable)),
        }
    };
    let (Some(previous), Some(next)) = (bounds(before, a)?, bounds(after, b)?) else {
        return Ok(WebBoundary::Unknown);
    };
    let gap = next.y - previous.bottom();
    Ok(if gap >= previous.height.min(next.height) / 2. {
        WebBoundary::BlankLine
    } else if gap >= -previous.height.min(next.height) / 2. {
        // Adjacent lines can have overlapping glyph boxes.
        WebBoundary::NextLine
    } else {
        WebBoundary::Inline
    })
}

/// Extend from the verified caret. Never retry a key or change direction.
fn extend_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    text: &str,
    mapping: &offsets::WebOffsets,
    bytes: Range<usize>,
    mut current: Utf16Range,
    wanted: Utf16Range,
) -> Result<(), WriteFailure> {
    let forward = current.location == wanted.location;
    let mut extend = |key, units: usize| {
        let next = Utf16Range {
            location: if forward {
                current.location
            } else {
                current.location - units as isize
            },
            length: current.length + units as isize,
        };
        let element = verify_editor(adapter, target, true)?.element;
        adapter
            .backend()
            .post_editor_key(target.pid, element, key)
            .map_err(|error| WriteFailure {
                error,
                reason: ReplaceReason::KeyPostFailed,
            })?;
        check_web_state(
            adapter,
            target,
            (text, next),
            Some(WebUpdate::Extend(current)),
            None,
        )?;
        current = next;
        Ok::<_, WriteFailure>(())
    };
    let mut rest = &text[bytes.clone()];
    if forward {
        for grapheme in rest.graphemes(true) {
            extend(EditorKey::ShiftRight, offsets::utf16_len(grapheme))?;
        }
    }
    // A backward paragraph jump can only reach the start of the current block.
    // Walk partial lines and separators individually, skipping only gaps
    // proven by the AXStringForRange probe.
    while !forward && !rest.is_empty() {
        let line = rest.rsplit(LINE_BREAKS).next().unwrap();
        let prefix = &rest[..rest.len() - line.len()];
        let at_start = !prefix.is_empty() || text[..bytes.start].ends_with(LINE_BREAKS);
        let units = offsets::utf16_len(line);
        if at_start && units > MAX_KEY_UNITS {
            extend(EditorKey::ShiftOptionUp, units)?;
        } else {
            for grapheme in line.graphemes(true).rev() {
                extend(EditorKey::ShiftLeft, offsets::utf16_len(grapheme))?;
            }
        }
        let Some(separator) = prefix.graphemes(true).next_back() else {
            break;
        };
        rest = &prefix[..prefix.len() - separator.len()];
        let units = mapping
            .range_chars(bytes.start + rest.len(), separator)
            .map(char::len_utf16)
            .sum();
        if units > 0 {
            extend(EditorKey::ShiftLeft, units)?;
        }
    }
    if current != wanted {
        return Err(WriteFailure::changed(ReplaceReason::AmbiguousBoundary));
    }
    Ok(())
}

struct WebEdit<'a> {
    bytes: Range<usize>,
    selection: Utf16Range,
    boundary: WebBoundary,
    after: &'a str,
    replacement: &'a str,
    guard: ReplaceGuard,
    paste: bool,
}

/// One edit sends exactly one content event. The error flag distinguishes
/// a definite refusal from a possibly delivered key.
fn replace_web<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    mapping: &mut offsets::WebOffsets,
    before: &str,
    edit: WebEdit<'_>,
) -> Result<(Utf16Range, String), (WriteFailure, bool)> {
    let WebEdit {
        bytes,
        selection,
        boundary,
        after,
        paste,
        replacement,
        guard,
    } = edit;
    let inserted_end = bytes.start + replacement.len();
    let caret = Utf16Range {
        location: selection.location + offsets::utf16_len(replacement) as isize,
        length: 0,
    };
    let verify = || -> Result<_, WriteFailure> {
        confirm_selected_text(
            adapter,
            target,
            Some((mapping, bytes.start)),
            selection,
            &before[bytes.clone()],
        )?;
        check_web_state(adapter, target, (before, selection), None, None)?;
        let verified = verify_editor(adapter, target, true)?;
        if !verified.multiline
            && (before[bytes.clone()].contains(LINE_BREAKS) || replacement.contains(LINE_BREAKS))
        {
            return Err(WriteFailure::changed(ReplaceReason::FocusLost));
        }
        Ok(verified.element)
    };
    let element = verify().map_err(|error| (error, false))?;
    let backend = adapter.backend();
    let mut staged = if paste {
        let board = backend
            .pasteboard()
            .map_err(|error| (error.into(), false))?;
        let staged = Paste::stage(board, replacement, || verify().map(|_| ()))
            .map_err(|error| (error, false))?;
        verify().map_err(|error| (error, false))?;
        staged
            .ensure_owner()
            .map_err(|error| (error.into(), false))?;
        Some(staged)
    } else {
        None
    };
    let units;
    let key = if let Some(paste) = &mut staged {
        EditorKey::Paste(paste.sending())
    } else if replacement.is_empty() {
        EditorKey::Backspace
    } else {
        units = replacement.encode_utf16().collect::<Vec<_>>();
        EditorKey::Text(&units)
    };
    backend
        .post_editor_key(target.pid, element, key)
        .map_err(|error| {
            if let Some(paste) = staged.take() {
                paste.restore_now();
            }
            (
                WriteFailure {
                    error,
                    reason: ReplaceReason::KeyPostFailed,
                },
                false,
            )
        })?;
    let confirmed = check_web_state(
        adapter,
        target,
        (after, caret),
        Some(WebUpdate::Key {
            before,
            selection,
            inserted: bytes.start..inserted_end,
            allow_quotes: paste || guard == ReplaceGuard::Snapshot,
            check_layout: boundary.separated(),
        }),
        Some(WebCaret {
            byte: inserted_end,
            mapping,
            paste: staged,
        }),
    )
    .map_err(|error| (error, true))?;
    if boundary.separated() {
        let rest = &confirmed.1[bytes.start..];
        let layout_start = confirmed.1.len() - rest.trim_start().len();
        let actual = web_boundary(adapter, target, mapping, &confirmed.1, layout_start)
            .map_err(|error| (error, true))?;
        if actual != boundary && actual != WebBoundary::BlankLine {
            return Err((
                WriteFailure::changed(ReplaceReason::AmbiguousBoundary),
                true,
            ));
        }
    }
    Ok(confirmed)
}

fn validate_request(request: &GuardedReplace<'_>, multiline: bool) -> PlatformResult<()> {
    request.validate()?;
    if request.expected.start != 0 || request.expected.truncated {
        return Err(PlatformError::InvalidRange);
    }
    if let Some(selection) = &request.expected.selection
        && request.expected.text.get(selection.clone()).is_none()
    {
        return Err(PlatformError::InvalidRange);
    }
    for edit in request.edits {
        if edit.replacement.contains('\0') {
            return Err(PlatformError::InvalidRange);
        }
        if !multiline && edit.replacement.contains(['\n', '\r']) {
            return Err(PlatformError::InvalidRange);
        }
    }
    Ok(())
}

fn read_current_text<B: AxBackend>(backend: &B, element: &B::Element) -> PlatformResult<String> {
    match backend.value_string(element) {
        AttrResult::Value(text) => Ok(text),
        AttrResult::Missing => Ok(String::new()),
        AttrResult::Denied => Err(PlatformError::AccessDenied),
        AttrResult::Error => Err(PlatformError::Unavailable),
    }
}

fn read_selected_range<B: AxBackend>(
    backend: &B,
    element: &B::Element,
) -> PlatformResult<Option<Utf16Range>> {
    match backend.selected_text_range(element) {
        AttrResult::Value(range) => Ok(Some(range)),
        AttrResult::Missing => Ok(None),
        AttrResult::Denied => Err(PlatformError::AccessDenied),
        AttrResult::Error => Err(PlatformError::Unavailable),
    }
}

fn check_initial_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    request: &GuardedReplace<'_>,
    raw: Option<Utf16Range>,
    web_map: Option<&offsets::WebOffsets>,
) -> Result<Option<Range<usize>>, WriteFailure> {
    let snapshot = request.guard == ReplaceGuard::Snapshot;
    let expected = request.expected.selection.as_ref();
    let Some(range) = raw else {
        if snapshot && expected.is_some() {
            return Err(WriteFailure::changed(ReplaceReason::SelectionMismatch));
        }
        return Ok(None);
    };
    let text = &request.expected.text;
    let mapped = match web_map {
        Some(map) => map.selection_bytes(text, range.location, range.length),
        None => offsets::cf_range_to_bytes(text, range.location, range.length),
    };
    let mut bytes = match mapped {
        Ok(bytes) => bytes,
        // Undo only guards the text. Ignore an unplaceable cursor.
        Err(_) if !snapshot => return Ok(None),
        Err(error) => return Err(selection_failure(error.into())),
    };
    if snapshot {
        if let Some(map) = web_map {
            bytes = adapter.web_snapshot_selection(target, map, text, bytes)?;
        }
        if (!bytes.is_empty()).then_some(&bytes) != expected.filter(|range| !range.is_empty()) {
            return Err(WriteFailure::changed(ReplaceReason::SelectionMismatch));
        }
    }
    // Save AXValue units until the final map is known. Raw selection
    // positions can change after a key.
    offsets::byte_range_to_utf16(text, bytes)
        .map(Some)
        .map_err(|error| selection_failure(error.into()))
}

fn adjust_utf16_range(
    saved: Option<Range<usize>>,
    edit: Range<usize>,
    inserted_utf16: usize,
) -> Option<Range<usize>> {
    let saved = saved?;
    let adjust = |pos: usize| -> Option<usize> {
        if pos <= edit.start {
            Some(pos)
        } else if pos >= edit.end {
            (pos - (edit.end - edit.start)).checked_add(inserted_utf16)
        } else {
            edit.start.checked_add(inserted_utf16)
        }
    };
    Some(adjust(saved.start)?..adjust(saved.end)?)
}

fn usize_range_to_utf16(range: &Range<usize>) -> Option<Utf16Range> {
    let location = isize::try_from(range.start).ok()?;
    let length = isize::try_from(range.end.checked_sub(range.start)?).ok()?;
    Some(Utf16Range { location, length })
}

fn best_effort_restore_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    expected_text: &str,
    range: Range<usize>,
) {
    let Ok(verified) = adapter.verify_writable(target) else {
        return;
    };
    if offsets::utf16_range_to_bytes(expected_text, range.clone()).is_err() {
        return;
    }
    let Some(target_range) = usize_range_to_utf16(&range) else {
        return;
    };
    if read_current_text(adapter.backend(), verified.element)
        .ok()
        .as_deref()
        != Some(expected_text)
    {
        return;
    }
    if adapter.verify_writable(target).is_err() {
        return;
    }
    if read_selected_range(adapter.backend(), verified.element).ok() == Some(Some(target_range)) {
        return;
    }
    if adapter.verify_writable(target).is_err() {
        return;
    }
    let _ = adapter
        .backend()
        .set_selected_text_range(verified.element, target_range);
}

fn best_effort_restore_raw_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    expected_text: &str,
    expected_current: Utf16Range,
    original: Utf16Range,
) {
    if original == expected_current {
        return;
    }
    let Ok(verified) = adapter.verify_writable(target) else {
        return;
    };
    if read_current_text(adapter.backend(), verified.element)
        .ok()
        .as_deref()
        != Some(expected_text)
    {
        return;
    }
    if adapter.verify_writable(target).is_err() {
        return;
    }
    if read_selected_range(adapter.backend(), verified.element).ok() != Some(Some(expected_current))
    {
        return;
    }
    if adapter.verify_writable(target).is_err() {
        return;
    }
    let _ = adapter
        .backend()
        .set_selected_text_range(verified.element, original);
}

fn check_current_text<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    element: &B::Element,
    expected: &str,
) -> Result<(), WriteFailure> {
    verify_editor(adapter, target, false)?;
    if read_current_text(adapter.backend(), element)? != expected {
        return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
    }
    verify_editor(adapter, target, false)?;
    Ok(())
}

fn replace_by_range<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
    flow: Flow,
    initial: InitialState,
    normalized: &mut Option<Vec<Correction>>,
) -> RangeAttempt {
    let (initial_raw_range, mut saved_range, mut mapping) = initial;
    let backend = adapter.backend();
    let mut window = request.expected.text.clone();
    let mut applied = 0usize;
    let mut wrote_any = false;
    let mut old_end = 0usize;
    let mut new_end = 0usize;
    let mut web_selection = initial_raw_range;
    let mut web_caret = None;

    for correction in request.edits {
        let start = new_end + (correction.range.start - old_end);
        let end = start + correction.range.len();
        old_end = correction.range.end;
        new_end = start + correction.replacement.len();

        if window[start..end] == correction.replacement {
            applied += 1;
            continue;
        }

        let paste = verified.web_editor
            && !correction.replacement.is_empty()
            && (flow == Flow::Rewrite
                || window[start..end].contains(LINE_BREAKS)
                || correction.replacement.contains(LINE_BREAKS)
                || offsets::utf16_len(&correction.replacement) > MAX_KEY_UNITS);
        let (prefix, suffix) = if verified.web_editor && !paste {
            web_edit_trim(&window[start..end], &correction.replacement)
        } else {
            (0, 0)
        };
        let start = start + prefix;
        let end = end - suffix;
        let replacement = &correction.replacement[prefix..correction.replacement.len() - suffix];
        let (loc, len) = match offsets::bytes_to_cf_range(&window, start..end) {
            Ok(pair) => pair,
            Err(err) => {
                return RangeAttempt::Done(finish_definite_error(
                    applied,
                    wrote_any,
                    PlatformError::from(err),
                ));
            }
        };
        let mut before_selection = if verified.web_editor {
            web_selection
                .ok_or_else(|| WriteFailure::from(PlatformError::Unsupported))
                .and_then(|previous| {
                    let caret = web_caret.map(|byte| WebCaret {
                        byte,
                        mapping: &mut mapping,
                        paste: None,
                    });
                    check_web_state(adapter, target, (&window, previous), None, caret)
                        .map(|(range, _)| web_selection = Some(range))
                })
        } else {
            check_current_text(adapter, target, verified.element, &window)
        };
        // The last AX poll before edit zero can straddle a selection
        // update too. Only a fresh match against the original snapshot can
        // authorize a move. Never rebase after a key or in a changed field.
        if verified.web_editor
            && !wrote_any
            && matches!(&before_selection, Err(failure) if failure.reason == ReplaceReason::SelectionMismatch)
        {
            std::thread::sleep(FRAME_SETTLE);
            before_selection = read_preflight(adapter, target, verified, request).map(|state| {
                (web_selection, saved_range, mapping) = state;
            });
        }
        if let Err(error) = before_selection {
            return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
        }

        let boundary = if verified.web_editor && verified.multiline && start > 0 {
            match web_boundary(adapter, target, &mapping, &window, start) {
                Ok(boundary) => boundary,
                Err(error) => {
                    return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
                }
            }
        } else {
            WebBoundary::Inline
        };
        // If neither the replacement nor the suffix can supply a glyph,
        // refuse before typing instead of losing the layout check.
        let loses_measurement = boundary.separated()
            && replacement.trim().is_empty()
            && right_glyph(&window, end).is_none();
        // Repeat the insertion/Undo guard if the editor changed its map.
        if loses_measurement
            || ((start == end || replacement.is_empty())
                && (mapping.ambiguous_caret(start)
                    || mapping.ambiguous_caret(end)
                    || boundary.separated()))
        {
            return RangeAttempt::Done(finish_definite_error(
                applied,
                wrote_any,
                WriteFailure {
                    error: PlatformError::Unsupported,
                    reason: ReplaceReason::AmbiguousBoundary,
                },
            ));
        }
        // An omitted break inside the selection shortens its length too.
        // Never turn a nonempty edit into a key at a collapsed caret.
        let location = mapping.location(start, loc);
        let target_range = Utf16Range {
            location,
            length: mapping.location(end, loc + len) - location,
        };
        if verified.web_editor
            && start != end
            && (target_range.length == 0
                || mapping.selection_bytes(&window, location, target_range.length)
                    != Ok(start..end))
        {
            return RangeAttempt::Done(finish_definite_error(
                applied,
                wrote_any,
                WriteFailure {
                    error: PlatformError::Unsupported,
                    reason: ReplaceReason::RangeUnsupported,
                },
            ));
        }
        let utf16_start = loc as usize;
        let utf16_end = utf16_start + len as usize;
        let mut inserted_utf16 = offsets::utf16_len(replacement);

        // At a shared paragraph start only a backward selection is safe.
        let backward = verified.web_editor
            && start != end
            && (window[..start].ends_with(LINE_BREAKS) || boundary != WebBoundary::Inline);
        // AX can collapse every range ending at a break, or leave the
        // caret on the next line. Anchor short inline Corrections inside
        // the paragraph and let the editor select up to the break.
        let paragraph_end =
            verified.web_editor && start != end && window[end..].starts_with(LINE_BREAKS);
        let forward = paragraph_end
            && !backward
            && verified.multiline
            && !paste
            && !replacement.is_empty()
            && len <= MAX_KEY_UNITS as isize
            && !mapping.ambiguous_caret(start);
        let initial = if backward || forward {
            Utf16Range {
                location: if backward {
                    location + target_range.length
                } else {
                    location
                },
                length: 0,
            }
        } else {
            target_range
        };
        if let Err(failure) = set_selection(backend, verified.element, initial) {
            if failure.error == PlatformError::Unsupported && !wrote_any && !verified.web_editor {
                return RangeAttempt::FallbackToAxValue {
                    selection_mutated: None,
                };
            }
            return RangeAttempt::Done(finish_definite_error(applied, wrote_any, failure));
        }

        if verified.web_editor {
            if let Err(error) = check_web_state(
                adapter,
                target,
                (&window, initial),
                web_selection.map(|previous| WebUpdate::Selection {
                    previous,
                    paragraph_end: paragraph_end && initial.length > 0,
                }),
                None,
            ) {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
            if (backward || forward)
                && let Err(error) = extend_selection(
                    adapter,
                    target,
                    &window,
                    &mapping,
                    start..end,
                    initial,
                    target_range,
                )
            {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
        } else {
            // Confirm the selection landed before calling AXSelectedText.
            if let Err(error) = check_current_text(adapter, target, verified.element, &window) {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
            match read_selected_range(backend, verified.element) {
                Ok(Some(actual)) if actual == target_range => {}
                Ok(actual) if !wrote_any && (actual.is_none() || actual == initial_raw_range) => {
                    // The control ignored AXSelectedTextRange without changing text.
                    return RangeAttempt::FallbackToAxValue {
                        selection_mutated: None,
                    };
                }
                Ok(None) => {
                    return RangeAttempt::Done(Ok(ReplaceOutcome {
                        applied,
                        error: Some(PlatformError::Unsupported),
                        unconfirmed: false,
                        reason: Some(ReplaceReason::RangeUnsupported),
                        normalized: None,
                        continuation: FixContinuation::TextOnly,
                    }));
                }
                Ok(Some(_)) => {
                    return RangeAttempt::Done(finish_definite_error(
                        applied,
                        wrote_any,
                        WriteFailure::changed(ReplaceReason::SelectionMismatch),
                    ));
                }
                Err(error) => {
                    return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
                }
            }
        }

        let mut next_window = window.clone();
        next_window.replace_range(start..end, replacement);

        if !verified.web_editor {
            if let Err(error) =
                confirm_selected_text(adapter, target, None, target_range, &window[start..end])
            {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
            let response = backend.set_selected_text(verified.element, replacement);
            if response == AttrResult::Denied {
                if !wrote_any && let Some(original) = initial_raw_range {
                    best_effort_restore_raw_selection(
                        adapter,
                        target,
                        &window,
                        target_range,
                        original,
                    );
                }
                return RangeAttempt::Done(finish_definite_error(
                    applied,
                    wrote_any,
                    PlatformError::AccessDenied,
                ));
            }

            // Verify focus and non-secure status before reading AXValue back.
            let actual = adapter
                .verify_writable(target)
                .and_then(|_| read_current_text(backend, verified.element))
                .and_then(|actual| adapter.verify_writable(target).map(|_| actual));
            let actual = match actual {
                Ok(text) => text,
                Err(error) => {
                    return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(applied, error)));
                }
            };

            if actual != next_window {
                match response {
                    AttrResult::Missing if actual == window && !wrote_any => {
                        return RangeAttempt::FallbackToAxValue {
                            selection_mutated: Some(target_range),
                        };
                    }
                    AttrResult::Missing if actual == window => {
                        return RangeAttempt::Done(Ok(ReplaceOutcome {
                            applied,
                            error: Some(PlatformError::Unsupported),
                            unconfirmed: false,
                            reason: Some(ReplaceReason::Unsupported),
                            normalized: None,
                            continuation: FixContinuation::TextOnly,
                        }));
                    }
                    AttrResult::Error => {
                        return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(
                            applied,
                            PlatformError::Unavailable,
                        )));
                    }
                    _ => {
                        return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(
                            applied,
                            PlatformError::Changed,
                        )));
                    }
                }
            }
        } else {
            match replace_web(
                adapter,
                target,
                &mut mapping,
                &window,
                WebEdit {
                    bytes: start..end,
                    selection: target_range,
                    boundary,
                    after: &next_window,
                    guard: request.guard,
                    replacement,
                    paste,
                },
            ) {
                Ok((caret, actual)) => {
                    // Paragraph normalization can shift both the UTF-8
                    // offsets of later edits and the saved UTF-16 selection.
                    let inserted_end = actual.len() - (window.len() - end);
                    if actual != next_window {
                        let edits = normalized.get_or_insert_with(|| request.edits.to_vec());
                        inserted_utf16 = offsets::utf16_len(&actual[start..inserted_end]);
                        new_end = inserted_end + suffix;
                        edits[applied].replacement = actual[start - prefix..new_end].to_owned();
                        next_window = actual;
                    }
                    web_selection = Some(caret);
                    web_caret = Some(inserted_end);
                }
                Err((failure, posted)) => {
                    if posted {
                        return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(
                            applied,
                            failure.error,
                        )
                        .with_reason(failure.reason)));
                    }
                    if failure.error == PlatformError::Unsupported
                        && !wrote_any
                        && let Some(original) = web_selection
                    {
                        best_effort_restore_raw_selection(
                            adapter,
                            target,
                            &window,
                            target_range,
                            original,
                        );
                    }
                    return RangeAttempt::Done(finish_definite_error(applied, wrote_any, failure));
                }
            }
        }
        window = next_window;
        applied += 1;
        wrote_any = true;
        saved_range = adjust_utf16_range(saved_range, utf16_start..utf16_end, inserted_utf16);
    }

    if wrote_any && let Some(restored) = saved_range {
        if verified.web_editor {
            if let Some(current) = web_selection
                && let Ok(bytes) = offsets::utf16_range_to_bytes(&window, restored.clone())
            {
                let location = mapping.location(bytes.start, restored.start as isize);
                let end = mapping.location(bytes.end, restored.end as isize);
                let restored = Utf16Range {
                    location,
                    length: end - location,
                };
                best_effort_restore_raw_selection(adapter, target, &window, current, restored);
            }
        } else {
            best_effort_restore_selection(adapter, target, &window, restored);
        }
    }

    RangeAttempt::Done(Ok(ReplaceOutcome::complete(applied)))
}

#[allow(clippy::too_many_arguments)]
fn replace_by_value<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &Target<B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
    initial_raw_range: Option<Utf16Range>,
    mut saved_range: Option<Range<usize>>,
    range_settable: bool,
    selection_mutated: Option<Utf16Range>,
) -> Result<ReplaceOutcome, WriteFailure> {
    let backend = adapter.backend();
    // Setting the whole AXValue string would replace embedded objects with plain text.
    if request.expected.text.contains('\u{fffc}') {
        if let (Some(mutated), Some(orig)) = (selection_mutated, initial_raw_range) {
            best_effort_restore_raw_selection(
                adapter,
                target,
                &request.expected.text,
                mutated,
                orig,
            );
        }
        return Err(PlatformError::Unsupported.into());
    }

    let updated = request.updated_text()?;

    // Compute the adjusted caret/selection across the whole batch in UTF-16 units.
    if saved_range.is_some() {
        let mut sim = request.expected.text.clone();
        let mut old_end = 0usize;
        let mut new_end = 0usize;
        for correction in request.edits {
            let start = new_end + (correction.range.start - old_end);
            let end = start + correction.range.len();
            old_end = correction.range.end;
            new_end = start + correction.replacement.len();
            if sim[start..end] == correction.replacement {
                continue;
            }
            let (loc, len) =
                offsets::bytes_to_cf_range(&sim, start..end).map_err(PlatformError::from)?;
            let utf16_start = loc as usize;
            let utf16_end = utf16_start + len as usize;
            let inserted_utf16 = offsets::utf16_len(&correction.replacement);
            saved_range = adjust_utf16_range(saved_range, utf16_start..utf16_end, inserted_utf16);
            sim.replace_range(start..end, &correction.replacement);
        }
    }

    // Re-verify focus, security, text, and selection immediately before writing AXValue.
    verify_editor(adapter, target, false)?;
    let current_text = read_current_text(backend, verified.element)?;
    if current_text != request.expected.text {
        return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
    }
    verify_editor(adapter, target, false)?;
    if let Some(expected_sel) = selection_mutated {
        if read_selected_range(backend, verified.element)? != Some(expected_sel) {
            return Err(WriteFailure::changed(ReplaceReason::SelectionMismatch));
        }
    } else if request.guard == ReplaceGuard::Snapshot {
        let current_raw = read_selected_range(backend, verified.element)?;
        check_initial_selection(adapter, target, request, current_raw, None)?;
    }
    verify_editor(adapter, target, false)?;

    let write_res = backend.set_value_string(verified.element, &updated);
    if write_res == AttrResult::Denied {
        if let (Some(mutated), Some(orig)) = (selection_mutated, initial_raw_range) {
            best_effort_restore_raw_selection(
                adapter,
                target,
                &request.expected.text,
                mutated,
                orig,
            );
        }
        return Err(PlatformError::AccessDenied.into());
    }

    if let Err(err) = adapter.verify_writable(target) {
        return Ok(ReplaceOutcome::unconfirmed(0, err));
    }
    let actual = match read_current_text(backend, verified.element) {
        Ok(text) => text,
        Err(err) => return Ok(ReplaceOutcome::unconfirmed(0, err)),
    };
    if let Err(err) = adapter.verify_writable(target) {
        return Ok(ReplaceOutcome::unconfirmed(0, err));
    }

    if actual == updated {
        if range_settable && let Some(restored) = saved_range {
            best_effort_restore_selection(adapter, target, &updated, restored);
        }
        return Ok(ReplaceOutcome::complete(request.edits.len()));
    }

    match write_res {
        AttrResult::Missing if actual == request.expected.text => {
            if let (Some(mutated), Some(orig)) = (selection_mutated, initial_raw_range) {
                best_effort_restore_raw_selection(
                    adapter,
                    target,
                    &request.expected.text,
                    mutated,
                    orig,
                );
            }
            Err(PlatformError::Unsupported.into())
        }
        AttrResult::Error => Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Unavailable)),
        AttrResult::Value(()) | AttrResult::Missing | AttrResult::Denied => {
            Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed))
        }
    }
}

fn finish_definite_error(
    applied: usize,
    wrote_any: bool,
    failure: impl Into<WriteFailure>,
) -> Result<ReplaceOutcome, WriteFailure> {
    let failure = failure.into();
    if !wrote_any {
        Err(failure)
    } else {
        Ok(ReplaceOutcome {
            applied,
            error: Some(failure.error),
            unconfirmed: false,
            reason: Some(failure.reason),
            normalized: None,
            continuation: FixContinuation::TextOnly,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{HashMap, VecDeque},
        ops::Range,
        sync::{Arc, Mutex},
    };

    use gram_core::{
        Correction,
        logline::{Flow, ReplaceReason},
        platform::{
            FieldId, FixContinuation, GuardedReplace, PlatformError, PlatformResult, ReplaceGuard,
            ReplaceOutcome, TextSnapshot, WriteFailure,
        },
    };

    use crate::{
        adapter::{AttrResult, AxBackend, EditorKey, MacAdapter, RunningApp, Utf16Range},
        offsets,
        pasteboard::{Item, Pasteboard},
    };

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        FocusedElement,
        ValueString,
        SelectedTextRange,
        SelectedText,
        StringForRange,
        IsSelectedTextRangeSettable,
        IsSelectedTextSettable,
        SetSelectedTextRange(Utf16Range),
        SetSelectedText(String),
        SetValueString(String),
    }

    type Hook = Box<dyn FnOnce(&mut FakeState) + Send>;
    type Change = fn(&mut FakeState);

    struct FakeNode {
        pid: i32,
        role: &'static str,
        subrole: Option<&'static str>,
        parent: Option<u64>,
        enabled: bool,
        value_settable: bool,
        range_settable: AttrResult<bool>,
        selected_text_settable: AttrResult<bool>,
        value: AttrResult<String>,
        selection: AttrResult<Utf16Range>,
    }

    impl FakeNode {
        fn app(pid: i32) -> Self {
            Self {
                pid,
                role: "AXApplication",
                subrole: None,
                parent: None,
                enabled: true,
                value_settable: false,
                range_settable: AttrResult::Value(false),
                selected_text_settable: AttrResult::Value(false),
                value: AttrResult::Missing,
                selection: AttrResult::Missing,
            }
        }

        fn window(pid: i32, parent: u64) -> Self {
            Self {
                pid,
                role: "AXWindow",
                subrole: Some("AXStandardWindow"),
                parent: Some(parent),
                enabled: true,
                value_settable: false,
                range_settable: AttrResult::Value(false),
                selected_text_settable: AttrResult::Value(false),
                value: AttrResult::Missing,
                selection: AttrResult::Missing,
            }
        }

        fn field(
            pid: i32,
            parent: u64,
            role: &'static str,
            text: &str,
            selection: Option<(isize, isize)>,
        ) -> Self {
            Self {
                pid,
                role,
                subrole: None,
                parent: Some(parent),
                enabled: true,
                value_settable: true,
                range_settable: AttrResult::Value(true),
                selected_text_settable: AttrResult::Value(true),
                value: AttrResult::Value(text.to_owned()),
                selection: match selection {
                    Some((location, length)) => AttrResult::Value(Utf16Range { location, length }),
                    None => AttrResult::Missing,
                },
            }
        }
    }

    struct FakeState {
        trusted: bool,
        secure_input: bool,
        frontmost: Option<RunningApp>,
        focused: AttrResult<u64>,
        nodes: HashMap<u64, FakeNode>,
        calls: Vec<Call>,
        /// Custom behavior for `set_selected_text_range`.
        ignore_set_range: bool,
        set_range_result: Option<AttrResult<()>>,
        /// Custom behavior for `set_selected_text` (per call index, 0-based).
        selected_text_calls: usize,
        fail_selected_text_at: Option<(usize, AttrResult<()>, bool /* mutate_anyway */)>,
        /// Custom behavior for `set_value_string`.
        set_value_result: Option<(AttrResult<()>, Option<String> /* override_value */)>,
        /// Hooks triggered at exact points in the write lifecycle.
        on_initial_value_read: Option<Hook>,
        after_range_read: Option<Hook>,
        on_after_set_range: Option<(usize, Hook)>,
        set_range_calls: usize,
        on_after_selected_text: Option<(usize, Hook)>,
        on_before_set_value: Option<Hook>,
        on_after_set_value: Option<Hook>,
        key_events: usize,
        pasteboard_touches: usize,
        board: Vec<Item>,
        owner: isize,
        pastes: usize,
        reject_paste: bool,
        on_publish: Option<Change>,
        keys: Vec<String>,
        collapse_blank_line: bool,
        // A DOM boundary can be absent from both Accessibility strings.
        dom_break: Option<isize>,
        wrap: Option<isize>,
        missing_bounds: bool,
        backward: bool,
        ignore_extend: bool,
        selected: Option<AttrResult<String>>,
        range_text: Option<AttrResult<String>>,
        after_selected_read: Option<Hook>,
        hook_key: usize,
        // Report one temporary value and caret per poll after this key.
        key_polls: VecDeque<(String, isize)>,
        on_after_key: Option<fn(&mut FakeState)>,
    }

    #[derive(Clone)]
    struct FakeBackend(Arc<Mutex<FakeState>>);

    impl FakeBackend {
        fn new(role: &'static str, text: &str, selection: Option<(isize, isize)>) -> Self {
            let app = RunningApp {
                pid: 4242,
                bundle_id: Some("com.apple.TextEdit".into()),
                localized_name: Some("TextEdit".into()),
                executable_name: Some("TextEdit".into()),
                regular: true,
            };
            let mut nodes = HashMap::new();
            nodes.insert(1, FakeNode::app(4242));
            nodes.insert(2, FakeNode::window(4242, 1));
            nodes.insert(3, FakeNode::field(4242, 2, role, text, selection));
            Self(Arc::new(Mutex::new(FakeState {
                trusted: true,
                secure_input: false,
                frontmost: Some(app),
                focused: AttrResult::Value(3),
                nodes,
                calls: Vec::new(),
                ignore_set_range: false,
                set_range_result: None,
                selected_text_calls: 0,
                fail_selected_text_at: None,
                set_value_result: None,
                on_initial_value_read: None,
                after_range_read: None,
                on_after_set_range: None,
                set_range_calls: 0,
                on_after_selected_text: None,
                on_before_set_value: None,
                on_after_set_value: None,
                key_events: 0,
                pasteboard_touches: 0,
                owner: 0,
                board: vec![vec![("test.custom".into(), vec![0, 255, 1])]],
                pastes: 0,
                reject_paste: false,
                on_publish: None,
                keys: Vec::new(),
                collapse_blank_line: false,
                dom_break: None,
                wrap: None,
                missing_bounds: false,
                backward: false,
                ignore_extend: false,
                selected: None,
                range_text: None,
                after_selected_read: None,
                hook_key: 1,
                key_polls: VecDeque::new(),
                on_after_key: None,
            })))
        }

        fn web_editor(text: &str) -> Self {
            let backend = Self::new("AXTextArea", text, Some((0, 0)));
            {
                let mut state = backend.state();
                state.frontmost.as_mut().unwrap().bundle_id = Some("com.google.Chrome".into());
                let mut web_area = FakeNode::window(4242, 1);
                web_area.role = "AXWebArea";
                state.nodes.insert(4, web_area);
                let field = state.nodes.get_mut(&3).unwrap();
                field.parent = Some(4);
                field.selected_text_settable = AttrResult::Value(false);
            }
            backend
        }

        fn vscode_editor(text: &str) -> Self {
            let backend = Self::web_editor(text);
            {
                let mut state = backend.state();
                state.frontmost.as_mut().unwrap().bundle_id = Some("com.microsoft.VSCode".into());
                state.nodes.get_mut(&3).unwrap().selected_text_settable = AttrResult::Value(true);
            }
            backend
        }

        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.0.lock().unwrap()
        }

        fn text(&self) -> String {
            match &self.state().nodes.get(&3).unwrap().value {
                AttrResult::Value(s) => s.clone(),
                other => panic!("unexpected value: {other:?}"),
            }
        }

        fn selection(&self) -> Option<Utf16Range> {
            match self.state().nodes.get(&3).unwrap().selection {
                AttrResult::Value(r) => Some(r),
                _ => None,
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.state().calls.clone()
        }

        fn write_calls(&self) -> Vec<Call> {
            self.state()
                .calls
                .iter()
                .filter(|c| {
                    matches!(
                        c,
                        Call::SetSelectedTextRange(_)
                            | Call::SetSelectedText(_)
                            | Call::SetValueString(_)
                    )
                })
                .cloned()
                .collect()
        }

        fn clear_calls(&self) {
            self.state().calls.clear();
        }
    }

    impl Pasteboard for FakeBackend {
        fn change_count(&self) -> isize {
            self.state().owner
        }
        fn items(&self) -> PlatformResult<Vec<Item>> {
            Ok(self.state().board.clone())
        }
        fn clear(&self) -> isize {
            let mut s = self.state();
            s.owner += 1;
            s.board.clear();
            s.owner
        }
        fn write(&self, owner: isize, items: &[Item]) -> PlatformResult<()> {
            let mut s = self.state();
            assert_eq!(owner, s.owner);
            s.board = items.to_vec();
            if let Some(hook) = s.on_publish.take() {
                hook(&mut s);
            }
            Ok(())
        }
    }

    impl AxBackend for FakeBackend {
        fn pasteboard(&self) -> PlatformResult<&dyn Pasteboard> {
            self.state().pasteboard_touches += 1;
            Ok(self)
        }
        type Element = u64;

        fn is_trusted(&self) -> bool {
            self.state().trusted
        }

        fn is_secure_input_enabled(&self) -> bool {
            self.state().secure_input
        }

        fn frontmost_app(&self) -> Option<RunningApp> {
            self.state().frontmost.clone()
        }

        fn running_apps(&self) -> Vec<RunningApp> {
            self.state().frontmost.iter().cloned().collect()
        }

        fn focused_element(&self, _: i32) -> AttrResult<u64> {
            let mut s = self.state();
            s.calls.push(Call::FocusedElement);
            s.focused.clone()
        }

        fn element_pid(&self, element: &u64) -> AttrResult<i32> {
            self.state()
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| AttrResult::Value(n.pid))
        }

        fn elements_equal(&self, a: &u64, b: &u64) -> bool {
            a == b
        }

        fn role(&self, element: &u64) -> AttrResult<String> {
            self.state()
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| AttrResult::Value(n.role.into()))
        }

        fn subrole(&self, element: &u64) -> AttrResult<String> {
            match self.state().nodes.get(element) {
                Some(n) => match n.subrole {
                    Some(sr) => AttrResult::Value(sr.into()),
                    None => AttrResult::Missing,
                },
                None => AttrResult::Error,
            }
        }

        fn parent(&self, element: &u64) -> AttrResult<u64> {
            match self.state().nodes.get(element) {
                Some(n) => match n.parent {
                    Some(p) => AttrResult::Value(p),
                    None => AttrResult::Missing,
                },
                None => AttrResult::Error,
            }
        }

        fn enabled(&self, element: &u64) -> AttrResult<bool> {
            self.state()
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| AttrResult::Value(n.enabled))
        }

        fn is_value_settable(&self, element: &u64) -> AttrResult<bool> {
            self.state()
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| AttrResult::Value(n.value_settable))
        }

        fn is_selected_text_range_settable(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(Call::IsSelectedTextRangeSettable);
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.range_settable.clone())
        }

        fn is_selected_text_settable(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(Call::IsSelectedTextSettable);
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.selected_text_settable.clone())
        }

        fn value_string(&self, element: &u64) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(Call::ValueString);
            if s.key_events == s.hook_key
                && let Some((text, _)) = s.key_polls.front()
            {
                return AttrResult::Value(text.clone());
            }
            let res = s
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.value.clone());
            if let Some(hook) = s.on_initial_value_read.take() {
                hook(&mut s);
            }
            res
        }

        fn selected_text_range(&self, element: &u64) -> AttrResult<Utf16Range> {
            let mut s = self.state();
            s.calls.push(Call::SelectedTextRange);
            let range = if s.key_events == s.hook_key
                && let Some((_, location)) = s.key_polls.pop_front()
            {
                AttrResult::Value(Utf16Range {
                    location,
                    length: 0,
                })
            } else {
                s.nodes
                    .get(element)
                    .map_or(AttrResult::Error, |n| n.selection.clone())
            };
            if let Some(hook) = s.after_range_read.take() {
                hook(&mut s);
            }
            range
        }

        fn selected_text(&self, element: &u64) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(Call::SelectedText);
            if let Some(selected) = &s.selected {
                return selected.clone();
            }
            let node = &s.nodes[element];
            let (AttrResult::Value(range), AttrResult::Value(text)) =
                (&node.selection, &node.value)
            else {
                return AttrResult::Missing;
            };
            let selected = &text[selected_bytes(text, *range, s.collapse_blank_line)];
            let selected = if s.collapse_blank_line {
                selected.replace("\n\n", "\n")
            } else {
                selected.to_owned()
            };
            if let Some(hook) = s.after_selected_read.take() {
                hook(&mut s);
            }
            AttrResult::Value(selected)
        }

        fn string_for_range(&self, element: &u64, range: Utf16Range) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(Call::StringForRange);
            if let Some(raw) = &s.range_text {
                return raw.clone();
            }
            let AttrResult::Value(text) = &s.nodes[element].value else {
                return AttrResult::Missing;
            };
            let raw = if s.collapse_blank_line {
                text.replace("\n\n", "\n")
            } else {
                text.clone()
            };
            match offsets::cf_range_to_bytes(&raw, range.location, range.length) {
                Ok(bytes) => AttrResult::Value(raw[bytes].into()),
                Err(offsets::OffsetError::OutOfBounds) => AttrResult::Missing,
                Err(_) => AttrResult::Error,
            }
        }

        fn bounds_for_range(
            &self,
            element: &u64,
            range: Utf16Range,
        ) -> AttrResult<gram_core::platform::ScreenRect> {
            let state = self.state();
            let AttrResult::Value(text) = &state.nodes[element].value else {
                return AttrResult::Missing;
            };
            if state.missing_bounds {
                return AttrResult::Missing;
            }
            let byte = selected_bytes(text, range, state.collapse_blank_line).start;
            let mut line = text[..byte].matches(super::LINE_BREAKS).count();
            if state.dom_break.is_some_and(|at| range.location >= at) {
                line += 2;
            }
            let wrap = state.wrap.is_some_and(|at| range.location >= at);
            AttrResult::Value(gram_core::platform::ScreenRect {
                x: 0.,
                y: line as f64 * 20. + if wrap { 18. } else { 0. },
                width: 10.,
                height: 20.,
            })
        }

        fn set_selected_text_range(&self, element: &u64, range: Utf16Range) -> AttrResult<()> {
            let mut s = self.state();
            let call_idx = s.set_range_calls;
            s.set_range_calls += 1;
            s.calls.push(Call::SetSelectedTextRange(range));
            if let Some(res) = s.set_range_result.clone() {
                return res;
            }
            if !s.ignore_set_range {
                s.backward = false;
                if let Some(node) = s.nodes.get_mut(element) {
                    node.selection = AttrResult::Value(range);
                } else {
                    return AttrResult::Error;
                }
            }
            if let Some((target_idx, _)) = &s.on_after_set_range
                && *target_idx == call_idx
            {
                let (_, hook) = s.on_after_set_range.take().unwrap();
                hook(&mut s);
            }
            AttrResult::Value(())
        }

        fn set_selected_text(&self, element: &u64, text: &str) -> AttrResult<()> {
            let mut s = self.state();
            let call_idx = s.selected_text_calls;
            s.selected_text_calls += 1;
            s.calls.push(Call::SetSelectedText(text.to_owned()));

            let mut ret = AttrResult::Value(());
            let mut apply_mutation = true;
            if let Some((idx, ref res, mutate_anyway)) = s.fail_selected_text_at
                && idx == call_idx
            {
                ret = res.clone();
                apply_mutation = mutate_anyway;
            }

            if apply_mutation {
                let Some(node) = s.nodes.get_mut(element) else {
                    return AttrResult::Error;
                };
                let (AttrResult::Value(current), AttrResult::Value(sel)) =
                    (&node.value, &node.selection)
                else {
                    return AttrResult::Error;
                };
                let Ok(bytes) = offsets::cf_range_to_bytes(current, sel.location, sel.length)
                else {
                    return AttrResult::Error;
                };
                let mut next = current.clone();
                next.replace_range(bytes, text);
                let new_loc = sel.location + offsets::utf16_len(text) as isize;
                node.value = AttrResult::Value(next);
                node.selection = AttrResult::Value(Utf16Range {
                    location: new_loc,
                    length: 0,
                });
            }

            if let Some((target_idx, _)) = &s.on_after_selected_text
                && *target_idx == call_idx
            {
                let (_, hook) = s.on_after_selected_text.take().unwrap();
                hook(&mut s);
            }
            ret
        }

        fn set_value_string(&self, element: &u64, text: &str) -> AttrResult<()> {
            let mut s = self.state();
            if let Some(hook) = s.on_before_set_value.take() {
                hook(&mut s);
            }
            s.calls.push(Call::SetValueString(text.to_owned()));
            if let Some((res, override_val)) = s.set_value_result.take() {
                if let Some(new_val) = override_val
                    && let Some(node) = s.nodes.get_mut(element)
                {
                    node.value = AttrResult::Value(new_val);
                    node.selection = AttrResult::Value(Utf16Range {
                        location: 0,
                        length: 0,
                    });
                }
                if let Some(hook) = s.on_after_set_value.take() {
                    hook(&mut s);
                }
                return res;
            }
            if let Some(node) = s.nodes.get_mut(element) {
                node.value = AttrResult::Value(text.to_owned());
                node.selection = AttrResult::Value(Utf16Range {
                    location: 0,
                    length: 0,
                });
            } else {
                return AttrResult::Error;
            }
            if let Some(hook) = s.on_after_set_value.take() {
                hook(&mut s);
            }
            AttrResult::Value(())
        }

        fn post_editor_key(
            &self,
            pid: i32,
            element: &u64,
            key: EditorKey<'_>,
        ) -> PlatformResult<()> {
            let mut state = self.state();
            assert_eq!(pid, 4242);
            assert_eq!(state.focused, AttrResult::Value(*element));
            let inserted = match key {
                EditorKey::ShiftRight | EditorKey::ShiftLeft | EditorKey::ShiftOptionUp => {
                    use unicode_segmentation::UnicodeSegmentation;
                    if state.ignore_extend {
                        return Ok(());
                    }
                    state.backward = key != EditorKey::ShiftRight;
                    let collapse = state.collapse_blank_line;
                    let node = state.nodes.get_mut(element).unwrap();
                    let (AttrResult::Value(text), AttrResult::Value(range)) =
                        (&node.value, &mut node.selection)
                    else {
                        unreachable!()
                    };
                    let bytes = selected_bytes(text, *range, collapse);
                    if key == EditorKey::ShiftRight {
                        let next = text[bytes.end..].graphemes(true).next().unwrap();
                        range.length += offsets::utf16_len(next) as isize;
                        return Ok(());
                    }
                    let before = &text[..bytes.start];
                    let selected = if key == EditorKey::ShiftLeft {
                        before.graphemes(true).next_back().unwrap()
                    } else {
                        before.rsplit(super::LINE_BREAKS).next().unwrap()
                    };
                    let units = offsets::utf16_len(selected) as isize;
                    range.location -= units;
                    range.length += units;
                    return Ok(());
                }
                EditorKey::Paste(owner) => {
                    if state.reject_paste {
                        return Err(PlatformError::Unavailable);
                    }
                    assert_eq!(owner, state.owner);
                    state.pastes += 1;
                    String::from_utf8(state.board[0][0].1.clone()).unwrap()
                }
                EditorKey::Backspace => String::new(),
                EditorKey::Text(units) => {
                    assert!(!units.is_empty() && units.len() <= super::MAX_KEY_UNITS);
                    let text = String::from_utf16(units).expect("must not split a surrogate pair");
                    assert!(!text.contains(super::LINE_BREAKS));
                    text
                }
            };
            state.keys.push(inserted.clone());
            // An AX range starting at the shared offset can reach back into
            // the preceding block even with the right AXSelectedText.
            if !state.backward
                && let AttrResult::Value(range) = state.nodes[element].selection
                && state.dom_break == Some(range.location)
            {
                state.dom_break = None;
            }
            let collapse = state.collapse_blank_line;
            let node = state.nodes.get_mut(element).unwrap();
            let AttrResult::Value(selection) = node.selection else {
                panic!("a key requires a confirmed selection or caret");
            };
            assert!(key != EditorKey::Backspace || selection.length != 0);
            let AttrResult::Value(current) = &mut node.value else {
                panic!("a key requires readable text");
            };
            let bytes = selected_bytes(current, selection, collapse);
            let end = bytes.start + inserted.len();
            current.replace_range(bytes, &inserted);
            let mut location = offsets::utf16_len(&current[..end]);
            if collapse {
                location -= current[..end].matches("\n\n").count();
            }
            node.selection = AttrResult::Value(Utf16Range {
                location: location as isize,
                length: 0,
            });
            state.key_events += 1;
            if state.key_events == state.hook_key
                && let Some(hook) = state.on_after_key.take()
            {
                hook(&mut state);
            }
            Ok(())
        }
    }

    // A blank line in AXValue can have only one break in the selection coordinate space.
    fn selected_bytes(text: &str, range: Utf16Range, collapse: bool) -> Range<usize> {
        let raw = if collapse {
            text.replace("\n\n", "\n")
        } else {
            text.to_owned()
        };
        offsets::WebOffsets::align(text, &raw)
            .unwrap()
            .selection_bytes(text, range.location, range.length)
            .unwrap()
    }

    fn apply(backend: &FakeBackend, edits: &[Correction]) -> PlatformResult<ReplaceOutcome> {
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        adapter.replace(GuardedReplace {
            field: &field,
            expected: &snapshot,
            guard: ReplaceGuard::Snapshot,
            edits,
        })
    }

    #[test]
    fn web_key_waits_for_both_attributes_and_rejects_unrelated_changes_on_the_first_poll() {
        let selection = Utf16Range {
            location: 0,
            length: 6,
        };
        let caret = Utf16Range {
            location: 7,
            length: 0,
        };
        let other = Utf16Range {
            location: 1,
            length: 0,
        };
        let prefix_end = Utf16Range {
            location: 3,
            length: 0,
        };
        for (text, range, result, polls) in [
            ("working", selection, Ok(()), 2),
            ("workin", caret, Ok(()), 2),
            ("workin", selection, Ok(()), 2),
            ("working", caret, Ok(()), 1),
            ("wor", prefix_end, Ok(()), 2),
            ("wor", other, Err(PlatformError::Changed), 1),
            ("unrelated", selection, Err(PlatformError::Changed), 1),
            ("workin\ng", caret, Err(PlatformError::Changed), 1),
            ("workin", other, Err(PlatformError::Changed), 1),
            ("working", other, Err(PlatformError::Changed), 1),
        ] {
            let backend = FakeBackend::web_editor(text);
            let adapter = MacAdapter::new(backend.clone());
            let (field, _) = focus_and_read(&adapter);
            let target = adapter.target_for(&field).unwrap();
            backend.clear_calls();
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(range);
            // Even a concurrent change would appear to settle if we polled again.
            backend.state().after_range_read = Some(Box::new(move |s| {
                let node = s.nodes.get_mut(&3).unwrap();
                node.value = AttrResult::Value("working".into());
                node.selection = AttrResult::Value(caret);
            }));
            assert_eq!(
                super::check_web_state(
                    &adapter,
                    &target,
                    ("working", caret),
                    Some(super::WebUpdate::Key {
                        before: "workin",
                        selection,
                        inserted: 0.."working".len(),
                        allow_quotes: true,
                        check_layout: false,
                    }),
                    Some(super::WebCaret {
                        byte: "working".len(),
                        mapping: &mut offsets::WebOffsets::default(),
                        paste: None,
                    }),
                )
                .map(|_| ())
                .map_err(|failure| failure.error),
                result,
                "{text} {range:?}"
            );
            assert_eq!(
                backend
                    .calls()
                    .iter()
                    .filter(|c| **c == Call::ValueString)
                    .count(),
                polls
            );
        }
    }

    #[test]
    fn web_selection_can_collapse_at_either_edge_of_the_old_or_requested_selection() {
        for location in [0, 1, 2, 8] {
            let backend = FakeBackend::web_editor("a workin");
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 0,
                length: 1,
            });
            backend.state().on_after_set_range = Some((
                0,
                Box::new(move |s| {
                    let node = s.nodes.get_mut(&3).unwrap();
                    let requested = node.selection.clone();
                    node.selection = AttrResult::Value(Utf16Range {
                        location,
                        length: 0,
                    });
                    s.after_range_read = Some(Box::new(move |s| {
                        s.nodes.get_mut(&3).unwrap().selection = requested;
                    }));
                }),
            ));
            assert_eq!(
                apply(&backend, &[Correction::new(2..8, "working")]),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(backend.state().keys, ["working"]);
        }
    }

    #[test]
    fn web_selection_move_refuses_an_unrelated_range_before_posting() {
        let backend = FakeBackend::web_editor("workin");
        backend.state().on_after_set_range = Some((
            0,
            Box::new(|s| {
                s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                    location: 1,
                    length: 0,
                });
            }),
        ));
        assert_eq!(
            apply(&backend, &[Correction::new(0..6, "working")]),
            Err(PlatformError::Changed)
        );
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn ignored_selection_stops_on_typing_caret_motion_or_guard_changes() {
        let changes: [(Change, PlatformError); 6] = [
            (
                |s| s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("a workin!".into()),
                PlatformError::Changed,
            ),
            (
                |s| {
                    s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                        location: 4,
                        length: 0,
                    })
                },
                PlatformError::Changed,
            ),
            (|s| s.focused = AttrResult::Value(2), PlatformError::Changed),
            (
                |s| s.nodes.get_mut(&3).unwrap().parent = Some(2),
                PlatformError::Changed,
            ),
            (|s| s.trusted = false, PlatformError::AccessDenied),
            (|s| s.secure_input = true, PlatformError::AccessDenied),
        ];
        for (change, error) in changes {
            let backend = FakeBackend::web_editor("a workin");
            backend.state().ignore_set_range = true;
            backend.state().on_after_set_range = Some((
                0,
                Box::new(move |s| {
                    s.calls.clear();
                    s.after_range_read = Some(Box::new(move |s| {
                        // The next poll starts when a retry would otherwise be due.
                        std::thread::sleep(super::SELECTION_BACKOFF[0]);
                        change(s);
                    }));
                }),
            ));
            assert_eq!(
                apply(&backend, &[Correction::new(2..8, "working")]),
                Err(error)
            );
            let s = backend.state();
            assert_eq!(s.set_range_calls, 1);
            assert!(s.keys.is_empty());
            assert!(
                s.calls
                    .iter()
                    .filter(|c| **c == Call::SelectedTextRange)
                    .count()
                    <= 2
            );
        }
    }

    #[test]
    fn ignored_selection_retries_a_collapsed_old_edge_but_never_a_new_edge() {
        for location in [1, 2] {
            let backend = FakeBackend::web_editor("a workin");
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 0,
                length: 1,
            });
            backend.state().on_after_set_range = Some((
                0,
                Box::new(move |s| {
                    s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                        location,
                        length: 0,
                    });
                }),
            ));
            let result = apply(&backend, &[Correction::new(2..8, "working")]);
            if location == 1 {
                assert_eq!(result, Ok(ReplaceOutcome::complete(1)));
                assert_eq!(backend.state().keys, ["working"]);
            } else {
                assert_eq!(result, Err(PlatformError::Changed));
                assert_eq!(backend.state().set_range_calls, 1);
                assert!(backend.state().keys.is_empty());
            }
        }
    }

    #[test]
    fn explicit_refusal_on_retry_stops_without_another_attempt_or_fallback() {
        let backend = FakeBackend::web_editor("a workin");
        backend.state().ignore_set_range = true;
        backend.state().on_after_set_range = Some((
            0,
            Box::new(|s| {
                s.set_range_result = Some(AttrResult::Missing);
            }),
        ));
        assert_eq!(
            apply(&backend, &[Correction::new(2..8, "working")]),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(backend.state().set_range_calls, 2);
        assert!(backend.state().keys.is_empty());
        assert_eq!(backend.text(), "a workin");
    }

    #[test]
    fn slow_selection_read_cannot_authorize_a_retry_past_the_deadline() {
        let backend = FakeBackend::web_editor("a workin");
        backend.state().ignore_set_range = true;
        backend.state().on_after_set_range = Some((
            0,
            Box::new(|s| {
                s.after_range_read = Some(Box::new(|s| {
                    std::thread::sleep(super::SELECTION_BACKOFF[0]);
                    s.after_range_read = Some(Box::new(|_| std::thread::sleep(super::KEY_SETTLE)));
                }));
            }),
        ));
        assert_eq!(
            apply(&backend, &[Correction::new(2..8, "working")]),
            Err(PlatformError::Changed)
        );
        assert_eq!(backend.state().set_range_calls, 1);
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn selected_text_must_agree_even_when_the_range_matches() {
        for backend in [
            FakeBackend::web_editor("teh fox"),
            FakeBackend::new("AXTextArea", "teh fox", Some((0, 0))),
        ] {
            backend.state().selected = Some(AttrResult::Value("eh ".into()));
            assert_eq!(
                apply(&backend, &[Correction::new(0..3, "the")]),
                Err(PlatformError::Changed)
            );
            assert_eq!(backend.text(), "teh fox");
            assert_eq!(backend.state().key_events, 0);
        }
    }

    #[test]
    fn slack_preserves_the_apostrophe_and_posts_mixed_text_in_one_key() {
        let backend = FakeBackend::web_editor("i've gone");
        backend.state().frontmost.as_mut().unwrap().bundle_id =
            Some("com.tinyspeck.slackmacgap".into());
        let edits = [
            Correction::new(0..4, "I've"),
            Correction::new(5..9, "I'm 😀"),
        ];
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(2)));
        assert_eq!(backend.state().keys, ["I", "I'm 😀"]);
        assert_eq!(backend.text(), "I've I'm 😀");
    }

    const WEB_PASSAGE: &str = "Teh peoples jumps evertime their workin were they are staying.\n\ni’ve been thinging about christmas allday";
    const WEB_FIXED: &str = "The people jump every time their working were they are staying.\n\nI’ve been thinking about Christmas all day.";

    #[test]
    fn web_passage_slack_never_retypes_a_smart_apostrophe() {
        let backend = FakeBackend::web_editor(WEB_PASSAGE);
        {
            let mut s = backend.state();
            s.frontmost.as_mut().unwrap().bundle_id = Some("com.tinyspeck.slackmacgap".into());
            s.collapse_blank_line = true;
            s.hook_key = 6;
            s.on_after_key = Some(|s| {
                let AttrResult::Value(text) = &mut s.nodes.get_mut(&3).unwrap().value else {
                    unreachable!()
                };
                *text = text.replace('\'', "’");
            });
        }
        let edits = gram_core::diff_llm_corrections(
            WEB_PASSAGE,
            &WEB_FIXED.replace("I’ve", "I've"),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(9)));
        assert_eq!(backend.state().keys[5], "I");
        assert_eq!(backend.text(), WEB_FIXED);
    }

    #[test]
    fn web_passage_remaps_a_blank_line_before_the_sixth_edit() {
        check_remapped_passage(5);
    }

    #[test]
    fn web_passage_remaps_the_caret_after_the_sixth_edit() {
        check_remapped_passage(6);
    }

    fn unconfirmed_change(reason: ReplaceReason) -> ReplaceOutcome {
        ReplaceOutcome::unconfirmed(0, PlatformError::Changed).with_reason(reason)
    }

    #[test]
    fn web_key_tracks_a_prefix_in_utf16_selection_coordinates() {
        let backend = FakeBackend::web_editor("😀\n\nab");
        backend.state().collapse_blank_line = true;
        // The insertion at byte 7 starts at AX position 4. Position 5 splits the emoji.
        let edit = [Correction::new(7..7, "🐱x")];
        backend.state().key_polls = [("😀\n\na🐱b".into(), 6)].into();
        assert_eq!(apply(&backend, &edit), Ok(ReplaceOutcome::complete(1)));
        assert_eq!(backend.text(), "😀\n\na🐱xb");
        let split = FakeBackend::web_editor("😀\n\nab");
        split.state().collapse_blank_line = true;
        split.state().key_polls = [("😀\n\na🐱b".into(), 5)].into();
        assert_eq!(
            apply(&split, &edit),
            Ok(unconfirmed_change(ReplaceReason::SelectionMismatch))
        );
    }

    #[test]
    fn web_key_rejects_typing_or_an_unrelated_caret_during_partial_insertion() {
        for (text, caret, reason) in [
            ("a everXtime b", 7, ReplaceReason::TextMismatch),
            ("x everytime b", 7, ReplaceReason::TextMismatch),
            ("a everytime c", 7, ReplaceReason::TextMismatch),
            ("a everytime b", 1, ReplaceReason::SelectionMismatch),
        ] {
            let backend = FakeBackend::web_editor("a evertime b");
            // A further poll would see the exact result. Do not retry.
            backend.state().key_polls = [("a time b".into(), 2), (text.into(), caret)].into();
            assert_eq!(
                apply(
                    &backend,
                    &[
                        Correction::new(2..10, "every time"),
                        Correction::new(11..12, "c")
                    ]
                ),
                Ok(unconfirmed_change(reason))
            );
            assert_eq!(backend.state().keys, ["every "]);
            assert!(backend.state().key_polls.is_empty());
        }
    }

    #[test]
    fn web_key_stops_if_the_target_becomes_unsafe_while_settling() {
        for (hook, error) in [
            (
                (|s: &mut FakeState| {
                    s.after_range_read = Some(Box::new(|s| s.focused = AttrResult::Value(2)))
                }) as fn(&mut FakeState),
                PlatformError::Changed,
            ),
            (
                |s| {
                    s.after_range_read =
                        Some(Box::new(|s| s.nodes.get_mut(&3).unwrap().parent = Some(2)))
                },
                PlatformError::Changed,
            ),
            (
                |s| s.after_range_read = Some(Box::new(|s| s.secure_input = true)),
                PlatformError::AccessDenied,
            ),
        ] {
            let backend = FakeBackend::web_editor("evertime");
            backend.state().key_polls = [("everytime".into(), 5)].into();
            backend.state().on_after_key = Some(hook);
            assert_eq!(
                apply(&backend, &[Correction::new(0..8, "every time")]),
                Ok(ReplaceOutcome::unconfirmed(0, error).with_reason(
                    if error == PlatformError::Changed {
                        ReplaceReason::FocusLost
                    } else {
                        ReplaceReason::AccessDenied
                    }
                ))
            );
            assert_eq!(backend.state().keys, ["every "]);
        }
    }

    #[test]
    fn web_key_accepts_only_an_exact_result_when_an_ax_read_crosses_the_deadline() {
        for partial in [false, true] {
            let backend = FakeBackend::web_editor("evertime");
            let expected = if partial {
                // A second poll would see the complete text, but would start too late.
                backend.state().key_polls = [("everytime".into(), 5)].into();
                unconfirmed_change(ReplaceReason::KeyTimeout)
            } else {
                ReplaceOutcome::complete(1)
            };
            backend.state().on_after_key = Some(|s| {
                s.after_range_read = Some(Box::new(|_| std::thread::sleep(super::KEY_SETTLE)));
            });
            assert_eq!(
                apply(&backend, &[Correction::new(0..8, "every time")]),
                Ok(expected)
            );
            assert_eq!(backend.state().keys, ["every "]);
        }
    }

    #[test]
    fn web_key_times_out_without_confirming_a_partial_insertion() {
        let backend = FakeBackend::web_editor("evertime now");
        backend.state().on_after_key = Some(|s| {
            let node = s.nodes.get_mut(&3).unwrap();
            node.value = AttrResult::Value("everytime now".into());
            node.selection = AttrResult::Value(Utf16Range {
                location: 5,
                length: 0,
            });
            s.calls.clear();
        });
        assert_eq!(
            apply(
                &backend,
                &[
                    Correction::new(0..8, "every time"),
                    Correction::new(9..12, "then")
                ]
            ),
            Ok(unconfirmed_change(ReplaceReason::KeyTimeout))
        );
        assert_eq!(backend.state().keys, ["every "]);
        assert!(
            backend
                .calls()
                .iter()
                .filter(|c| **c == Call::ValueString)
                .count()
                > 1
        );
    }

    #[test]
    fn chrome_retries_the_ignored_seventh_selection_and_undo_restores_all_nine() {
        let backend = FakeBackend::web_editor(WEB_PASSAGE);
        {
            let mut s = backend.state();
            s.hook_key = 6;
            s.on_after_key = Some(|s| {
                assert_eq!(s.keys[5], "I");
                s.ignore_set_range = true;
            });
            s.on_after_set_range = Some((
                6,
                Box::new(|s| {
                    let node = &s.nodes[&3];
                    let AttrResult::Value(text) = &node.value else {
                        unreachable!()
                    };
                    let caret = word(text, "I’ve").start + 1;
                    assert_eq!(
                        node.selection,
                        AttrResult::Value(Utf16Range {
                            location: offsets::utf16_len(&text[..caret]) as isize,
                            length: 0,
                        })
                    );
                    let g = word(text, "thinging").start + 4;
                    assert_eq!(
                        s.calls.last(),
                        Some(&Call::SetSelectedTextRange(Utf16Range {
                            location: offsets::utf16_len(&text[..g]) as isize,
                            length: 1,
                        }))
                    );
                    s.ignore_set_range = false;
                }),
            ));
        }
        check_web_passage(&backend, 0);
        let writes = backend.write_calls();
        assert_eq!(writes[6], writes[7]);
        assert_eq!(backend.state().key_events, 18);
    }

    #[test]
    fn paragraph_start_selection_preserves_the_dom_break_and_exact_undo() {
        for (separator, collapse) in [
            ("", false),
            (" ", false),
            ("\n", false),
            ("\n\n", true),
            ("\u{2029}", false),
        ] {
            let prefix = format!("😀 Done.{separator}");
            let at = offsets::utf16_len(&prefix) as isize - isize::from(collapse);
            for (from, to) in [
                ("i’ve", "I’ve"),
                ("i’ve", " I've"),
                ("i’ve", " I’ve"),
                ("teh", "The"),
                ("é", "😀"),
            ] {
                let text = format!("{prefix}{from} today");
                let backend = FakeBackend::web_editor(&text);
                backend.state().collapse_blank_line = collapse;
                backend.state().dom_break = Some(at);
                let adapter = MacAdapter::new(backend.clone());
                let (field, snapshot) = focus_and_read(&adapter);
                let replace = |expected: &TextSnapshot, guard, old: &str, new: &str| {
                    adapter.replace(GuardedReplace {
                        field: &field,
                        expected,
                        guard,
                        edits: &[Correction::new(prefix.len()..prefix.len() + old.len(), new)],
                    })
                };
                assert_eq!(
                    replace(&snapshot, ReplaceGuard::Snapshot, from, to),
                    Ok(ReplaceOutcome::complete(1))
                );
                let after = adapter.read(&field).unwrap();
                assert_eq!(after.text, format!("{prefix}{to} today"));
                assert_eq!(backend.state().dom_break, Some(at), "{text}");
                assert_eq!(
                    replace(&after, ReplaceGuard::TextOnly, to, from),
                    Ok(ReplaceOutcome::complete(1))
                );
                assert!(adapter.read(&field).unwrap() == snapshot);
                assert_eq!(backend.state().dom_break, Some(at));
            }
        }
    }

    #[test]
    fn hidden_break_refuses_a_bare_insertion_or_its_inverse() {
        for edit in [Correction::new(5..5, " "), Correction::new(5..6, "")] {
            let backend = FakeBackend::web_editor("Done.i’ve left");
            backend.state().dom_break = Some(5);
            assert_eq!(apply(&backend, &[edit]), Err(PlatformError::Unsupported));
            assert!(backend.write_calls().is_empty());
            assert!(backend.state().keys.is_empty());
        }
    }

    #[test]
    fn long_paragraph_selection_must_reach_the_exact_start() {
        let line = "An entire paragraph that needs rewriting.";
        let text = format!("First.\n\n{line}");
        check_web_end_caret(
            &text,
            "First.\n\nShort.",
            Correction::new(8..text.len(), "Short."),
            Correction::new(8..14, line),
        );
    }

    fn rewrite_tail(backend: FakeBackend, prefix: &str, from: &str, to: &str) {
        let adapter = MacAdapter::new(backend);
        let (field, snapshot) = focus_and_read(&adapter);
        let replace = |expected: &TextSnapshot, guard, old: &str, new: &str| {
            adapter.replace(GuardedReplace {
                field: &field,
                expected,
                guard,
                edits: &[Correction::new(prefix.len()..prefix.len() + old.len(), new)],
            })
        };
        assert_eq!(
            replace(&snapshot, ReplaceGuard::Snapshot, from, to),
            Ok(ReplaceOutcome::complete(1))
        );
        let after = adapter.read(&field).unwrap();
        assert_eq!(after.text, format!("{prefix}{to}"));
        assert_eq!(
            replace(&after, ReplaceGuard::TextOnly, to, from),
            Ok(ReplaceOutcome::complete(1))
        );
        assert!(adapter.read(&field).unwrap() == snapshot);
    }

    #[test]
    fn boundary_rewrite_joins_and_splits_an_exact_multiline_selection() {
        let prefix = "Intro.\n\n";
        for collapse in [false, true] {
            for (from, to) in [
                ("Second.\n\nThird.", "Two and three!"),
                ("Short.", "Part 1.\n\nPart 2!"),
                (
                    "😀 Longer paragraph for selection.\n\nAnother long paragraph here.",
                    "Joined!",
                ),
            ] {
                let backend = FakeBackend::web_editor(&format!("{prefix}{from}"));
                backend.state().collapse_blank_line = collapse;
                rewrite_tail(backend, prefix, from, to);
            }
        }
    }

    #[test]
    fn boundary_rewrite_extends_only_to_the_requested_mid_paragraph_start() {
        let from = "Long sentence that needs rewriting.";
        let to = "Another long sentence after the rewrite!";
        for (prefix, missing, wrap) in [
            ("Intro. ", true, false),
            ("Intro. ", false, true),
            ("Intro.\n\n  ", false, false),
        ] {
            let backend = FakeBackend::web_editor(&format!("{prefix}{from}"));
            backend.state().missing_bounds = missing;
            backend.state().wrap = wrap.then_some(prefix.len() as isize);
            rewrite_tail(backend, prefix, from, to);
        }
    }

    #[test]
    fn boundary_rewrite_undo_can_restore_a_leading_break() {
        for (from, to) in [("\nSecond", "Second"), ("Second", "\nSecond")] {
            let backend = FakeBackend::web_editor(&format!("First.\n{from}"));
            rewrite_tail(backend, "First.\n", from, to);
        }
    }

    #[test]
    fn leading_whitespace_around_a_break_survives_rewrite_and_undo() {
        for suffix in ["", "\n\nThird"] {
            for (from, to) in [(" \nSecond", "Second"), ("Second", " \nSecond")] {
                check_web_end_caret(
                    &format!("First.\n{from}{suffix}"),
                    &format!("First.\n{to}{suffix}"),
                    Correction::new(7..7 + from.len(), to),
                    Correction::new(7..7 + to.len(), from),
                );
            }
        }
    }

    #[test]
    fn leading_whitespace_longer_than_a_text_key_survives_paste() {
        let padded = format!("{}Second", " ".repeat(super::MAX_KEY_UNITS + 1));
        rewrite_tail(
            FakeBackend::web_editor("First.\nSecond"),
            "First.\n",
            "Second",
            &padded,
        );
    }

    #[test]
    fn leading_whitespace_before_a_break_keeps_the_layout_check_pending() {
        let backend = FakeBackend::web_editor("Done.Second");
        backend.state().dom_break = Some(5);
        backend.state().on_after_key = Some(|s| s.dom_break = None);
        assert_eq!(
            apply(&backend, &[Correction::new(5..11, " \nSecond")]),
            Ok(unconfirmed_change(ReplaceReason::AmbiguousBoundary))
        );
        assert_eq!(backend.state().keys, [" \nSecond"]);
    }

    #[test]
    fn leading_whitespace_checks_layout_with_an_unchanged_word_on_the_right() {
        let backend = FakeBackend::web_editor("Done.   Second");
        backend.state().dom_break = Some(5);
        backend.state().on_after_key = Some(|s| s.dom_break = None);
        assert_eq!(
            apply(&backend, &[Correction::new(5..8, " ")]),
            Ok(unconfirmed_change(ReplaceReason::AmbiguousBoundary))
        );
        assert_eq!(backend.state().keys, [" "]);
    }

    #[test]
    fn leading_whitespace_cannot_erase_the_only_glyph_at_a_measured_boundary() {
        for suffix in ["", "\nThird"] {
            let backend = FakeBackend::web_editor(&format!("Done.Second{suffix}"));
            backend.state().dom_break = Some(5);
            assert_eq!(
                apply(&backend, &[Correction::new(5..11, " ")]),
                Err(PlatformError::Unsupported)
            );
            assert!(backend.write_calls().is_empty());
            assert!(backend.state().keys.is_empty());
        }
    }

    #[test]
    fn final_break_measures_the_unchanged_word_after_it() {
        let backend = FakeBackend::web_editor("Done.Second word");
        backend.state().dom_break = Some(5);
        backend.state().on_after_key = Some(|s| s.dom_break = None);
        assert_eq!(
            apply(&backend, &[Correction::new(5..11, "\n")]),
            Ok(unconfirmed_change(ReplaceReason::AmbiguousBoundary))
        );
        assert_eq!(backend.state().keys, ["\n"]);
    }

    #[test]
    fn overlapping_line_boxes_still_require_a_backward_selection() {
        let backend = FakeBackend::web_editor("Done.i’ve left");
        backend.state().wrap = Some(5);
        backend.state().ignore_extend = true;
        assert_eq!(
            apply(&backend, &[Correction::new(5..6, "I")]),
            Err(PlatformError::Changed)
        );
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn leading_break_does_not_disable_the_paste_layout_check() {
        let backend = FakeBackend::web_editor("Done.Second");
        backend.state().dom_break = Some(5);
        backend.state().on_after_key = Some(|s| s.dom_break = None);
        assert_eq!(
            apply(&backend, &[Correction::new(5..11, "\nSecond")]),
            Ok(unconfirmed_change(ReplaceReason::AmbiguousBoundary))
        );
        assert_eq!(backend.state().keys, ["\nSecond"]);
    }

    #[test]
    fn lost_blank_line_stops_even_when_text_and_caret_match() {
        let backend = FakeBackend::web_editor("Done.i’ve left");
        backend.state().dom_break = Some(5);
        backend.state().on_after_key = Some(|s| {
            s.after_range_read = Some(Box::new(|s| {
                s.on_initial_value_read = Some(Box::new(|s| s.dom_break = None));
            }));
        });
        let edits = [Correction::new(5..6, "I"), Correction::new(12..16, "gone")];
        assert_eq!(
            apply(&backend, &edits),
            Ok(unconfirmed_change(ReplaceReason::AmbiguousBoundary))
        );
        assert_eq!(backend.state().keys, ["I"]);
    }

    #[test]
    fn ignored_backward_selection_never_retries_with_a_direct_range() {
        let backend = FakeBackend::web_editor("Done.\n\ni’ve left");
        backend.state().ignore_extend = true;
        assert_eq!(
            apply(&backend, &[Correction::new(7..8, "I")]),
            Err(PlatformError::Changed)
        );
        assert_eq!(backend.state().set_range_calls, 1);
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn firefox_web_passage_settles_on_edit_four_and_undo_restores_all_nine() {
        let backend = FakeBackend::web_editor(WEB_PASSAGE);
        {
            let mut s = backend.state();
            s.frontmost.as_mut().unwrap().bundle_id = Some("org.mozilla.firefox".into());
            s.hook_key = 4;
            // Gram selects "ever" and posts "every " before the untouched "time".
            let before = WEB_PASSAGE.replace("Teh peoples jumps", "The people jump");
            let start = word(&before, "evertime").start as isize;
            s.key_polls = [
                ("ever", 4),
                ("", 0),
                ("ever", 5),
                ("every", 5),
                ("every ", 5),
            ]
            .into_iter()
            .map(|(prefix, caret)| (before.replacen("ever", prefix, 1), start + caret))
            .collect();
        }
        check_web_passage(&backend, 0);
        assert!(backend.state().key_polls.is_empty());
        assert_eq!(backend.state().keys[3], "every ");
    }

    fn check_remapped_passage(change_at: usize) {
        let backend = FakeBackend::web_editor(WEB_PASSAGE);
        {
            let mut s = backend.state();
            s.hook_key = change_at;
            // The editor rebuilds the paragraph nodes. AXValue keeps both newlines.
            s.on_after_key = Some(|s| {
                s.collapse_blank_line = true;
                if s.key_events == 6 {
                    let AttrResult::Value(caret) = &mut s.nodes.get_mut(&3).unwrap().selection
                    else {
                        unreachable!()
                    };
                    caret.location -= 1;
                }
            });
        }
        check_web_passage(&backend, 1);
    }

    fn check_web_passage(backend: &FakeBackend, gaps: isize) {
        check_passage(backend, gaps, WEB_PASSAGE, WEB_FIXED);
    }

    fn check_passage(backend: &FakeBackend, gaps: isize, original: &str, updated: &str) {
        let pairs = [
            ("Teh", "The"),
            ("peoples", "people"),
            ("jumps", "jump"),
            ("evertime", "every time"),
            ("workin", "working"),
            ("i’ve", "I’ve"),
            ("thinging", "thinking"),
            ("christmas", "Christmas"),
            ("allday", "all day."),
        ];
        let edits = pairs.map(|(from, to)| Correction::new(word(original, from), to));
        let undo = pairs.map(|(from, to)| Correction::new(word(updated, to), from));

        {
            let mut s = backend.state();
            s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: offsets::utf16_len(original) as isize,
                length: 0,
            });
        }
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::complete(9))
        );
        let fixed = adapter.read(&field).unwrap();
        assert_eq!(fixed.text, updated);

        assert_eq!(
            backend.selection().unwrap().location,
            offsets::utf16_len(updated) as isize - gaps
        );
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &fixed,
                guard: ReplaceGuard::TextOnly,
                edits: &undo,
            }),
            Ok(ReplaceOutcome::complete(9))
        );
        assert_eq!(backend.text(), original);
        assert_eq!(
            backend.selection().unwrap().location,
            offsets::utf16_len(original) as isize - gaps
        );
        assert!(
            backend
                .write_calls()
                .iter()
                .all(|c| matches!(c, Call::SetSelectedTextRange(_)))
        );
    }

    #[test]
    fn web_passage_remaps_between_the_first_two_keys_of_paragraph_two() {
        let text = "The people jump every time their working were they are staying.\n\ni’ve been thinging about Christmas all day.";
        let backend = FakeBackend::web_editor(text);
        // A one-unit move is valid only when AXStringForRange proves it.
        // Without a changed map, the same move is a user moving the caret.
        fn after_key(s: &mut FakeState, remap: bool) {
            s.after_range_read = Some(Box::new(move |s| {
                s.on_initial_value_read = Some(Box::new(move |s| {
                    s.collapse_blank_line = remap;
                    let AttrResult::Value(caret) = &mut s.nodes.get_mut(&3).unwrap().selection
                    else {
                        unreachable!()
                    };
                    caret.location -= 1;
                }));
            }));
        }
        // Exercise the remap between edits, outside any layout-settle poll.
        backend.state().missing_bounds = true;
        backend.state().on_after_key = Some(|s| after_key(s, true));
        let edits = [
            Correction::new(word(text, "i’ve"), "I’ve"),
            Correction::new(word(text, "thinging"), "thinking"),
        ];
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(2)));
        assert_eq!(backend.text(), WEB_FIXED);
        assert_eq!(backend.state().keys, ["I", "k"]);
        let moved = FakeBackend::web_editor(text);
        moved.state().missing_bounds = true;
        moved.state().on_after_key = Some(|s| after_key(s, false));
        assert_eq!(
            apply(&moved, &edits),
            Ok(ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Changed),
                unconfirmed: false,
                reason: Some(ReplaceReason::SelectionMismatch),
                normalized: None,
                continuation: FixContinuation::TextOnly,
            })
        );
        assert_eq!(moved.state().keys, ["I"]);
    }

    #[test]
    fn gmail_signature_retry_from_the_blank_line_survives_ignored_endpoints() {
        let text = "😀 We worked allday\n\n-- \nTeam";
        let backend = FakeBackend::web_editor(text);
        let end = offsets::utf16_len("😀 We worked allday") as isize;
        let blank = Utf16Range {
            location: end + 1,
            length: 0,
        };
        // The editor ignores AX requests ending just before the blank line.
        {
            let mut s = backend.state();
            s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(blank);
            s.on_after_set_range = Some((
                0,
                Box::new(move |s| {
                    let node = s.nodes.get_mut(&3).unwrap();
                    let AttrResult::Value(range) = node.selection else {
                        unreachable!()
                    };
                    if range.location + range.length == end {
                        node.selection = AttrResult::Value(blank);
                        s.ignore_set_range = true;
                    }
                }),
            ));
        }
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let result = adapter.replace_for_flow(
            GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(word(text, "allday"), "all day.")],
            },
            gram_core::logline::Flow::Fix,
        );
        assert_eq!(result, Ok(ReplaceOutcome::complete(1)));
        assert_eq!(backend.text(), text.replace("allday", "all day."));
        assert_eq!(backend.state().keys, [" day."]);
        assert_eq!(backend.selection().unwrap().location, blank.location + 2);
    }

    #[test]
    fn short_paragraph_end_counts_graphemes_after_an_omitted_break() {
        let text = "Before\n\nAfter 😀e\u{301}\nSignature";
        let backend = FakeBackend::web_editor(text);
        backend.state().collapse_blank_line = true;
        let edits = [Correction::new(word(text, "😀e\u{301}"), "done")];
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(1)));
        assert_eq!(backend.text(), "Before\n\nAfter done\nSignature");
        assert_eq!(backend.state().keys, ["done"]);
    }

    #[test]
    fn short_paragraph_end_requires_exact_movement_and_selected_text() {
        let text = "I worked allday\n-- \nTeam";
        for ignore in [true, false] {
            let backend = FakeBackend::web_editor(text);
            if ignore {
                backend.state().ignore_extend = true;
            } else {
                backend.state().selected = Some(AttrResult::Value("day\n".into()));
            }
            let edits = [Correction::new(word(text, "allday"), "all day.")];
            assert_eq!(apply(&backend, &edits), Err(PlatformError::Changed));
            assert_eq!(backend.text(), text);
            assert!(backend.state().keys.is_empty());
            assert_eq!(backend.state().set_range_calls, 1);
        }
    }

    #[test]
    fn gmail_trailing_word_preserves_the_signature_on_fix_and_undo() {
        let original = format!("{WEB_PASSAGE}\n-- \nTeam");
        let fixed = format!("{WEB_FIXED}\n-- \nTeam");
        let backend = FakeBackend::web_editor(&original);
        check_passage(&backend, 0, &original, &fixed);
    }

    #[test]
    fn long_paste_still_retries_a_collapsed_range_before_the_signature() {
        let original = "We worked allday\n-- \nTeam";
        let backend = FakeBackend::web_editor(original);
        backend.state().on_after_set_range = Some((
            0,
            Box::new(|s| {
                let node = s.nodes.get_mut(&3).unwrap();
                let AttrResult::Value(range) = &mut node.selection else {
                    unreachable!()
                };
                range.location += range.length;
                range.length = 0;
            }),
        ));
        let replacement = "throughout the entire day.";
        let edits = [Correction::new(word(original, "allday"), replacement)];
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(1)));
        assert_eq!(backend.text(), original.replace("allday", replacement));
        assert_eq!(backend.state().pastes, 1);
    }

    #[test]
    fn transient_web_value_and_range_map_must_settle_to_the_snapshot() {
        for temporary_value in [true, false] {
            let backend = FakeBackend::web_editor("teh\nfox");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            if temporary_value {
                let mut s = backend.state();
                let saved = s.nodes[&3].value.clone();
                s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("tehfox".into());
                s.on_initial_value_read = Some(Box::new(move |s| {
                    s.nodes.get_mut(&3).unwrap().value = saved
                }));
            } else {
                let mut s = backend.state();
                s.range_text = Some(AttrResult::Value("teh\nfo".into()));
                s.after_range_read = Some(Box::new(|s| {
                    s.on_initial_value_read = Some(Box::new(|s| s.range_text = None));
                }));
            }
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &[Correction::new(0..3, "the")]
                }),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(backend.text(), "the\nfox");
            assert_eq!(backend.state().key_events, 1);
        }
    }

    #[test]
    fn web_preflight_rechecks_transient_selection_but_refuses_typing() {
        for typing in [false, true] {
            let backend = FakeBackend::web_editor("teh");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 0,
                length: 3,
            });
            backend.state().after_range_read = Some(Box::new(move |s| {
                let node = s.nodes.get_mut(&3).unwrap();
                node.selection = AttrResult::Value(Utf16Range {
                    location: 3,
                    length: 0,
                });
                if typing {
                    node.value = AttrResult::Value("teh!".into());
                }
            }));
            let result = adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(0..3, "the")],
            });
            if typing {
                assert_eq!(result, Err(PlatformError::Changed));
                assert!(backend.write_calls().is_empty());
            } else {
                assert_eq!(result, Ok(ReplaceOutcome::complete(1)));
            }
        }
    }

    #[test]
    fn preflight_accepts_a_new_caret_only_without_a_selection() {
        for selected in [true, false] {
            let backend = FakeBackend::web_editor("teh fox");
            if selected {
                backend.state().nodes.get_mut(&3).unwrap().selection =
                    AttrResult::Value(Utf16Range {
                        location: 0,
                        length: 3,
                    });
            }
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            backend.state().after_range_read = Some(Box::new(|s| {
                s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                    location: 7,
                    length: 0,
                });
            }));
            let result = adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(0..3, "the")],
            });
            if selected {
                assert_eq!(result, Err(PlatformError::Changed));
                assert!(backend.write_calls().is_empty());
            } else {
                assert_eq!(result, Ok(ReplaceOutcome::complete(1)));
                assert_eq!(backend.selection().unwrap().location, 7);
            }
        }
    }

    #[test]
    fn refused_web_edit_restores_the_caret_from_the_last_preflight() {
        let backend = FakeBackend::web_editor("teh fox");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let caret = Utf16Range {
            location: 7,
            length: 0,
        };
        backend.state().after_range_read = Some(Box::new(move |s| {
            s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(caret);
        }));
        backend.state().selected = Some(AttrResult::Missing);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(0..3, "the")],
            }),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(backend.selection(), Some(caret));
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn paragraph_caret_can_precede_the_pasted_value() {
        for (before, requested, actual, caret, omit_break) in [
            (
                "One. Two.",
                "First.\nSecond.",
                "First.\n\nSecond.",
                15,
                false,
            ),
            (
                "This is a longer draft.",
                "First.\n\nSecond.",
                "First.\nSecond.",
                14,
                false,
            ),
            (
                "This is a longer draft.",
                "First.\n\nSecond.",
                "First.\n\nSecond.",
                14,
                true,
            ),
        ] {
            let backend = FakeBackend::web_editor(before);
            backend.state().collapse_blank_line = omit_break;
            backend.state().key_polls = [(before.into(), caret)].into();
            if !omit_break {
                backend.state().on_after_key = Some(if caret == 15 {
                    |s| set_paragraphs(s, "First.\n\nSecond.")
                } else {
                    |s| set_paragraphs(s, "First.\nSecond.")
                });
            }
            fn set_paragraphs(s: &mut FakeState, text: &str) {
                let node = s.nodes.get_mut(&3).unwrap();
                node.value = AttrResult::Value(text.into());
                node.selection = AttrResult::Value(Utf16Range {
                    location: offsets::utf16_len(text) as isize,
                    length: 0,
                });
            }
            let edits = [Correction::new(0..before.len(), requested)];
            let result = apply(&backend, &edits).unwrap();
            assert!(result.is_complete(1), "{result:?}");
            assert_eq!(
                result.normalized.as_deref().unwrap_or(&edits)[0].replacement,
                actual
            );
            assert_eq!(backend.state().pastes, 1);
        }
    }

    #[test]
    fn paragraph_caret_outside_the_possible_end_stops_the_paste() {
        for caret in [12, 16] {
            let before = "This is a longer draft.";
            let backend = FakeBackend::web_editor(before);
            backend.state().key_polls = [(before.into(), caret)].into();
            assert_eq!(
                apply(
                    &backend,
                    &[Correction::new(0..before.len(), "First.\nSecond.")]
                ),
                Ok(unconfirmed_change(ReplaceReason::SelectionMismatch))
            );
            assert_eq!(backend.state().pastes, 1);
        }
    }

    #[test]
    fn paragraph_normalization_cannot_expand_a_mixed_break() {
        for end in ["\r", "\u{2028}", "\rnext"] {
            let requested = format!("one\n{end}");
            let actual = format!("one\n\n{end}");
            assert!(!super::normalized_insert(
                &requested,
                &actual,
                0..requested.len(),
                true
            ));
        }
    }

    #[test]
    fn normalized_paragraphs_shift_following_edits_and_saved_selection() {
        for (requested, actual) in [("one\ntwo", "one\n\ntwo"), ("one\n\ntwo", "one\ntwo")] {
            let backend = FakeBackend::web_editor("draft fox");
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 9,
                length: 0,
            });
            backend.state().on_after_key = Some(if actual.contains("\n\n") {
                |s| set_normalized(s, "one\n\ntwo")
            } else {
                |s| set_normalized(s, "one\ntwo")
            });
            fn set_normalized(s: &mut FakeState, text: &str) {
                let node = s.nodes.get_mut(&3).unwrap();
                node.value = AttrResult::Value(format!("{text} fox"));
                node.selection = AttrResult::Value(Utf16Range {
                    location: text.len() as isize,
                    length: 0,
                });
            }
            let edits = [
                Correction::new(0..5, requested),
                Correction::new(6..9, "dog"),
            ];
            let result = apply(&backend, &edits).unwrap();
            assert!(result.is_complete(2));
            assert_eq!(
                result.normalized.unwrap(),
                [Correction::new(0..5, actual), edits[1].clone()]
            );
            assert_eq!(backend.text(), format!("{actual} dog"));
            assert_eq!(
                backend.selection().unwrap().location,
                actual.len() as isize + 4
            );
        }
        for other in ["onetwo", "one\n\n\ntwo", "one\ntoo", "one\ntwo\n"] {
            assert!(!super::normalized_insert("one\n\ntwo", other, 0..8, true));
        }
    }

    #[test]
    fn confluence_joins_and_restores_both_paragraphs_in_one_edit_each() {
        let original = "Paragraph 1\n\nParagraph 2";
        let concise = "Sentence 1. Sentence 2.";
        let backend = FakeBackend::web_editor(original);
        rewrite_tail(backend.clone(), "", original, concise);
        assert_eq!(backend.state().keys, [concise, original]);
        assert_eq!(backend.state().pastes, 2);
    }

    #[test]
    fn rewrite_and_undo_keep_a_trailing_empty_paragraph_when_only_the_range_counts_it() {
        let prefix = "Keep 😀 ";
        let passage = "First.\n\nSecond.";
        let original = format!("{prefix}{passage}\n");
        let raw = passage.replace("\n\n", "\n");
        let selection = |extra| Utf16Range {
            location: offsets::utf16_len(prefix) as isize,
            length: offsets::utf16_len(&raw) as isize + extra,
        };
        for (read, accept) in [(0, 1), (1, 0), (1, 1)] {
            let backend = FakeBackend::web_editor(&original);
            {
                let mut state = backend.state();
                state.collapse_blank_line = true;
                state.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(selection(read));
                state.selected = Some(AttrResult::Value(raw.clone()));
            }
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            let span = snapshot.selection.clone().unwrap();
            backend.state().nodes.get_mut(&3).unwrap().selection =
                AttrResult::Value(selection(accept));
            let replace = |expected: &TextSnapshot, guard, edit| {
                adapter.replace_for_flow(
                    GuardedReplace {
                        field: &field,
                        expected,
                        guard,
                        edits: &[edit],
                    },
                    Flow::Rewrite,
                )
            };
            assert_eq!(
                replace(
                    &snapshot,
                    ReplaceGuard::Snapshot,
                    Correction::new(span.clone(), "Both.")
                ),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(&snapshot.text[span], passage);
            backend.state().selected = None;
            let after = adapter.read(&field).unwrap();
            assert_eq!(after.text, format!("{prefix}Both.\n"));
            let undo = Correction::new(word(&after.text, "Both."), passage);
            backend.state().nodes.get_mut(&3).unwrap().value =
                AttrResult::Value(format!("{}!", after.text));
            assert_eq!(
                replace(&after, ReplaceGuard::TextOnly, undo.clone()),
                Err(WriteFailure::changed(ReplaceReason::TextMismatch))
            );
            assert_eq!(backend.text(), format!("{}!", after.text));
            backend.state().nodes.get_mut(&3).unwrap().value =
                AttrResult::Value(after.text.clone());
            assert_eq!(
                replace(&after, ReplaceGuard::TextOnly, undo),
                Ok(ReplaceOutcome::complete(1))
            );
            assert!(adapter.read(&field).unwrap() == snapshot);
            assert_eq!(backend.state().keys, ["Both.", passage]);
            assert_eq!(backend.state().pastes, 2);
        }
    }

    #[test]
    fn rewrite_with_a_trailing_empty_paragraph_refuses_real_text_and_selection_changes() {
        let original = "First.\nSecond.\n";
        let end = original.len() as isize;
        for (initial, text, start, length, reason) in [
            (
                end,
                "First.\nEdited.\n",
                0,
                end,
                ReplaceReason::TextMismatch,
            ),
            (
                end,
                "First.\nSecond.",
                0,
                end - 1,
                ReplaceReason::TextMismatch,
            ),
            (end, original, 0, end - 1, ReplaceReason::SelectionMismatch),
            (end - 1, original, 0, end, ReplaceReason::SelectionMismatch),
            (end, original, 1, end - 1, ReplaceReason::SelectionMismatch),
        ] {
            let backend = FakeBackend::web_editor(original);
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 0,
                length: initial,
            });
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            {
                let mut state = backend.state();
                let node = state.nodes.get_mut(&3).unwrap();
                node.value = AttrResult::Value(text.into());
                node.selection = AttrResult::Value(Utf16Range {
                    location: start,
                    length,
                });
            }
            assert_eq!(
                adapter.replace_for_flow(
                    GuardedReplace {
                        field: &field,
                        expected: &snapshot,
                        guard: ReplaceGuard::Snapshot,
                        edits: &[Correction::new(
                            snapshot.selection.clone().unwrap(),
                            "Both."
                        )],
                    },
                    Flow::Rewrite,
                ),
                Err(WriteFailure::changed(reason))
            );
            assert_eq!(backend.text(), text);
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().pasteboard_touches, 0);
            assert_eq!(backend.state().key_events, 0);
        }
    }

    #[test]
    fn a_trailing_empty_paragraph_cannot_hide_a_different_selected_passage() {
        let text = "First.\n\nSecond. \n";
        for selected in [
            "First.\nSecond. ",
            "First.\n\nSecond.",
            "First.\n\nEdited. ",
            "",
        ] {
            let backend = FakeBackend::web_editor(text);
            backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                location: 0,
                length: text.len() as isize,
            });
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            backend.state().selected = Some(AttrResult::Value(selected.into()));
            assert_eq!(
                adapter.replace_for_flow(
                    GuardedReplace {
                        field: &field,
                        expected: &snapshot,
                        guard: ReplaceGuard::Snapshot,
                        edits: &[Correction::new(0..text.len(), "Both.")],
                    },
                    Flow::Rewrite,
                ),
                Err(WriteFailure::changed(ReplaceReason::SelectionMismatch))
            );
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().pasteboard_touches, 0);
        }
    }

    #[test]
    fn web_passage_waits_for_exact_signature_break_after_the_last_key() {
        let text = "I’ve been thinking about Christmas allday\n--\nTeam";
        let backend = FakeBackend::web_editor(text);
        backend.state().on_after_key = Some(|s| {
            let node = s.nodes.get_mut(&3).unwrap();
            let settled = node.value.clone();
            node.value =
                AttrResult::Value("I’ve been thinking about Christmas all day.--\nTeam".into());
            s.after_range_read = Some(Box::new(move |s| {
                s.nodes.get_mut(&3).unwrap().value = settled
            }));
        });
        let edits = [Correction::new(word(text, "allday"), "all day.")];
        assert_eq!(apply(&backend, &edits), Ok(ReplaceOutcome::complete(1)));
        assert_eq!(backend.text(), text.replace("allday", "all day."));
        assert_eq!(backend.state().keys, [" day."]);
    }

    #[test]
    fn web_passage_never_confirms_a_permanently_missing_signature_break() {
        let text = "allday\n--\nTeam";
        let backend = FakeBackend::web_editor(text);
        backend.state().on_after_key = Some(|s| {
            s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("all day.--\nTeam".into());
        });
        let edits = [
            Correction::new(0..6, "all day."),
            Correction::new(word(text, "Team"), "Office"),
        ];
        assert_eq!(
            apply(&backend, &edits),
            Ok(unconfirmed_change(ReplaceReason::KeyTimeout))
        );
        assert_eq!(backend.state().keys, [" day."]);
    }

    #[test]
    fn web_passage_refuses_an_insertion_when_the_break_becomes_ambiguous() {
        let backend = FakeBackend::web_editor("teh\n\nfox");
        backend.state().on_after_key = Some(|s| s.collapse_blank_line = true);
        let edits = [Correction::new(0..3, "the"), Correction::new(5..5, "a ")];
        assert_eq!(
            apply(&backend, &edits),
            Ok(ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Unsupported),
                unconfirmed: false,
                reason: Some(ReplaceReason::AmbiguousBoundary),
                normalized: None,
                continuation: FixContinuation::TextOnly,
            })
        );
        assert_eq!(backend.text(), "the\n\nfox");
    }

    #[test]
    fn firefox_refuses_whole_value_when_range_is_unavailable() {
        let backend = FakeBackend::web_editor("teh\n\nfox");
        backend.state().frontmost.as_mut().unwrap().bundle_id = Some("org.mozilla.firefox".into());
        backend.state().nodes.get_mut(&3).unwrap().range_settable = AttrResult::Value(false);
        assert_eq!(
            apply(&backend, &[Correction::new(0..3, "the")]),
            Err(PlatformError::Unsupported)
        );
        assert!(backend.write_calls().is_empty());
    }

    #[test]
    fn web_edits_and_undo_preserve_paragraphs_and_selection() {
        for bundle in [
            "com.google.Chrome",
            "com.apple.Safari",
            "com.tinyspeck.slackmacgap",
            "org.mozilla.firefox",
            "org.mozilla.firefoxdeveloperedition",
            "org.mozilla.nightly",
            "app.zen-browser.zen",
        ] {
            let text = "😀 jumps.\n\ni've been workin";
            let backend = FakeBackend::web_editor(text);
            {
                let mut s = backend.state();
                s.frontmost.as_mut().unwrap().bundle_id = Some(bundle.into());
                s.collapse_blank_line = true;
                let node = s.nodes.get_mut(&3).unwrap();
                node.selected_text_settable = AttrResult::Value(true);
                node.selection = AttrResult::Value(Utf16Range {
                    location: 10,
                    length: 4,
                });
            }
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            assert_eq!(snapshot.selection, Some(word(text, "i've")));
            let edits = [
                Correction::new(word(text, "jumps"), "jump"),
                Correction::new(word(text, "i've"), "I've"),
                Correction::new(word(text, "workin"), "working"),
            ];
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &edits
                }),
                Ok(ReplaceOutcome::complete(3))
            );
            let after = adapter.read(&field).unwrap();
            assert_eq!(after.text, "😀 jump.\n\nI've been working");
            assert_eq!(backend.state().keys, ["jump", "I", "working"]);
            assert_eq!(after.selection, Some(word(&after.text, "I've")));
            let inverse = [
                Correction::new(word(&after.text, "jump"), "jumps"),
                Correction::new(word(&after.text, "I've"), "i've"),
                Correction::new(word(&after.text, "working"), "workin"),
            ];
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &after,
                    guard: ReplaceGuard::TextOnly,
                    edits: &inverse
                }),
                Ok(ReplaceOutcome::complete(3))
            );
            assert!(adapter.read(&field).unwrap() == snapshot);
            assert_eq!(backend.state().keys[3..], ["jumps", "i", "workin"]);
            assert!(
                backend
                    .write_calls()
                    .iter()
                    .all(|c| matches!(c, Call::SetSelectedTextRange(_)))
            );
        }
    }

    fn check_web_end_caret(text: &str, updated: &str, edit: Correction, undo: Correction) {
        let backend = FakeBackend::web_editor(text);
        let end = |value: &str| Utf16Range {
            location: offsets::utf16_len(&value.replace("\n\n", "\n")) as isize,
            length: 0,
        };
        {
            let mut s = backend.state();
            s.collapse_blank_line = true;
            s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(end(text));
        }
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[edit],
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        let after = adapter.read(&field).unwrap();
        assert_eq!(after.text, updated);
        assert_eq!(backend.selection(), Some(end(updated)));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &after,
                guard: ReplaceGuard::TextOnly,
                edits: &[undo],
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.text(), text);
        assert_eq!(backend.selection(), Some(end(text)));
    }

    #[test]
    fn web_end_caret_after_a_retained_line_break() {
        check_web_end_caret(
            "teh\n\nfox\n",
            "teh\n\nf\n",
            Correction::new(6..8, ""),
            Correction::new(6..6, "ox"),
        );
        check_web_end_caret(
            "teh\n\nred fox\n",
            "teh\n\nred \n",
            Correction::new(9..12, ""),
            Correction::new(9..9, "fox"),
        );
        check_web_end_caret(
            "teh\n\n",
            "the\n\n",
            Correction::new(0..3, "the"),
            Correction::new(0..3, "teh"),
        );
    }

    #[test]
    fn web_end_caret_after_a_surrogate_pair() {
        check_web_end_caret(
            "teh\n\nfox 😀",
            "teh\n\nbird 😀",
            Correction::new(5..8, "bird"),
            Correction::new(5..9, "fox"),
        );
    }

    #[test]
    fn flat_value_cannot_hide_a_separator_present_in_selection_coordinates() {
        let backend = FakeBackend::web_editor("Done.i’ve left");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        // Asking for the flat length drops the last character of the longer range string.
        backend.state().range_text = Some(AttrResult::Value("Done.\ni’ve lef".into()));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(5..6, "I")],
            }),
            Err(PlatformError::Changed)
        );
        assert!(backend.write_calls().is_empty());
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn range_probe_must_explain_the_entire_value_before_any_edit() {
        for (raw, error) in [
            (
                AttrResult::Value("teh\n\ntex".into()),
                PlatformError::Changed,
            ),
            (AttrResult::Denied, PlatformError::AccessDenied),
            (AttrResult::Error, PlatformError::Unavailable),
            (AttrResult::Missing, PlatformError::Unsupported),
        ] {
            let backend = FakeBackend::web_editor("teh\n\nteh");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            backend.state().range_text = Some(raw);
            let edits = [Correction::new(5..8, "the")];
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &edits
                }),
                Err(error)
            );
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().key_events, 0);
        }
    }

    #[test]
    fn selection_probe_refuses_missing_text_and_rechecks_security_before_writing() {
        for backend in [
            FakeBackend::web_editor("teh"),
            FakeBackend::new("AXTextField", "teh", Some((0, 0))),
        ] {
            let edits = [Correction::new(0..3, "the")];
            backend.state().selected = Some(AttrResult::Missing);
            assert_eq!(apply(&backend, &edits), Err(PlatformError::Unsupported));
            backend.state().selected = None;
            backend.state().after_selected_read = Some(Box::new(|s| s.secure_input = true));
            assert_eq!(apply(&backend, &edits), Err(PlatformError::AccessDenied));
            assert_eq!(backend.state().key_events, 0);
            assert_eq!(backend.state().selected_text_calls, 0);
            assert_eq!(backend.text(), "teh");
        }
    }

    #[test]
    fn slack_smart_quote_shifts_the_next_edit_and_reports_exact_undo_evidence() {
        let backend = FakeBackend::web_editor("x fox");
        backend.state().frontmost.as_mut().unwrap().bundle_id =
            Some("com.tinyspeck.slackmacgap".into());
        backend.state().on_after_key =
            Some(|s| s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("’s fox".into()));
        let edits = [Correction::new(0..1, "'s"), Correction::new(2..5, "dog")];
        let result = apply(&backend, &edits).unwrap();
        assert!(result.is_complete(2));
        assert_eq!(
            result.normalized.unwrap(),
            [Correction::new(0..1, "’s"), edits[1].clone()]
        );
        assert_eq!(backend.state().keys, ["'s", "dog"]);
        assert_eq!(backend.text(), "’s dog");
    }

    #[test]
    fn only_straight_and_curly_pairs_in_the_current_edit_can_differ() {
        let smart_quotes = |expected: &str, actual: &str, span| {
            super::normalized_insert(expected, actual, span, true)
        };
        let expected = "'😀 \"one\" 'two'!";
        let chunk = "'😀 ".len()..expected.len() - 1;
        assert!(smart_quotes(expected, "'😀 “one” ‘two’!", chunk.clone()));
        assert!(smart_quotes("“a” ‘b’", "\"a\" 'b'", 0.."“a” ‘b’".len()));
        for other in [
            "’😀 \"one\" 'two'!",
            "'😀 “one” ‘two’?",
            "'😀 “one” ‘two’x!",
            "'😀 “one” ‘two!",
            "'😀 “one” “two”!",
            "'😀 “one” ‘twx’!",
        ] {
            assert!(!smart_quotes(expected, other, chunk.clone()), "{other}");
        }
        assert!(!smart_quotes("‘", "’", 0.."‘".len()));
        assert!(!smart_quotes("“", "”", 0.."“".len()));
    }

    #[test]
    fn a_smart_quote_cannot_confirm_an_unrelated_caret_or_a_text_only_undo() {
        for guard in [ReplaceGuard::Snapshot, ReplaceGuard::TextOnly] {
            let backend = FakeBackend::web_editor("draft");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            // The next poll would return the straight quote and correct caret.
            let caret = if guard == ReplaceGuard::Snapshot {
                2
            } else {
                4
            };
            backend.state().key_polls.push_back(("I’ve".into(), caret));
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard,
                    edits: &[Correction::new(0..5, "I've")],
                }),
                Ok(unconfirmed_change(if guard == ReplaceGuard::Snapshot {
                    ReplaceReason::SelectionMismatch
                } else {
                    ReplaceReason::TextMismatch
                }))
            );
        }
    }

    #[test]
    fn web_paste_rejects_quote_changes_outside_the_pasted_span() {
        let answer = "'aaaaaaaaaaaaaaaaaaa'abc'";
        for outside in [0, answer.len() + 1] {
            let backend = FakeBackend::web_editor("'draft'");
            let mut other = format!("'{answer}'");
            other.replace_range(outside..outside + 1, "’");
            backend
                .state()
                .key_polls
                .push_back((other, answer.len() as isize + 1));
            assert_eq!(
                apply(&backend, &[Correction::new(1..6, answer)]),
                Ok(unconfirmed_change(ReplaceReason::TextMismatch))
            );
            assert_eq!(backend.state().pastes, 1);
        }
    }

    #[test]
    fn moving_to_identical_text_during_selection_read_stops_before_mutation() {
        for backend in [
            FakeBackend::web_editor("teh teh"),
            FakeBackend::new("AXTextField", "teh teh", Some((0, 0))),
        ] {
            backend.state().after_selected_read = Some(Box::new(|s| {
                s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                    location: 4,
                    length: 3,
                });
            }));
            assert_eq!(
                apply(&backend, &[Correction::new(0..3, "the")]),
                Err(PlatformError::Changed)
            );
            assert_eq!(backend.text(), "teh teh");
            assert_eq!(backend.state().key_events, 0);
        }
    }

    #[test]
    fn ambiguous_paragraph_caret_refuses_insertion_and_its_inverse() {
        for edit in [Correction::new(5..5, "a"), Correction::new(5..6, "")] {
            let backend = FakeBackend::web_editor("teh\n\nfox");
            backend.state().collapse_blank_line = true;
            assert_eq!(apply(&backend, &[edit]), Err(PlatformError::Unsupported));
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().key_events, 0);
        }
    }

    fn word(text: &str, needle: &str) -> Range<usize> {
        let start = text.find(needle).unwrap();
        start..start + needle.len()
    }

    fn focus_and_read(adapter: &MacAdapter<FakeBackend>) -> (FieldId, TextSnapshot) {
        let field = adapter.focus().unwrap().unwrap().field.unwrap().id;
        let snapshot = adapter.read(&field).unwrap();
        (field, snapshot)
    }

    #[test]
    fn multi_edit_range_replace_handles_emoji_combining_crlf_and_restores_caret_and_undo() {
        let original = "cafe\u{0301} 😀 teh\r\n🇬🇧 qwick 👨‍👩‍👧‍👦 foxx";
        // Caret at the very end of the text
        let end_utf16 = offsets::utf16_len(original) as isize;
        let backend = FakeBackend::new("AXTextArea", original, Some((end_utf16, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        let edits = [
            Correction::new(word(original, "teh"), "their"),
            Correction::new(word(original, "qwick"), "quick"),
            Correction::new(word(original, "foxx"), "fox"),
        ];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(outcome, ReplaceOutcome::complete(3));
        let expected_after = "cafe\u{0301} 😀 their\r\n🇬🇧 quick 👨‍👩‍👧‍👦 fox";
        assert_eq!(backend.text(), expected_after);
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: offsets::utf16_len(expected_after) as isize,
                length: 0,
            })
        );
        // Should have used AXSelectedText, never AXValue.
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );

        // Move caret elsewhere before Undo; ReplaceGuard::TextOnly must still restore exact text.
        backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
            location: 0,
            length: 5,
        });
        let after_snapshot = TextSnapshot {
            text: expected_after.to_owned(),
            start: 0,
            selection: None,
            caret: None,
            truncated: false,
        };
        let inverse = [
            Correction::new(word(expected_after, "their"), "teh"),
            Correction::new(word(expected_after, "quick"), "qwick"),
            Correction::new(word(expected_after, "fox"), "foxx"),
        ];
        let undo_outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &after_snapshot,
                guard: ReplaceGuard::TextOnly,
                edits: &inverse,
            })
            .unwrap();
        assert_eq!(undo_outcome, ReplaceOutcome::complete(3));
        assert_eq!(backend.text(), original);
        // Selection on "cafe\u{0301}" (0..5) before all edits stayed intact!
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 0,
                length: 5,
            })
        );
    }

    #[test]
    fn caret_and_selection_adjust_for_growth_shrink_and_deletion() {
        // Caret inside replaced word lands after replacement.
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((1, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let edits = [Correction::new(0..3, "their")];
        adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(backend.text(), "their fox");
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 5,
                length: 0,
            })
        );

        // Selection after a deletion shifts left; deletion removes the repeated word.
        let backend = FakeBackend::new("AXTextField", "the the fox", Some((8, 3)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let edits = [Correction::new(0..4, "")];
        adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(backend.text(), "the fox");
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 4,
                length: 3,
            })
        );
    }

    #[test]
    fn partial_apply_stops_on_changed_text_before_second_edit_without_unconfirmed() {
        let original = "teh qwick foxx";
        let backend = FakeBackend::new("AXTextField", original, Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        // Edit 1 calls set_selected_text_range (call_idx 1). Mutate text right after set_range for edit 1.
        backend.state().on_after_set_range = Some((
            1,
            Box::new(|s| {
                s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("the qwick foxx!".into());
            }),
        ));

        let edits = [
            Correction::new(word(original, "teh"), "the"),
            Correction::new(word(original, "qwick"), "quick"),
            Correction::new(word(original, "foxx"), "fox"),
        ];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(
            outcome,
            ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Changed),
                unconfirmed: false,
                reason: Some(ReplaceReason::TextMismatch),
                normalized: None,
                continuation: FixContinuation::TextOnly,
            }
        );
        // Edit 0 landed, user's "!" preserved, edits 1 & 2 never written.
        assert_eq!(backend.text(), "the qwick foxx!");
        assert_eq!(backend.state().selected_text_calls, 1);
    }

    #[test]
    fn partial_apply_stops_on_secure_input_between_edits_with_zero_further_writes() {
        let original = "teh qwick foxx";
        let backend = FakeBackend::new("AXTextField", original, Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        // Enable Secure Event Input right after edit 1's set_selected_text_range.
        backend.state().on_after_set_range = Some((
            1,
            Box::new(|s| {
                s.secure_input = true;
            }),
        ));

        let edits = [
            Correction::new(word(original, "teh"), "the"),
            Correction::new(word(original, "qwick"), "quick"),
        ];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(
            outcome,
            ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::AccessDenied),
                unconfirmed: false,
                reason: Some(ReplaceReason::AccessDenied),
                normalized: None,
                continuation: FixContinuation::TextOnly,
            }
        );
        assert_eq!(backend.text(), "the qwick foxx");
        assert_eq!(backend.state().selected_text_calls, 1);
    }

    #[test]
    fn partial_apply_marks_unconfirmed_when_second_edit_changes_unexpectedly() {
        let original = "teh qwick";
        let backend = FakeBackend::new("AXTextField", original, Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        // On edit 1, user concurrently appends "!" after set_selected_text.
        backend.state().on_after_selected_text = Some((
            1,
            Box::new(|s| {
                if let AttrResult::Value(v) = &mut s.nodes.get_mut(&3).unwrap().value {
                    v.push('!');
                }
            }),
        ));

        let edits = [
            Correction::new(word(original, "teh"), "the"),
            Correction::new(word(original, "qwick"), "quick"),
        ];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(
            outcome,
            ReplaceOutcome::unconfirmed(1, PlatformError::Changed)
        );
    }

    #[test]
    fn mid_batch_unsupported_does_not_fall_back_to_ax_value() {
        let original = "teh qwick";
        let backend = FakeBackend::new("AXTextField", original, Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        backend.state().fail_selected_text_at = Some((1, AttrResult::Missing, false));

        let edits = [
            Correction::new(word(original, "teh"), "the"),
            Correction::new(word(original, "qwick"), "quick"),
        ];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(
            outcome,
            ReplaceOutcome {
                applied: 1,
                error: Some(PlatformError::Unsupported),
                unconfirmed: false,
                reason: Some(ReplaceReason::Unsupported),
                normalized: None,
                continuation: FixContinuation::TextOnly,
            }
        );
        assert_eq!(backend.text(), "the qwick");
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );
    }

    #[test]
    fn falls_back_to_ax_value_when_selected_text_not_settable_or_missing_on_first_edit() {
        // Case 1: AXSelectedText not settable -> goes straight to AXValue and adjusts caret.
        let original = "😀 teh fox";
        let backend = FakeBackend::new("AXTextField", original, Some((10, 0)));
        backend
            .state()
            .nodes
            .get_mut(&3)
            .unwrap()
            .selected_text_settable = AttrResult::Value(false);
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        let edits = [Correction::new(word(original, "teh"), "their")];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(outcome, ReplaceOutcome::complete(1));
        assert_eq!(backend.text(), "😀 their fox");
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 12,
                length: 0,
            })
        );
        assert!(
            backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetSelectedText(_)))
        );

        // Case 2: AXSelectedText reports settable, returns Missing on edit 0 -> falls back to AXValue.
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((7, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().fail_selected_text_at = Some((0, AttrResult::Missing, false));

        let edits = [Correction::new(0..3, "the")];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(outcome, ReplaceOutcome::complete(1));
        assert_eq!(backend.text(), "the fox");
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 7,
                length: 0,
            })
        );

        // Case 3: AXSelectedTextRange is silently ignored on edit 0 -> falls back to AXValue.
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((7, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().ignore_set_range = true;

        let edits = [Correction::new(0..3, "the")];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(outcome, ReplaceOutcome::complete(1));
        assert_eq!(backend.text(), "the fox");
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetSelectedText(_)))
        );
    }

    #[test]
    fn changed_text_or_selection_refuses_write_without_mutating_field() {
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 3)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.clear_calls();

        // Text changed before replace.
        backend.state().nodes.get_mut(&3).unwrap().value = AttrResult::Value("teh dog".into());
        let edits = [Correction::new(0..3, "the")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Changed)
        );
        assert!(backend.write_calls().is_empty());

        // Restore text, but change selection -> Snapshot guard rejects.
        backend.state().nodes.get_mut(&3).unwrap().value = AttrResult::Value("teh fox".into());
        backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
            location: 4,
            length: 3,
        });
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Changed)
        );
        assert!(backend.write_calls().is_empty());

        // Selection moved unexpectedly right after set_selected_text_range -> rejects before set_selected_text!
        backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
            location: 0,
            length: 3,
        });
        backend.state().on_after_set_range = Some((
            0,
            Box::new(|s| {
                s.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                    location: 4,
                    length: 3,
                });
            }),
        ));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Changed)
        );
        assert_eq!(backend.text(), "teh fox");
        assert_eq!(backend.state().selected_text_calls, 0);
    }

    #[test]
    fn secure_fields_and_secure_event_input_never_read_or_write() {
        // Case 1: NSSecureTextField focused -> direct replace fails closed with ZERO reads/writes.
        let backend = FakeBackend::new("AXTextField", "s3cr3t", Some((0, 0)));
        backend.state().nodes.get_mut(&3).unwrap().subrole = Some("AXSecureTextField");
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(field.is_password);
        backend.clear_calls();

        let dummy_snapshot = TextSnapshot {
            text: String::new(),
            start: 0,
            selection: None,
            caret: None,
            truncated: false,
        };
        let dummy_edits = [Correction::new(0..3, "abc")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field.id,
                expected: &dummy_snapshot,
                guard: ReplaceGuard::TextOnly,
                edits: &dummy_edits,
            }),
            Err(PlatformError::AccessDenied)
        );
        assert!(backend.calls().is_empty());
        assert_eq!(backend.text(), "s3cr3t");

        // Case 2: Plain field turns secure or Secure Event Input activates mid-read.
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.clear_calls();
        backend.state().on_initial_value_read = Some(Box::new(|s| {
            s.secure_input = true;
        }));
        let edits = [Correction::new(0..3, "the")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::AccessDenied)
        );
        assert!(backend.write_calls().is_empty());
        assert_eq!(backend.text(), "teh fox");

        // Case 3: Secure Event Input activates right after set_selected_text -> skips post-write AXValue read!
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().on_after_selected_text = Some((
            0,
            Box::new(|s| {
                s.secure_input = true;
            }),
        ));
        backend.clear_calls();
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(
            outcome,
            ReplaceOutcome::unconfirmed(0, PlatformError::AccessDenied)
        );
        // Verify zero ValueString reads occurred after SetSelectedText.
        let calls = backend.calls();
        let write_pos = calls
            .iter()
            .position(|c| matches!(c, Call::SetSelectedText(_)))
            .unwrap();
        assert!(
            !calls[write_pos + 1..]
                .iter()
                .any(|c| matches!(c, Call::ValueString | Call::SelectedTextRange))
        );
    }

    #[test]
    fn embedded_object_placeholders_are_preserved_in_range_mode_and_refused_in_value_fallback() {
        // U+FFFC outside edited range succeeds in range mode.
        let original = "teh \u{fffc} fox";
        let backend = FakeBackend::new("AXTextArea", original, Some((9, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        let edits = [Correction::new(0..3, "the")];
        let outcome = adapter
            .replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            })
            .unwrap();
        assert_eq!(outcome, ReplaceOutcome::complete(1));
        assert_eq!(backend.text(), "the \u{fffc} fox");

        // Edit touching U+FFFC itself is refused with zero writes.
        let snapshot2 = adapter.read(&field).unwrap();
        backend.clear_calls();
        let bad_edit = [Correction::new(4..4 + '\u{fffc}'.len_utf8(), "img")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot2,
                guard: ReplaceGuard::Snapshot,
                edits: &bad_edit,
            }),
            Err(PlatformError::Unsupported)
        );
        assert!(backend.write_calls().is_empty());

        // U+FFFC anywhere in the field refuses AXValue fallback and restores selection if mutated.
        let backend = FakeBackend::new("AXTextArea", original, Some((9, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().fail_selected_text_at = Some((0, AttrResult::Missing, false));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Unsupported)
        );
        assert_eq!(backend.text(), original);
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 9,
                length: 0,
            })
        );
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );
    }

    #[test]
    fn single_line_rejects_newlines_and_multiline_accepts_crlf() {
        // Single-line AXTextField rejects \n and \r.
        let backend = FakeBackend::new("AXTextField", "hello world", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.clear_calls();
        let edits = [Correction::new(5..6, "\n")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::InvalidRange)
        );
        assert!(backend.write_calls().is_empty());

        // Multiline AXTextArea accepts \r\n.
        let backend = FakeBackend::new("AXTextArea", "hello world", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let edits = [Correction::new(5..6, "\r\n")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.text(), "hello\r\nworld");
    }

    #[test]
    fn ipc_error_and_definite_refusal_report_exact_replace_outcome_semantics() {
        // AXSelectedText IPC timeout/Error -> unconfirmed(0, Unavailable).
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().fail_selected_text_at = Some((0, AttrResult::Error, false));
        let edits = [Correction::new(0..3, "the")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Unavailable))
        );

        // AXValue Missing with unchanged text -> definite Err(Unsupported).
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        backend
            .state()
            .nodes
            .get_mut(&3)
            .unwrap()
            .selected_text_settable = AttrResult::Value(false);
        backend.state().set_value_result = Some((AttrResult::Missing, None));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Unsupported)
        );

        // AXValue Value(()) that silently truncated the string -> unconfirmed(0, Changed).
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        backend
            .state()
            .nodes
            .get_mut(&3)
            .unwrap()
            .selected_text_settable = AttrResult::Value(false);
        backend.state().set_value_result = Some((AttrResult::Value(()), Some("the fo".into())));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed))
        );
    }

    #[test]
    fn chromium_web_editors_use_keys_before_trying_ax_selected_text() {
        for (role, value_settable) in [
            ("AXTextArea", true),
            ("AXTextArea", false),
            ("AXTextField", true),
        ] {
            let backend = FakeBackend::web_editor("😀 teh fox");
            {
                let mut state = backend.state();
                let field = state.nodes.get_mut(&3).unwrap();
                field.role = role;
                field.value_settable = value_settable;
                field.selected_text_settable = AttrResult::Value(true);
                state.fail_selected_text_at = Some((0, AttrResult::Value(()), false));
            }
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            let edits = [Correction::new(word(&snapshot.text, "teh"), "thé")];

            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &edits,
                }),
                Ok(ReplaceOutcome::complete(1)),
                "{role}, value settable: {value_settable}"
            );
            assert_eq!(backend.text(), "😀 thé fox");
            assert_eq!(backend.state().keys, ["hé"]);
            assert!(
                backend
                    .write_calls()
                    .iter()
                    .all(|call| matches!(call, Call::SetSelectedTextRange(_)))
            );
        }
    }

    #[test]
    fn vscode_web_text_area_uses_keys_before_trying_ax_selected_text() {
        let backend = FakeBackend::vscode_editor("😀 teh fox");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().fail_selected_text_at = Some((0, AttrResult::Value(()), false));
        let edits = [Correction::new(word(&snapshot.text, "teh"), "thé")];

        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.text(), "😀 thé fox");
        assert_eq!(backend.state().keys, ["hé"]);
        assert!(
            backend
                .write_calls()
                .iter()
                .all(|call| matches!(call, Call::SetSelectedTextRange(_)))
        );
    }

    #[test]
    fn unlisted_electron_editor_confirms_multi_edit_fix_and_exact_undo() {
        let backend = FakeBackend::web_editor("Teh 😀 fox jump");
        {
            let mut state = backend.state();
            state.frontmost.as_mut().unwrap().bundle_id = Some("org.example.composer".into());
            state.nodes.get_mut(&3).unwrap().selected_text_settable = AttrResult::Value(true);
            // The renderer reports success for AXSelectedText but ignores the write.
            state.fail_selected_text_at = Some((0, AttrResult::Value(()), false));
        }
        let adapter = MacAdapter::new(backend.clone());
        let (field, before) = focus_and_read(&adapter);
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &before,
                guard: ReplaceGuard::Snapshot,
                edits: &[
                    Correction::new(word(&before.text, "Teh"), "The"),
                    Correction::new(word(&before.text, "jump"), "jumps"),
                ],
            }),
            Ok(ReplaceOutcome::complete(2))
        );
        let after = adapter.read(&field).unwrap();
        assert_eq!(after.text, "The 😀 fox jumps");
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &after,
                guard: ReplaceGuard::TextOnly,
                edits: &[
                    Correction::new(word(&after.text, "The"), "Teh"),
                    Correction::new(word(&after.text, "jumps"), "jump"),
                ],
            }),
            Ok(ReplaceOutcome::complete(2))
        );
        assert!(adapter.read(&field).unwrap() == before);
        assert_eq!(backend.state().keys, ["he", "jumps", "eh", "jump"]);
        assert!(
            backend
                .write_calls()
                .iter()
                .all(|call| matches!(call, Call::SetSelectedTextRange(_)))
        );
    }

    #[test]
    fn native_controls_still_use_ax_selected_text_when_available() {
        for (bundle, role) in [
            ("com.google.Chrome", "AXTextField"),
            ("com.microsoft.VSCode", "AXTextArea"),
            ("com.apple.TextEdit", "AXTextArea"),
            ("com.apple.TextEdit", "AXTextField"),
            ("com.apple.Safari", "AXTextField"),
            ("org.example.composer", "AXTextArea"),
        ] {
            let backend = FakeBackend::new(role, "teh fox", Some((0, 0)));
            backend.state().frontmost.as_mut().unwrap().bundle_id = Some(bundle.into());
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            let edits = [Correction::new(0..3, "the")];

            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &edits,
                }),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(backend.text(), "the fox");
            assert_eq!(backend.state().selected_text_calls, 1);
            assert_eq!(backend.state().key_events, 0);
        }
    }

    #[test]
    fn vscode_unconfirmed_key_stops_before_the_next_correction() {
        let backend = FakeBackend::vscode_editor("😀 teh fox");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().on_after_key = Some(|state| {
            let node = state.nodes.get_mut(&3).unwrap();
            node.value = AttrResult::Value("😀 teh fox".into());
            node.selection = AttrResult::Value(Utf16Range {
                location: 4,
                length: 2,
            });
        });
        let edits = [
            Correction::new(word(&snapshot.text, "teh"), "the"),
            Correction::new(word(&snapshot.text, "fox"), "dog"),
        ];

        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(unconfirmed_change(ReplaceReason::KeyTimeout))
        );
        assert_eq!(backend.text(), snapshot.text);
        assert_eq!(backend.state().key_events, 1);
        assert_eq!(
            backend.write_calls(),
            vec![Call::SetSelectedTextRange(Utf16Range {
                location: 4,
                length: 2,
            })]
        );
    }

    #[test]
    fn web_keyboard_refuses_untrusted_selection_or_capability_errors() {
        let valid = AttrResult::Value(Utf16Range {
            location: 0,
            length: 0,
        });
        let split_surrogate = AttrResult::Value(Utf16Range {
            location: 1,
            length: 0,
        });
        for (selection, selected_text_settable, error) in [
            (
                AttrResult::Missing,
                AttrResult::Value(true),
                PlatformError::Unsupported,
            ),
            (
                split_surrogate,
                AttrResult::Value(true),
                PlatformError::Unsupported,
            ),
            (
                valid.clone(),
                AttrResult::Denied,
                PlatformError::AccessDenied,
            ),
            (valid, AttrResult::Error, PlatformError::Unavailable),
        ] {
            let backend = FakeBackend::web_editor("😀 teh fox");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            {
                let mut state = backend.state();
                let node = state.nodes.get_mut(&3).unwrap();
                node.selection = selection;
                node.selected_text_settable = selected_text_settable;
            }
            let edits = [Correction::new(word(&snapshot.text, "teh"), "the")];

            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::TextOnly,
                    edits: &edits,
                }),
                Err(error),
            );
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().key_events, 0);
            assert_eq!(backend.text(), snapshot.text);
        }
    }

    #[test]
    fn rewrite_measures_only_internal_single_breaks_in_mapped_selection_coordinates() {
        let prefix = "😀\n\n";
        let passage = "A\nB\r\nC\n  \nD\n";
        let text = format!("{prefix}{passage}after");
        let backend = FakeBackend::web_editor(&text);
        backend.state().collapse_blank_line = true;
        // The preceding blank line occupies one position, the emoji two.
        backend.state().dom_break = Some(5);
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let range = prefix.len()..prefix.len() + passage.len();
        let gaps = || adapter.rewrite_blank_lines(&field, &snapshot.text, range.clone());
        assert_eq!(gaps(), Ok(vec![1]));
        backend.state().missing_bounds = true;
        assert_eq!(gaps(), Ok(vec![]));
        backend.state().secure_input = true;
        assert_eq!(gaps(), Err(PlatformError::AccessDenied));
    }

    #[test]
    fn web_rewrite_replaces_the_slack_selection_and_undo_restores_each_break() {
        check_web_rewrite_and_undo("com.tinyspeck.slackmacgap");
    }

    #[test]
    fn unlisted_electron_editor_rewrites_paragraphs_and_restores_each_break() {
        check_web_rewrite_and_undo("org.example.composer");
    }

    fn check_web_rewrite_and_undo(bundle: &str) {
        let original = "Paragraph 1\n\nParagraph 2";
        for replacement in [
            "Sentence 1. Sentence 2.",
            "First.\nSecond.",
            "First.\n\nSecond.",
            "First.\nSecond.\nThird.",
        ] {
            for collapse in [false, true] {
                let backend = FakeBackend::web_editor(original);
                {
                    let mut state = backend.state();
                    state.frontmost.as_mut().unwrap().bundle_id = Some(bundle.into());
                    state.collapse_blank_line = collapse;
                    state.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
                        location: 0,
                        length: original.len() as isize - isize::from(collapse),
                    });
                }
                let adapter = MacAdapter::new(backend.clone());
                let (field, snapshot) = focus_and_read(&adapter);
                assert_eq!(snapshot.selection, Some(0..original.len()));
                assert_eq!(
                    adapter.replace(GuardedReplace {
                        field: &field,
                        expected: &snapshot,
                        guard: ReplaceGuard::Snapshot,
                        edits: &[Correction::new(0..original.len(), replacement)],
                    }),
                    Ok(ReplaceOutcome::complete(1)),
                    "{replacement:?}, collapse={collapse}"
                );
                let after = adapter.read(&field).unwrap();
                assert_eq!(after.text, replacement);
                assert_eq!(after.selection, Some(0..replacement.len()));
                assert_eq!(backend.state().keys, [replacement]);
                assert_eq!(backend.state().pastes, 1);
                assert_eq!(
                    adapter.replace(GuardedReplace {
                        field: &field,
                        expected: &after,
                        guard: ReplaceGuard::TextOnly,
                        edits: &[Correction::new(0..replacement.len(), original)],
                    }),
                    Ok(ReplaceOutcome::complete(1))
                );
                assert!(adapter.read(&field).unwrap() == snapshot);
            }
        }
    }

    #[test]
    fn web_rewrite_maps_both_ends_of_a_partial_selection_and_clears_obsolete_gaps() {
        let backend = FakeBackend::web_editor("😀 aa\n\nbb tail");
        backend.state().collapse_blank_line = true;
        backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
            location: 3,
            length: 5,
        });
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(snapshot.selection, Some(5..11));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(5..11, "combined")],
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.text(), "😀 combined tail");
        assert_eq!(
            backend.selection(),
            Some(Utf16Range {
                location: 3,
                length: 8
            })
        );
    }

    #[test]
    fn web_rewrite_refuses_unproven_breaks_and_invisible_selections() {
        let backend = FakeBackend::web_editor("one\n\ntwo");
        backend.state().selected = Some(AttrResult::Value("one\ntwo".into()));
        let edit = Correction::new(0..8, "one two");
        assert_eq!(apply(&backend, &[edit]), Err(PlatformError::Changed));
        assert_eq!(backend.state().key_events, 0);

        let backend = FakeBackend::web_editor("one\n\ntwo");
        backend.state().collapse_blank_line = true;
        assert_eq!(
            apply(&backend, &[Correction::new(4..5, " ")]),
            Err(PlatformError::Unsupported)
        );
        assert!(backend.write_calls().is_empty());
        assert_eq!(backend.state().key_events, 0);
    }

    #[test]
    fn web_paste_restores_on_early_failure_timeout_and_focus_loss() {
        let cases: [(Change, ReplaceReason); 3] = [
            (
                |s| s.focused = AttrResult::Value(2),
                ReplaceReason::FocusLost,
            ),
            (
                |s| s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("typed".into()),
                ReplaceReason::TextMismatch,
            ),
            (
                |s| {
                    let node = s.nodes.get_mut(&3).unwrap();
                    node.value = AttrResult::Value("draft".into());
                    node.selection = AttrResult::Value(Utf16Range {
                        location: 0,
                        length: 5,
                    });
                },
                ReplaceReason::KeyTimeout,
            ),
        ];
        for (hook, reason) in cases {
            let backend = FakeBackend::web_editor("draft");
            let saved = backend.items().unwrap();
            backend.state().on_after_key = Some(hook);
            assert_eq!(
                apply(&backend, &[Correction::new(0..5, "First.\nSecond.")]),
                Ok(unconfirmed_change(reason))
            );
            assert_eq!(backend.state().keys, ["First.\nSecond."]);
            assert_eq!(backend.items().unwrap(), saved);
        }
        let backend = FakeBackend::web_editor("draft");
        let saved = backend.items().unwrap();
        backend.state().reject_paste = true;
        assert_eq!(
            apply(&backend, &[Correction::new(0..5, "First.\nSecond.")]),
            Err(PlatformError::Unavailable)
        );
        assert_eq!(backend.items().unwrap(), saved);
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn losing_the_target_or_pasteboard_during_publication_prevents_cmd_v() {
        let backend = FakeBackend::web_editor("draft");
        let saved = backend.items().unwrap();
        let edit = [Correction::new(0..5, "First.\nSecond.")];
        backend.state().on_publish = Some(|s| s.focused = AttrResult::Value(2));
        assert_eq!(apply(&backend, &edit), Err(PlatformError::Changed));
        assert_eq!(backend.items().unwrap(), saved);
        assert!(backend.state().keys.is_empty());

        let backend = FakeBackend::web_editor("draft");
        backend.state().on_publish = Some(|s| {
            s.owner += 1;
            s.board = vec![vec![("custom".into(), vec![42])]];
        });
        assert_eq!(apply(&backend, &edit), Err(PlatformError::Unavailable));
        assert_eq!(
            backend.items().unwrap(),
            [vec![("custom".to_owned(), vec![42])]]
        );
        assert!(backend.state().keys.is_empty());
    }

    #[test]
    fn paste_restores_as_soon_as_value_matches_even_when_the_caret_lags() {
        let backend = FakeBackend::web_editor("draft");
        let saved = backend.items().unwrap();
        backend
            .state()
            .key_polls
            .push_back(("First.\nSecond.".into(), 0));
        backend.state().on_after_key = Some(|s| {
            s.after_range_read = Some(Box::new(|s| {
                assert_eq!(s.board[0][0].0, "test.custom");
            }));
        });
        assert_eq!(
            apply(&backend, &[Correction::new(0..5, "First.\nSecond.")]),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.items().unwrap(), saved);
    }

    #[test]
    fn fresh_copy_while_the_editor_reads_a_paste_wins() {
        let backend = FakeBackend::web_editor("draft");
        backend.state().on_after_key = Some(|s| {
            s.owner += 1;
            s.board = vec![vec![("custom".into(), vec![42])]];
        });
        assert_eq!(
            apply(&backend, &[Correction::new(0..5, "First.\nSecond.")]),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(
            backend.items().unwrap(),
            [vec![("custom".to_owned(), vec![42])]]
        );
    }

    #[test]
    fn every_web_line_break_uses_one_paste_and_requires_a_multiline_field() {
        for separator in ["\n", "\r", "\r\n", "\u{0085}", "\u{2028}", "\u{2029}"] {
            let text = format!("one{separator}next");
            let backend = FakeBackend::web_editor("draft");
            assert_eq!(
                apply(&backend, &[Correction::new(0..5, &text)]),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(backend.state().pastes, 1);
            assert_eq!(backend.text(), text);
            let backend = FakeBackend::web_editor("draft");
            backend.state().nodes.get_mut(&3).unwrap().role = "AXTextField";
            assert!(apply(&backend, &[Correction::new(0..5, text)]).is_err());
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().pasteboard_touches, 0);
        }
    }

    #[test]
    fn secure_untrusted_and_cross_process_targets_never_touch_the_pasteboard() {
        let changes: [Change; 5] = [
            |s| s.trusted = false,
            |s| s.secure_input = true,
            |s| s.nodes.get_mut(&3).unwrap().subrole = Some("AXSecureTextField"),
            |s| s.nodes.get_mut(&4).unwrap().role = "AXPasswordField",
            |s| s.nodes.get_mut(&4).unwrap().pid += 1,
        ];
        for change in changes {
            let backend = FakeBackend::web_editor("draft");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            change(&mut backend.state());
            assert!(
                adapter
                    .replace(GuardedReplace {
                        field: &field,
                        expected: &snapshot,
                        guard: ReplaceGuard::Snapshot,
                        edits: &[Correction::new(0..5, "First.\nSecond.")]
                    })
                    .is_err()
            );
            assert_eq!(backend.state().pasteboard_touches, 0);
            assert!(backend.write_calls().is_empty());
        }
    }

    #[test]
    fn native_and_short_web_writes_never_touch_the_pasteboard() {
        for range in [true, false] {
            let backend = FakeBackend::new("AXTextArea", "draft", Some((0, 0)));
            backend.state().nodes.get_mut(&3).unwrap().range_settable = AttrResult::Value(range);
            assert_eq!(
                apply(&backend, &[Correction::new(0..5, "First.\nSecond.")]),
                Ok(ReplaceOutcome::complete(1))
            );
            assert_eq!(backend.state().pasteboard_touches, 0);
        }
        let backend = FakeBackend::web_editor("draft!");
        let text = "😀".repeat(10);
        assert_eq!(
            apply(
                &backend,
                &[
                    Correction::new(0..5, text.clone()),
                    Correction::new(5..6, "")
                ]
            ),
            Ok(ReplaceOutcome::complete(2))
        );
        assert_eq!(backend.state().keys, [text.as_str(), ""]);
        assert_eq!(backend.state().pasteboard_touches, 0);
    }

    #[test]
    fn web_keyboard_refuses_unsafe_controls_before_writing() {
        let backend = FakeBackend::web_editor("one\n\ntwo");
        assert_eq!(
            apply(&backend, &[Correction::new(0..8, "one\n\0two")]),
            Err(PlatformError::InvalidRange)
        );
        assert!(backend.write_calls().is_empty());
        assert_eq!(backend.state().key_events, 0);
        for backend in [
            FakeBackend::web_editor("teh fox"),
            FakeBackend::vscode_editor("teh fox"),
        ] {
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            for replacement in ["a\t b", "a\u{000b}b", "a\u{001b}b", "a\u{007f}b"] {
                let edits = [Correction::new(0..3, replacement)];
                assert_eq!(
                    adapter.replace(GuardedReplace {
                        field: &field,
                        expected: &snapshot,
                        guard: ReplaceGuard::Snapshot,
                        edits: &edits,
                    }),
                    Err(PlatformError::Unsupported)
                );
            }
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.state().key_events, 0);
            assert_eq!(backend.text(), snapshot.text);
        }
    }

    #[test]
    fn web_keyboard_stops_when_focus_text_or_web_ancestry_changes() {
        let cases: [(Change, ReplaceReason); 3] = [
            (
                |s| s.focused = AttrResult::Value(2),
                ReplaceReason::FocusLost,
            ),
            (
                |s| s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("user typed".into()),
                ReplaceReason::TextMismatch,
            ),
            (
                |s| s.nodes.get_mut(&3).unwrap().parent = Some(2),
                ReplaceReason::FocusLost,
            ),
        ];
        for (hook, reason) in cases {
            let backend = FakeBackend::web_editor("teh fox");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            backend.state().on_after_key = Some(hook);
            let edits = [Correction::new(0..3, "é😀".repeat(12))];
            assert_eq!(
                adapter.replace(GuardedReplace {
                    field: &field,
                    expected: &snapshot,
                    guard: ReplaceGuard::Snapshot,
                    edits: &edits,
                }),
                Ok(unconfirmed_change(reason))
            );
            assert_eq!(backend.state().key_events, 1);
        }
    }

    #[test]
    fn web_keyboard_applies_unicode_and_deletion_without_overwriting_the_field() {
        let backend = FakeBackend::web_editor("😀 teh fox");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        // The emoji crosses unit 20, so the entire edit uses a paste.
        let replacement = "abcdefghijklmnopqrs😀abcdefghijklmnopqr!";
        let edits = [
            Correction::new(word(&snapshot.text, "teh"), replacement),
            Correction::new(word(&snapshot.text, " fox"), ""),
        ];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Ok(ReplaceOutcome::complete(2))
        );
        assert_eq!(backend.text(), format!("😀 {replacement}"));
        assert_eq!(backend.state().keys, [replacement, ""]);
        assert!(
            backend
                .write_calls()
                .iter()
                .all(|call| matches!(call, Call::SetSelectedTextRange(_)))
        );
    }

    #[test]
    fn invalid_snapshots_stale_field_and_noop_edits_behave_cleanly() {
        let backend = FakeBackend::new("AXTextField", "hello", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, mut snapshot) = focus_and_read(&adapter);

        // Stale FieldId returns Changed with zero AX calls.
        backend.clear_calls();
        let edits = [Correction::new(0..5, "world")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &FieldId("ax:4242:999".into()),
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Changed)
        );
        assert!(backend.calls().is_empty());

        // Truncated snapshot returns InvalidRange with zero writes.
        snapshot.truncated = true;
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::InvalidRange)
        );
        assert!(backend.write_calls().is_empty());

        // Null byte in replacement returns InvalidRange.
        snapshot.truncated = false;
        let nul_edit = [Correction::new(0..5, "a\0b")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &nul_edit,
            }),
            Err(PlatformError::InvalidRange)
        );

        // No-op edit returns complete(1) with zero writes.
        backend.clear_calls();
        let noop = [Correction::new(0..5, "hello")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &noop,
            }),
            Ok(ReplaceOutcome::complete(1))
        );
        assert!(backend.write_calls().is_empty());
    }

    #[test]
    fn fallback_to_ax_value_rechecks_security_and_text_before_writing() {
        // Text mutates between AXSelectedText Missing refusal and AXValue fallback -> aborts with Changed!
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.state().fail_selected_text_at = Some((0, AttrResult::Missing, false));
        backend.state().on_after_selected_text = Some((
            0,
            Box::new(|s| {
                // Post-write read of AXSelectedText sees unchanged text, then the next read
                // in replace_by_value sees the mutated text.
                s.on_initial_value_read = Some(Box::new(|s2| {
                    s2.nodes.get_mut(&3).unwrap().value = AttrResult::Value("teh dog".into());
                }));
            }),
        ));

        let edits = [Correction::new(0..3, "the")];
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::Changed)
        );
        assert_eq!(backend.text(), "teh dog");
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );

        // Secure Event Input enables right during replace_by_value's pre-write read ->
        // aborts with Err(AccessDenied) and zero AXValue writes!
        let backend = FakeBackend::new("AXTextField", "teh fox", Some((0, 0)));
        backend
            .state()
            .nodes
            .get_mut(&3)
            .unwrap()
            .selected_text_settable = AttrResult::Value(false);
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        // First read_current_text is replace()'s initial snapshot read; install hook for
        // the second read_current_text inside replace_by_value().
        backend.state().on_initial_value_read = Some(Box::new(|s| {
            s.on_initial_value_read = Some(Box::new(|s2| {
                s2.secure_input = true;
            }));
        }));
        assert_eq!(
            adapter.replace(GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            }),
            Err(PlatformError::AccessDenied)
        );
        assert_eq!(backend.text(), "teh fox");
        assert!(
            !backend
                .write_calls()
                .iter()
                .any(|c| matches!(c, Call::SetValueString(_)))
        );
    }
}
