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
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use gram_core::{
    Correction,
    platform::{GuardedReplace, PlatformError, PlatformResult, ReplaceGuard, ReplaceOutcome},
};

use crate::{
    adapter::{AttrResult, AxBackend, MacAdapter, Target, Utf16Range, VerifiedTarget},
    offsets,
};

enum RangeAttempt {
    Done(PlatformResult<ReplaceOutcome>),
    FallbackToAxValue {
        selection_mutated: Option<Utf16Range>,
    },
}

pub(crate) const MAX_KEY_UNITS: usize = 20;
const KEY_SETTLE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(crate) struct WriteGate(AtomicBool);

impl WriteGate {
    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub(crate) fn check(&self) -> PlatformResult<()> {
        if self.0.load(Ordering::SeqCst) {
            return Err(PlatformError::Unavailable);
        }
        Ok(())
    }

    fn admit(&self) -> PlatformResult<()> {
        // The atomic read-modify-write orders admission against cancellation.
        // An admitted native call can still run if the caller is cancelled after this point.
        self.0
            .compare_exchange(false, false, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| ())
            .map_err(|_| PlatformError::Unavailable)
    }
}

struct WriteTarget<'a, E> {
    field: Target<E>,
    gate: &'a WriteGate,
}

impl<E> WriteTarget<'_, E> {
    fn verify<B: AxBackend<Element = E>>(
        &self,
        adapter: &MacAdapter<B>,
    ) -> PlatformResult<VerifiedTarget<'_, E>> {
        self.gate.check()?;
        adapter.verify_writable(&self.field)
    }
}

/// Apply `request` to the focused macOS element behind full focus, security, and
/// snapshot-comparison guards.
pub(crate) fn replace<B: AxBackend>(
    adapter: &MacAdapter<B>,
    request: GuardedReplace<'_>,
    gate: &WriteGate,
) -> PlatformResult<ReplaceOutcome> {
    // Check target identity, focus, Accessibility trust, and secure-field guards FIRST so
    // a write targeting a password field or stale FieldId always fails closed with zero
    // content reads or writes, even if the caller never read a valid snapshot.
    let target = WriteTarget {
        field: adapter.target_for(request.field)?,
        gate,
    };
    let verified = target.verify(adapter)?;

    validate_request(&request, verified.multiline)?;

    let current_text = read_current_text(adapter.backend(), verified.element)?;
    let initial_raw_range = read_selected_range(adapter.backend(), verified.element)?;
    // Re-verify immediately after reading so a mid-read focus or secure-input change
    // discards the read before making any write decision.
    target.verify(adapter)?;

    if current_text != request.expected.text {
        return Err(PlatformError::Changed);
    }

    let saved_range = check_initial_selection(
        &current_text,
        initial_raw_range,
        request.expected.selection.as_ref(),
        request.guard,
    )?;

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
        return Err(PlatformError::Unsupported);
    }

    let range_settable = match adapter
        .backend()
        .is_selected_text_range_settable(verified.element)
    {
        AttrResult::Value(v) => v,
        AttrResult::Missing => false,
        AttrResult::Denied => return Err(PlatformError::AccessDenied),
        AttrResult::Error => return Err(PlatformError::Unavailable),
    };
    let selected_text_settable = if range_settable {
        match adapter
            .backend()
            .is_selected_text_settable(verified.element)
        {
            AttrResult::Value(v) => v,
            AttrResult::Missing => false,
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        }
    } else {
        false
    };

    if verified.web_editor {
        if !range_settable || initial_raw_range.is_none() {
            return Err(PlatformError::Unsupported);
        }
        if !selected_text_settable {
            for edit in request.edits {
                let original = &request.expected.text[edit.range.clone()];
                if original != edit.replacement {
                    validate_key_edit(original, &edit.replacement)?;
                }
            }
        }
    }

    if range_settable && (selected_text_settable || verified.web_editor) {
        match replace_by_selected_text(
            adapter,
            &target,
            &verified,
            &request,
            initial_raw_range,
            saved_range.clone(),
            selected_text_settable,
        ) {
            RangeAttempt::Done(outcome) => return outcome,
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

fn validate_key_edit(original: &str, replacement: &str) -> PlatformResult<()> {
    let line_breaks = ['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'];
    if original.contains(line_breaks)
        || replacement.contains(line_breaks)
        || replacement.chars().any(char::is_control)
    {
        return Err(PlatformError::Unsupported);
    }
    Ok(())
}

/// Wait only while the editor shows the exact old state. A different field, edit,
/// or selection ends the operation. Missing attributes cannot confirm a key.
fn check_web_state<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    element: &B::Element,
    expected: (&str, Utf16Range),
    waiting_on: Option<(&str, Utf16Range)>,
) -> PlatformResult<()> {
    let deadline = Instant::now() + KEY_SETTLE;
    loop {
        target.verify(adapter)?;
        let text = match adapter.backend().value_string(element) {
            AttrResult::Value(text) => text,
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Missing | AttrResult::Error => return Err(PlatformError::Unavailable),
        };
        let range =
            read_selected_range(adapter.backend(), element)?.ok_or(PlatformError::Changed)?;
        target.verify(adapter)?;
        let state = (text.as_str(), range);
        if state == expected {
            return Ok(());
        }
        if Some(state) != waiting_on || Instant::now() >= deadline {
            return Err(PlatformError::Changed);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Send verified chunks without splitting UTF-16 surrogate pairs. The error flag
/// records whether any key was posted for this Correction.
fn replace_by_key<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    element: &B::Element,
    mut before: String,
    mut bytes: Range<usize>,
    mut selection: Utf16Range,
    mut remaining: &str,
) -> Result<(), (PlatformError, bool)> {
    validate_key_edit(&before[bytes.clone()], remaining).map_err(|error| (error, false))?;
    let mut posted = false;
    loop {
        let mut units = Vec::with_capacity(MAX_KEY_UNITS);
        let mut consumed = 0;
        for ch in remaining.chars() {
            if units.len() + ch.len_utf16() > MAX_KEY_UNITS {
                break;
            }
            units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            consumed += ch.len_utf8();
        }
        let (chunk, rest) = remaining.split_at(consumed);
        let mut after = before.clone();
        after.replace_range(bytes.clone(), chunk);
        let caret = Utf16Range {
            location: selection.location + units.len() as isize,
            length: 0,
        };

        check_web_state(adapter, target, element, (&before, selection), None)
            .map_err(|error| (error, posted))?;
        adapter
            .backend()
            .post_editor_key(target.field.pid, element, &units, || target.gate.admit())
            .map_err(|error| (error, posted))?;
        check_web_state(
            adapter,
            target,
            element,
            (&after, caret),
            Some((&before, selection)),
        )
        .map_err(|error| (error, true))?;
        if rest.is_empty() {
            return Ok(());
        }
        posted = true;
        before = after;
        bytes = bytes.start + consumed..bytes.start + consumed;
        selection = caret;
        remaining = rest;
    }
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

fn check_initial_selection(
    current_text: &str,
    raw_range: Option<Utf16Range>,
    expected_selection: Option<&Range<usize>>,
    guard: ReplaceGuard,
) -> PlatformResult<Option<Range<usize>>> {
    match raw_range {
        Some(range) => match offsets::cf_range_to_bytes(current_text, range.location, range.length)
        {
            Ok(bytes) => {
                let current_selection = (!bytes.is_empty()).then_some(bytes);
                if guard == ReplaceGuard::Snapshot
                    && current_selection.as_ref() != expected_selection
                {
                    return Err(PlatformError::Changed);
                }
                let start = range.location as usize;
                let end = start + range.length as usize;
                Ok(Some(start..end))
            }
            Err(err) => {
                if guard == ReplaceGuard::Snapshot {
                    Err(err.into())
                } else {
                    // Undo (`ReplaceGuard::TextOnly`) only requires the text to match;
                    // ignore an unplaceable cursor range rather than blocking Undo.
                    Ok(None)
                }
            }
        },
        None => {
            if guard == ReplaceGuard::Snapshot && expected_selection.is_some() {
                return Err(PlatformError::Changed);
            }
            Ok(None)
        }
    }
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

#[derive(Default)]
struct EditProjection {
    original_end: usize,
    updated_end: usize,
}

impl EditProjection {
    // The edits are validated in ascending order against the original text.
    fn next_range(&mut self, edit: &Correction) -> Range<usize> {
        let start = self.updated_end + (edit.range.start - self.original_end);
        self.original_end = edit.range.end;
        self.updated_end = start + edit.replacement.len();
        start..start + edit.range.len()
    }
}

fn best_effort_restore_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    expected_text: &str,
    range: Range<usize>,
) {
    let Ok(verified) = target.verify(adapter) else {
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
    if read_selected_range(adapter.backend(), verified.element).ok() == Some(Some(target_range)) {
        return;
    }
    if target.verify(adapter).is_err() || target.gate.admit().is_err() {
        return;
    }
    let _ = adapter
        .backend()
        .set_selected_text_range(verified.element, target_range);
}

fn best_effort_restore_raw_selection<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    expected_text: &str,
    expected_current: Utf16Range,
    original: Utf16Range,
) {
    if original == expected_current
        || offsets::cf_range_to_bytes(expected_text, original.location, original.length).is_err()
    {
        return;
    }
    let Ok(verified) = target.verify(adapter) else {
        return;
    };
    if read_current_text(adapter.backend(), verified.element)
        .ok()
        .as_deref()
        != Some(expected_text)
    {
        return;
    }
    if read_selected_range(adapter.backend(), verified.element).ok() != Some(Some(expected_current))
    {
        return;
    }
    if target.verify(adapter).is_err() || target.gate.admit().is_err() {
        return;
    }
    let _ = adapter
        .backend()
        .set_selected_text_range(verified.element, original);
}

fn check_current_text<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    element: &B::Element,
    expected: &str,
) -> PlatformResult<()> {
    target.verify(adapter)?;
    if read_current_text(adapter.backend(), element)? != expected {
        return Err(PlatformError::Changed);
    }
    target.verify(adapter)?;
    Ok(())
}

fn replace_by_selected_text<B: AxBackend>(
    adapter: &MacAdapter<B>,
    target: &WriteTarget<'_, B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
    initial_raw_range: Option<Utf16Range>,
    mut saved_range: Option<Range<usize>>,
    mut selected_text_settable: bool,
) -> RangeAttempt {
    let backend = adapter.backend();
    let mut window = request.expected.text.clone();
    let mut applied = 0usize;
    let mut wrote_any = false;
    let mut projection = EditProjection::default();
    let mut web_selection = initial_raw_range;

    for correction in request.edits {
        let Range { start, end } = projection.next_range(correction);

        if window[start..end] == correction.replacement {
            applied += 1;
            continue;
        }

        let (loc, len) = match offsets::bytes_to_cf_range(&window, start..end) {
            Ok(pair) => pair,
            Err(err) => {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, err.into()));
            }
        };
        let target_range = Utf16Range {
            location: loc,
            length: len,
        };
        let utf16_start = loc as usize;
        let utf16_end = utf16_start + len as usize;
        let inserted_utf16 = offsets::utf16_len(&correction.replacement);

        let before_selection = if verified.web_editor {
            let previous = web_selection.ok_or(PlatformError::Unsupported);
            previous.and_then(|previous| {
                check_web_state(adapter, target, verified.element, (&window, previous), None)
            })
        } else {
            check_current_text(adapter, target, verified.element, &window)
        };
        if let Err(error) = before_selection {
            return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
        }

        if let Err(error) = target.gate.admit() {
            return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
        }
        let response = backend.set_selected_text_range(verified.element, target_range);
        if response != AttrResult::Value(())
            && !wrote_any
            && let Some(original) = initial_raw_range
        {
            best_effort_restore_raw_selection(adapter, target, &window, target_range, original);
        }
        match response {
            AttrResult::Value(()) => {}
            AttrResult::Missing => {
                if !wrote_any && !verified.web_editor {
                    return RangeAttempt::FallbackToAxValue {
                        selection_mutated: None,
                    };
                }
                return RangeAttempt::Done(finish_definite_error(
                    applied,
                    wrote_any,
                    PlatformError::Unsupported,
                ));
            }
            AttrResult::Denied => {
                return RangeAttempt::Done(finish_definite_error(
                    applied,
                    wrote_any,
                    PlatformError::AccessDenied,
                ));
            }
            AttrResult::Error => {
                return RangeAttempt::Done(finish_definite_error(
                    applied,
                    wrote_any,
                    PlatformError::Unavailable,
                ));
            }
        }

        if verified.web_editor {
            if let Err(error) = check_web_state(
                adapter,
                target,
                verified.element,
                (&window, target_range),
                web_selection.map(|previous| (window.as_str(), previous)),
            ) {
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
                    }));
                }
                Ok(Some(_)) => {
                    return RangeAttempt::Done(finish_definite_error(
                        applied,
                        wrote_any,
                        PlatformError::Changed,
                    ));
                }
                Err(error) => {
                    return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
                }
            }
        }

        let mut next_window = window.clone();
        next_window.replace_range(start..end, &correction.replacement);
        let end_caret = Utf16Range {
            location: loc + inserted_utf16 as isize,
            length: 0,
        };

        let mut use_keys = !selected_text_settable;
        if selected_text_settable {
            if let Err(error) = target.verify(adapter).and_then(|_| target.gate.admit()) {
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
            let response = backend.set_selected_text(verified.element, &correction.replacement);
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
            let actual = target
                .verify(adapter)
                .and_then(|_| read_current_text(backend, verified.element))
                .and_then(|actual| target.verify(adapter).map(|_| actual));
            let actual = match actual {
                Ok(text) => text,
                Err(error) => {
                    return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(applied, error)));
                }
            };

            if actual != next_window {
                match response {
                    AttrResult::Missing if actual == window && verified.web_editor => {
                        use_keys = true;
                    }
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
        }

        if use_keys {
            if let Err((error, posted)) = replace_by_key(
                adapter,
                target,
                verified.element,
                window.clone(),
                start..end,
                target_range,
                &correction.replacement,
            ) {
                if posted {
                    return RangeAttempt::Done(Ok(ReplaceOutcome::unconfirmed(applied, error)));
                }
                if error == PlatformError::Unsupported
                    && !wrote_any
                    && let Some(original) = initial_raw_range
                {
                    best_effort_restore_raw_selection(
                        adapter,
                        target,
                        &window,
                        target_range,
                        original,
                    );
                }
                return RangeAttempt::Done(finish_definite_error(applied, wrote_any, error));
            }
            selected_text_settable = false;
        }

        web_selection = Some(end_caret);
        window = next_window;
        applied += 1;
        wrote_any = true;
        saved_range = adjust_utf16_range(saved_range, utf16_start..utf16_end, inserted_utf16);
    }

    if wrote_any && let Some(restored) = saved_range {
        if verified.web_editor {
            if let (Some(current), Some(restored)) =
                (web_selection, usize_range_to_utf16(&restored))
            {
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
    target: &WriteTarget<'_, B::Element>,
    verified: &VerifiedTarget<'_, B::Element>,
    request: &GuardedReplace<'_>,
    initial_raw_range: Option<Utf16Range>,
    mut saved_range: Option<Range<usize>>,
    range_settable: bool,
    selection_mutated: Option<Utf16Range>,
) -> PlatformResult<ReplaceOutcome> {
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
        return Err(PlatformError::Unsupported);
    }

    let updated = request.updated_text()?;

    // Compute the adjusted caret/selection across the whole batch in UTF-16 units.
    if saved_range.is_some() {
        let mut sim = request.expected.text.clone();
        let mut projection = EditProjection::default();
        for correction in request.edits {
            let Range { start, end } = projection.next_range(correction);
            if sim[start..end] == correction.replacement {
                continue;
            }
            let (loc, len) = offsets::bytes_to_cf_range(&sim, start..end)?;
            let utf16_start = loc as usize;
            let utf16_end = utf16_start + len as usize;
            let inserted_utf16 = offsets::utf16_len(&correction.replacement);
            saved_range = adjust_utf16_range(saved_range, utf16_start..utf16_end, inserted_utf16);
            sim.replace_range(start..end, &correction.replacement);
        }
    }

    // Re-verify focus, security, text, and selection immediately before writing AXValue.
    target.verify(adapter)?;
    let current_text = read_current_text(backend, verified.element)?;
    if current_text != request.expected.text {
        return Err(PlatformError::Changed);
    }
    if let Some(expected_sel) = selection_mutated {
        if read_selected_range(backend, verified.element)? != Some(expected_sel) {
            return Err(PlatformError::Changed);
        }
    } else if request.guard == ReplaceGuard::Snapshot {
        let current_raw = read_selected_range(backend, verified.element)?;
        let _ = check_initial_selection(
            &current_text,
            current_raw,
            request.expected.selection.as_ref(),
            ReplaceGuard::Snapshot,
        )?;
    }
    target.verify(adapter)?;
    target.gate.admit()?;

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
        return Err(PlatformError::AccessDenied);
    }

    if let Err(err) = target.verify(adapter) {
        return Ok(ReplaceOutcome::unconfirmed(0, err));
    }
    let actual = match read_current_text(backend, verified.element) {
        Ok(text) => text,
        Err(err) => return Ok(ReplaceOutcome::unconfirmed(0, err)),
    };
    if let Err(err) = target.verify(adapter) {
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
            Err(PlatformError::Unsupported)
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
    error: PlatformError,
) -> PlatformResult<ReplaceOutcome> {
    if !wrote_any {
        Err(error)
    } else {
        Ok(ReplaceOutcome {
            applied,
            error: Some(error),
            unconfirmed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        future::Future,
        ops::Range,
        sync::{Arc, Mutex, mpsc},
        task::{Context, Poll},
        time::Duration,
    };

    use gram_core::{
        Correction,
        platform::{
            FieldId, GuardedReplace, PlatformError, PlatformResult, ReplaceGuard, ReplaceOutcome,
            TextSnapshot,
        },
    };

    use crate::{
        adapter::{AttrResult, AxBackend, MacAdapter, RunningApp, Utf16Range},
        offsets,
        write::MAX_KEY_UNITS,
    };

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        FocusedElement,
        ValueString,
        SelectedTextRange,
        IsSelectedTextRangeSettable,
        IsSelectedTextSettable,
        SetSelectedTextRange(Utf16Range),
        SetSelectedText(String),
        SetValueString(String),
    }

    type Hook = Box<dyn FnOnce(&mut FakeState) + Send>;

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
        fail_first_set_range: Option<(AttrResult<()>, bool /* mutate_anyway */)>,
        /// Custom behavior for `set_selected_text` (per call index, 0-based).
        selected_text_calls: usize,
        fail_selected_text_at: Option<(usize, AttrResult<()>, bool /* mutate_anyway */)>,
        /// Custom behavior for `set_value_string`.
        set_value_result: Option<(AttrResult<()>, Option<String> /* override_value */)>,
        /// Hooks triggered at exact points in the write lifecycle.
        on_initial_value_read: Option<Hook>,
        on_after_set_range: Option<(usize, Hook)>,
        set_range_calls: usize,
        on_after_selected_text: Option<(usize, Hook)>,
        on_before_set_value: Option<Hook>,
        on_after_set_value: Option<Hook>,
        on_before_key_admission: Option<Hook>,
        key_events: usize,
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
                fail_first_set_range: None,
                selected_text_calls: 0,
                fail_selected_text_at: None,
                set_value_result: None,
                on_initial_value_read: None,
                on_after_set_range: None,
                set_range_calls: 0,
                on_after_selected_text: None,
                on_before_set_value: None,
                on_after_set_value: None,
                on_before_key_admission: None,
                key_events: 0,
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

    impl AxBackend for FakeBackend {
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
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.selection.clone())
        }

        fn set_selected_text_range(&self, element: &u64, range: Utf16Range) -> AttrResult<()> {
            let mut s = self.state();
            let call_idx = s.set_range_calls;
            s.set_range_calls += 1;
            s.calls.push(Call::SetSelectedTextRange(range));
            let (response, mutate) = s
                .fail_first_set_range
                .take()
                .unwrap_or((AttrResult::Value(()), true));
            if mutate && !s.ignore_set_range {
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
            response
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
            units: &[u16],
            admit: impl FnOnce() -> PlatformResult<()>,
        ) -> PlatformResult<()> {
            let mut state = self.state();
            assert_eq!(pid, 4242);
            assert_eq!(state.focused, AttrResult::Value(*element));
            assert!(units.len() <= MAX_KEY_UNITS);
            if let Some(hook) = state.on_before_key_admission.take() {
                hook(&mut state);
            }
            let inserted = String::from_utf16(units).expect("must not split a surrogate pair");
            let node = state.nodes.get_mut(element).unwrap();
            let AttrResult::Value(selection) = node.selection else {
                panic!("a key requires a confirmed selection or caret");
            };
            assert!(!units.is_empty() || selection.length != 0);
            let AttrResult::Value(current) = &mut node.value else {
                panic!("a key requires readable text");
            };
            let bytes = offsets::cf_range_to_bytes(current, selection.location, selection.length)
                .expect("valid selection");
            admit()?;
            current.replace_range(bytes, &inserted);
            node.selection = AttrResult::Value(Utf16Range {
                location: selection.location + units.len() as isize,
                length: 0,
            });
            state.key_events += 1;
            if let Some(hook) = state.on_after_key.take() {
                hook(&mut state);
            }
            Ok(())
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

    fn write_word(
        adapter: &MacAdapter<FakeBackend>,
        field: &FieldId,
        snapshot: &TextSnapshot,
        gate: &super::WriteGate,
    ) -> PlatformResult<ReplaceOutcome> {
        adapter.replace_cancellable(
            GuardedReplace {
                field,
                expected: snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &[Correction::new(0..3, "the")],
            },
            gate,
        )
    }

    #[test]
    fn dropping_polled_replace_cannot_leave_a_queued_write() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let backend = FakeBackend::new("AXTextField", "teh cat", Some((0, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        backend.clear_calls();
        let (occupied, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            occupied.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();

        let first_poll = {
            let _guard = runtime.enter();
            let mut replace = std::pin::pin!(crate::run_ax_write(move |gate| {
                write_word(&adapter, &field, &snapshot, gate)
            }));
            replace
                .as_mut()
                .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
        };
        release.send(()).unwrap();
        runtime.block_on(blocker).unwrap();
        // The pool has one worker. This drains any queued replacement before the assertion.
        runtime.block_on(runtime.spawn_blocking(|| ())).unwrap();

        assert_eq!(first_poll, Poll::Pending);
        assert!(backend.calls().is_empty(), "queued work ran after drop");
        assert_eq!(backend.text(), "teh cat");
    }

    fn cancel_stalled_replace(
        backend: &FakeBackend,
        stall: impl FnOnce(&mut FakeState, Hook),
    ) -> PlatformResult<ReplaceOutcome> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        stall(
            &mut backend.state(),
            Box::new(move |_| {
                entered.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(10)).unwrap();
            }),
        );
        let (finished, result) = mpsc::channel();
        let replace = runtime.spawn(crate::run_ax_write(move |gate| {
            let outcome = write_word(&adapter, &field, &snapshot, gate);
            finished.send(outcome).unwrap();
            outcome
        }));
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let (stopped, shutdown) = mpsc::channel();
        let shutdown_thread = std::thread::spawn(move || {
            replace.abort();
            let outcome = runtime.block_on(replace);
            runtime.shutdown_timeout(Duration::from_millis(20));
            stopped.send(outcome).unwrap();
        });
        let stopped_while_paused = shutdown.recv_timeout(Duration::from_secs(5));
        release.send(()).unwrap();
        shutdown_thread.join().unwrap();
        assert!(stopped_while_paused.unwrap().unwrap_err().is_cancelled());
        result.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn shutdown_during_a_pre_write_read_prevents_range_and_value_writes() {
        for (range_settable, stale_focus) in [(true, false), (false, false), (false, true)] {
            let backend = FakeBackend::new("AXTextField", "teh cat", Some((4, 3)));
            let outcome = cancel_stalled_replace(&backend, |state, pause| {
                state.nodes.get_mut(&3).unwrap().range_settable = AttrResult::Value(range_settable);
                // Let the initial snapshot check finish. Pause the next value read,
                // immediately before the range setter or the whole-value fallback.
                state.on_initial_value_read = Some(Box::new(move |state| {
                    state.on_initial_value_read = Some(Box::new(move |state| {
                        pause(state);
                        if stale_focus {
                            state.focused = AttrResult::Missing;
                        }
                    }));
                }));
            });
            assert_eq!(outcome, Err(PlatformError::Unavailable));
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.text(), "teh cat");
        }
    }

    #[test]
    fn cancellation_during_a_setter_prevents_restore_and_fallback() {
        let backend = FakeBackend::new("AXTextField", "teh cat", Some((4, 3)));
        let outcome = cancel_stalled_replace(&backend, |state, pause| {
            state.fail_first_set_range = Some((AttrResult::Missing, true));
            state.on_after_set_range = Some((0, pause));
        });
        assert_eq!(outcome, Err(PlatformError::Unavailable));
        let attempted = Utf16Range {
            location: 0,
            length: 3,
        };
        assert_eq!(
            backend.write_calls(),
            [Call::SetSelectedTextRange(attempted)]
        );
        assert_eq!(backend.text(), "teh cat");
        assert_eq!(backend.selection(), Some(attempted));
    }

    #[test]
    fn cancellation_before_key_admission_prevents_posting() {
        let backend = FakeBackend::web_editor("teh cat");
        let outcome = cancel_stalled_replace(&backend, |state, pause| {
            state.on_before_key_admission = Some(pause);
        });
        assert_eq!(outcome, Err(PlatformError::Unavailable));
        assert_eq!(backend.state().key_events, 0);
        assert_eq!(backend.text(), "teh cat");
    }

    #[test]
    fn replace_completes_on_a_current_thread_runtime_and_without_tokio() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for runtime in [Some(runtime), None] {
            let backend = FakeBackend::new("AXTextField", "teh cat", Some((0, 0)));
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
            let replace =
                crate::run_ax_write(move |gate| write_word(&adapter, &field, &snapshot, gate));
            let outcome = match runtime {
                Some(runtime) => runtime.block_on(replace),
                None => futures::executor::block_on(replace),
            };
            assert_eq!(outcome, Ok(ReplaceOutcome::complete(1)));
            assert_eq!(backend.text(), "the cat");
        }
    }

    #[test]
    fn failed_first_range_set_restores_only_the_exact_attempted_selection() {
        let original = Utf16Range {
            location: 4,
            length: 0,
        };
        let attempted = Utf16Range {
            location: 0,
            length: 3,
        };
        let moved = Utf16Range {
            location: 5,
            length: 0,
        };
        for (mutate, replacement_range, expected, restore) in [
            (true, None, original, true),
            (false, None, original, false),
            (true, Some(moved), moved, false),
        ] {
            let backend = FakeBackend::new("AXTextField", "teh cat", Some((4, 0)));
            let adapter = MacAdapter::new(backend.clone());
            backend.state().fail_first_set_range = Some((AttrResult::Error, mutate));
            if let Some(range) = replacement_range {
                backend.state().on_after_set_range = Some((
                    0,
                    Box::new(move |state| {
                        state.nodes.get_mut(&3).unwrap().selection = AttrResult::Value(range);
                    }),
                ));
            }

            let (field, snapshot) = focus_and_read(&adapter);
            assert_eq!(
                write_word(&adapter, &field, &snapshot, &super::WriteGate::default()),
                Err(PlatformError::Unavailable)
            );
            assert_eq!(backend.text(), "teh cat");
            assert_eq!(backend.selection(), Some(expected));
            let mut writes = vec![Call::SetSelectedTextRange(attempted)];
            if restore {
                writes.push(Call::SetSelectedTextRange(original));
            }
            assert_eq!(backend.write_calls(), writes);
        }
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
        // Case 1: AXSelectedText not settable -> AXValue adjusts the caret for both edits.
        let original = "😀 teh foxx";
        let backend = FakeBackend::new("AXTextField", original, Some((11, 0)));
        backend
            .state()
            .nodes
            .get_mut(&3)
            .unwrap()
            .selected_text_settable = AttrResult::Value(false);
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);

        let edits = [
            Correction::new(word(original, "teh"), "their"),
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
        assert_eq!(outcome, ReplaceOutcome::complete(2));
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
    fn missing_first_range_restores_selection_before_value_fallback() {
        let backend = FakeBackend::new("AXTextField", "teh cat", Some((4, 3)));
        let adapter = MacAdapter::new(backend.clone());
        backend.state().fail_first_set_range = Some((AttrResult::Missing, true));

        let (field, snapshot) = focus_and_read(&adapter);
        assert_eq!(
            write_word(&adapter, &field, &snapshot, &super::WriteGate::default()),
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(backend.text(), "the cat");
        assert_eq!(
            backend.write_calls(),
            [
                Call::SetSelectedTextRange(Utf16Range {
                    location: 0,
                    length: 3
                }),
                Call::SetSelectedTextRange(Utf16Range {
                    location: 4,
                    length: 3
                }),
                Call::SetValueString("the cat".into()),
                Call::SetSelectedTextRange(Utf16Range {
                    location: 4,
                    length: 3
                }),
            ]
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
        assert_eq!(backend.text(), "the fo");
        assert_eq!(
            backend.write_calls(),
            vec![Call::SetValueString("the fox".into())]
        );
    }

    #[test]
    fn web_fallback_refuses_line_breaks_before_writing() {
        for replacement in ["a\nb", "a\rb", "a\t b", "a\u{2028}b", "a\u{2029}b"] {
            let backend = FakeBackend::web_editor("teh fox");
            let adapter = MacAdapter::new(backend.clone());
            let (field, snapshot) = focus_and_read(&adapter);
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
            assert!(backend.write_calls().is_empty());
            assert_eq!(backend.text(), "teh fox");
        }
    }

    #[test]
    fn web_fallback_checks_each_chunk_and_stops_on_focus_or_text_change() {
        for hook in [
            (|s: &mut FakeState| s.focused = AttrResult::Value(2)) as fn(&mut FakeState),
            |s| s.nodes.get_mut(&3).unwrap().value = AttrResult::Value("user typed".into()),
        ] {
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
                Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Changed))
            );
            assert_eq!(backend.state().key_events, 1);
        }
    }

    #[test]
    fn web_fallback_applies_unicode_and_deletion_without_overwriting_the_field() {
        let backend = FakeBackend::web_editor("😀 teh fox");
        let adapter = MacAdapter::new(backend.clone());
        let (field, snapshot) = focus_and_read(&adapter);
        let replacement = "abcdefghijklmnopqrs😀";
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
        assert_eq!(backend.state().key_events, 3);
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
