# How gram writes text on macOS

gram changes a focused field through the macOS Accessibility API (`AXUIElement` in
`ApplicationServices`). Like AT-SPI on Linux ([`docs/linux-writes.md`](linux-writes.md)),
macOS Accessibility has no atomic "check the text, then write" operation. The guarded
write state machine lives in `crates/gram-macos/src/write.rs`, behind the portable
`AxBackend` seam in `crates/gram-macos/src/adapter.rs` and the native FFI backend in
`crates/gram-macos/src/sys.rs`.

## Write methods

| Strategy | When used | Accessibility calls |
| --- | --- | --- |
| Range replace (preferred) | Both `AXSelectedTextRange` and `AXSelectedText` are settable | Per edit, in ascending offset order: `AXUIElementSetAttributeValue(AXSelectedTextRange)` with a UTF-16 `CFRange`, then `AXUIElementSetAttributeValue(AXSelectedText)` with the replacement string |
| Web editor keyboard fallback | A known Chromium or Electron web editor accepts `AXSelectedTextRange` and `AXSelectedText` is unavailable or explicitly unsupported | `CGEventKeyboardSetUnicodeString` and `CGEventPostToPid` with cleared modifiers. A deletion sends Backspace over the verified selection. |
| Whole-value fallback | Outside the Chromium or Electron web editor path, when the range write is unavailable before any text changed | One `AXUIElementSetAttributeValue(AXValue)` with the full updated text |

Range replace edits one Correction at a time in ascending offset order so formatting,
embedded objects (`U+FFFC`) outside the edited spans, and the app's native undo history
stay intact, and so multi-edit batches support exact prefix partial-apply.

Whole-value fallback runs only when zero edits have been written to the field and only
when the field contains no `U+FFFC` embedded-object placeholder. Once the first edit of a
batch has been written in range mode, a later refusal stops the batch with partial-apply
rather than switching to whole-value `AXValue`.

The keyboard fallback requires a readable value and selection. It refuses to
type line breaks, tabs or other control characters and to delete a line break.
Each event carries up to 20 UTF-16 units. gram reads the value and selection
before and after each event. If the editor shows a different state, gram stops.
A partly typed Correction cannot count toward Undo. An ambiguous AX write
stops the batch without sending keys.

## Guards and privacy invariants

Every write path runs the same fail-closed checks:

1. **Target & focus identity:** Unknown or stale `FieldId`s fail with
   `PlatformError::Changed` before any Accessibility call.
2. **Secure fields & Secure Event Input:** Password targets (`is_password == true`),
   active `IsSecureEventInputEnabled()`, untrusted processes (`AXIsProcessTrusted() == false`),
   cross-PID elements, and any element with `AXSecureTextField` or `AXPasswordField` role,
   subrole, or `AXParent` ancestry fail closed with `PlatformError::AccessDenied` with
   zero content reads and zero writes.
3. **Snapshot comparison before write:** `AXValue` (and `AXSelectedTextRange` when
   `ReplaceGuard::Snapshot` is set) is re-read and compared against `expected` before any
   write. Undo uses `ReplaceGuard::TextOnly` so a moved caret or selection does not block
   Undo, while any text edit refuses Undo with `PlatformError::Changed`.
4. **Re-verification between select and replace:** In range mode, after setting
   `AXSelectedTextRange` and before writing `AXSelectedText`, gram re-verifies focus and
   secure-input state, confirms `AXValue` is still unchanged, and confirms
   `AXSelectedTextRange` actually landed on the requested UTF-16 `CFRange`. If focus moved,
   Secure Event Input activated, text changed, or selection jumped elsewhere, gram stops
   before calling `AXSelectedText`.
5. **Post-write confirmation:** After each write, gram re-verifies focus and secure-input
   state before reading `AXValue` back (so a sudden switch to a password field never reads
   from it), then checks that `AXValue` equals the expected post-edit text.
6. **UTF-16 offsets & line breaks:** All `CFRange` offsets are converted through
   `crates/gram-macos/src/offsets.rs`, rejecting negative values, overflows, out-of-bounds
   offsets, and split UTF-16 surrogate pairs. Single-line roles (`AXTextField`,
   `AXSearchField`, `AXComboBox`) reject `\n` and `\r` in replacements; multiline
   `AXTextArea` allows them. Embedded-object placeholders (`U+FFFC`) are never deleted,
   replaced, or inserted.
7. **No clipboard:** The macOS clipboard (`NSPasteboard`) is never touched.

## What a write reports

`MacPlatform::replace` obeys the same `ReplaceOutcome` contract as Linux
([`docs/linux-writes.md`](linux-writes.md#what-a-write-reports)):

| Result | Meaning |
| --- | --- |
| `Err(..)` | None of the edits is in the field: gram sent nothing, the OS denied Accessibility, or the app returned an explicit attribute-unsupported refusal and `AXValue` still holds the original text. |
| `Ok(ReplaceOutcome { error: None, .. })` | gram confirmed every edit in `AXValue` and best-effort restored the adjusted caret or selection. |
| `Ok(ReplaceOutcome { applied, error: Some(..), unconfirmed: false })` | gram confirmed the first `applied` edits in ascending order and stopped before sending edit `applied + 1`. The selection can reflect the last range gram set. |
| `Ok(ReplaceOutcome { applied, error: Some(..), unconfirmed: true })` | Edit `applied + 1` was sent (or an IPC error/timeout left its delivery uncertain) and gram could not confirm the resulting text. |

`gram-core` builds Undo from the confirmed prefix (`0..applied`) only, and turns Undo
outcomes into the same notices as Linux ("Undo skipped. Text changed.", "Undo partly
applied.", "Undo could not be verified.").

## Cancellation and write limits

The daemon runs focus, read and replace calls on blocking workers. Dropping the caller
cancels its replace without waiting for a stalled Accessibility call. Before each
Accessibility setter or pair of key events, the worker checks cancellation after the
focus and text guards. This atomic check is the point at which the write can proceed.
If cancellation comes after the check, that operation can still reach macOS. gram
cannot recall a request or event that it already sent.

If the first call to set the selection fails, gram tries to restore the prior selection.
It requires a valid prior range, a writable field with unchanged text, and a current
range that exactly matches the range gram tried to set. A different range can come from
the control normalizing it or from the user moving the selection. Cancellation stops
further edits, fallback and selection restore. It can leave a selection that gram
already set.

Because macOS Accessibility cannot make "re-read and compare, then write" atomic across
processes, a keystroke typed in the instant between gram's pre-write check and
`AXUIElementSetAttributeValue` or event delivery can collide with the write. If the
read-back shows a mismatch, gram stops and reports an unconfirmed result.

If a control accepts a whole-value write and returns less text than gram sent, gram reports
`ReplaceOutcome::unconfirmed(0, PlatformError::Changed)`. It records no
confirmed edit for Undo, and the shorter text can remain in the field. The Linux backend
can confirm a rollback in its length-limit probe. macOS cannot tell from the read-back
whether the control truncated the value or the user edited it, so it leaves the value
as read.

## Verification

- **Portable CI checks (Linux + `macos-15`):** `crates/gram-macos/src/write.rs` unit tests
  and `crates/gram-macos/tests/core_replace.rs` + `core_privacy.rs` drive `MacAdapter` and
  `gram-core::Core` over fake `AxBackend` implementations (range replace, `AXValue`
  fallback, UTF-16 emoji/combining/CRLF math, caret/selection restoration, partial apply,
  changed-text refusal, Undo, Review, `U+FFFC`, and secure-field refusal).
  The web editor cases cover Unicode, deletions, line-break refusal, and
  focus or text changes between chunks.
  The fake backend also exercises cancellation with a busy worker pool, a stalled
  pre-write read, and a setter in progress. It checks first-range selection restore and
  a truncated whole-value write.
- **Live macOS AppKit check (requires a real Mac with Accessibility granted):**
  `cargo test -p gram-macos --test macos_ax -- --nocapture` exercises `MacPlatform::replace`
  and Undo against the native AppKit `examples/ax_fixture.rs` (`NSTextField`, `NSTextView`,
  and `NSSecureTextField`). Headless CI runners skip the live fixture tests when
  `AXIsProcessTrusted()` is false or WindowServer cannot activate the fixture window.
  Profiling Accessibility round trips per edit and checking that controls return the
  exact UTF-16 range gram sets still require a real Mac. Run both fixture tests with
  Accessibility granted and confirm that neither prints `SKIP:`.
- **Live Chromium and Electron:** See the [macOS app matrix](chromium-electron.md#macos)
  for browser and Electron checks pending on a maintainer's Mac.
