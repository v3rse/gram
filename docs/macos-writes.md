# How gram writes text on macOS

gram changes a focused field through the macOS Accessibility API (`AXUIElement` in
`ApplicationServices`). Like AT-SPI on Linux ([`docs/linux-writes.md`](linux-writes.md)),
macOS Accessibility has no atomic "check the text, then write" operation. The guarded
write state machine lives in `crates/gram-macos/src/write.rs`, behind the portable
`AxBackend` seam in `crates/gram-macos/src/adapter.rs` and the native FFI backend in
`crates/gram-macos/src/sys.rs`.

A repeated Fix keeps the target reserved for Undo while an Accessibility
worker looks up the focused element. Only the caller of the newest lookup
can publish a different field. A worker that finishes after cancellation
cannot replace the target. Gram rechecks the identified element, app and
secure-input state before reading. Every write still verifies the focused
element and expected text.

## Write methods

| Strategy | When used | Accessibility calls |
| --- | --- | --- |
| Accessibility range replace | Outside the web editor keyboard path, when both `AXSelectedTextRange` and `AXSelectedText` are settable | Per edit, in ascending offset order: `AXUIElementSetAttributeValue(AXSelectedTextRange)` with a UTF-16 `CFRange`, then `AXUIElementSetAttributeValue(AXSelectedText)` with the replacement string |
| Web editor keyboard write | A focused editable field has a same-process `AXWebArea` ancestor and accepts `AXSelectedTextRange` | `CGEventPostToPid` sends Unicode text or Backspace with cleared modifiers. Line breaks use Shift+Return in multiline fields. |
| Whole-value fallback | Outside the web editor keyboard path, when the range write is unavailable before any text changed | One `AXUIElementSetAttributeValue(AXValue)` with the full updated text |

Range replace edits one Correction at a time in ascending offset order so formatting,
embedded objects (`U+FFFC`) outside the edited spans, and the app's native undo history
stay intact, and so multi-edit batches support exact prefix partial-apply.

Whole-value fallback runs only when zero edits have been written to the field and only
when the field contains no `U+FFFC` embedded-object placeholder. Once the first edit of a
batch has been written in range mode, a later refusal stops the batch with partial-apply
rather than switching to whole-value `AXValue`.

### Web editor selections

Chrome and VS Code can report success for `AXSelectedText` without changing
the text. Firefox can flatten rich text when it replaces the whole field.
Gram chooses keys before the first edit based on the field's `AXWebArea`
ancestry. The app's bundle ID and [renderer activation](chromium-electron.md#macos)
do not select the write method. If selection fails, Gram stops.

In a multiline editor, `AXValue` can include a paragraph break that takes
no space in `AXSelectedTextRange`. Gram asks `AXStringForRange` for the
text in selection coordinates. Gram first requests the full UTF-16 length
of the value. If the editor reports a missing range, Gram shortens the
request by one unit at a time, up to eight probes in total.
Starting at the full length preserves trailing line breaks and avoids
a partial emoji at the end of a probe.
Before a multiline write, gram also probes a flat value once. If the range
string reveals an extra break, gram stops before selecting. A flat value
can still use direct offsets when the editor lacks this attribute.
Gram accepts only a match with the field value after omitted CR, LF,
NEL, line separator or paragraph separator characters. It never searches for the nearest copy of a word.
If both sides of a break share one caret position, Gram refuses an
insertion there or a deletion that needs that position for Undo.

Gram maps the user's selection into the snapshot and each Correction
back into selection coordinates. A web editor can change which paragraph
breaks count as positions when it rebuilds a paragraph. In a multiline field,
Gram reads `AXStringForRange` after each key and before the next edit.
The new map must place the caret at the end of the text Gram just typed.
Gram maps both ends of a selection and requires the range to map back to
the same span. A nonempty span must occupy at least one selection position.
Gram also uses the latest map to restore the selection, even after the
last break disappears.

### Paragraph starts

A selection can highlight the right letters and still start in the previous
block. For example, [Gecko maps a range to text markers](https://github.com/mozilla-firefox/firefox/blob/main/accessible/mac/mozTextAccessible.mm#L51-L62).
At a shared offset, [the first segment that reaches the offset wins](https://github.com/mozilla-firefox/firefox/blob/main/accessible/mac/GeckoTextMarker.mm#L74-L104).
Typing over that range can join the blocks. If Accessibility reports
`Done.i’ve` before the edit and `Done. I’ve` after it, the text and caret
can both match even when the editor loses a blank line.

In multiline web fields, gram compares `AXBoundsForRange` for the nearest
non-whitespace characters on either side of the edit start. A gap of at
least half the shorter character height counts as a blank line. Adjacent
lines can overlap by up to half that height.

For an explicit break, a visible line change or unavailable bounds, gram
places the caret at the end of the range. It selects backward one paragraph
at a time. Shift+Option+Up selects a run longer than 20 UTF-16 units only
when it starts immediately after an explicit break. For shorter runs and
partial paragraphs, gram uses Shift+Left once per grapheme. It also uses
Shift+Left to cross each separator that occupies a selection position.
A wrap, indentation or missing bounds cannot justify a paragraph jump.
Gram checks each movement and requires the exact range and selected text
before typing. It never retries a navigation key or switches to a forward
selection. A bare insertion or deletion at a measured line change stops
before typing because one direction would need a bare caret there.

Gram confirms the text and caret after every key, including leading spaces
and Shift+Return. To check a measured line change, gram needs a non-whitespace
character on the right. It can use an unchanged word after the selection.
Otherwise, it waits until a key supplies a character on that line. If neither
the replacement nor the rest of the line can supply one, gram refuses the
edit before typing.

Once the character is available, gram allows one frame for layout and
checks the separation again. If a blank line shrinks to a single break,
the gap disappears or the bounds become unreadable, gram reports
`ambiguous_boundary` and stops. A soft wrap can also trigger this guard.
When the editor exposes neither the break nor usable bounds, gram can
select backward but cannot independently confirm the document structure.
Undo uses the same checks.

### Multiline Rewrite and Undo

When the separators and blank lines match, gram edits the changed text
inside each paragraph. Otherwise, the first key replaces the verified
span, including any breaks in it. The remaining keys insert text at the
confirmed caret. Gram never sets the entire web field through `AXValue`.

Gram sends each new break as Shift+Return. It checks the Shift flag on
both key-down and key-up before posting either event. Plain Return can
send a chat message. Gram never posts it or embeds a break in a Unicode
text event. CRLF counts as one key. LF, CR, NEL, line separator and
paragraph separator each take one key. The editor must report the exact
requested separator. Gram rejects tabs and other control characters in
both directions before the first edit.

A Rewrite counts as one edit. Only a complete, confirmed passage can
arm gram's Cmd+Z. Undo uses the same rules to restore the original
paragraphs. A refused key or an unexpected change stops the write. Some
text can already have changed. Gram never resends a key or rolls back a write automatically.
If the write stops after a key, gram leaves Undo to the editor and shows
“Rewrite stopped. Use the editor’s Undo.”
See [ADR 0013](adr/0013-macos-web-paragraphs.md).

### Text keys and confirmation

Gram leaves an unchanged suffix and then a shared prefix in place when
both sides of the replacement still contain text. It keeps the wider
span if trimming it exposes a break at either edge. LLM Corrections keep
[the original quote style](rewrite.md#what-llm-corrections-leave-as-written).
To change `i’ve` to `I’ve`, Gram selects only the first letter. To change `workin` to
`working`, Gram selects the word and sends `working` in one key-down
and key-up pair. Each pair carries up to 20 UTF-16 units. Gram never
splits a surrogate pair between keys.

Some web editors replace straight quotes with smart quotes as they type.
For a write guarded by the original snapshot, Gram accepts a straight single
quote in place of `‘` or `’`, or a straight double quote in place of `“` or
`”`, in either direction. Only the current key can differ. The prefix,
suffix, number of characters, UTF-16 length and mapped caret must match.
Gram checks a key with quotes again after 25 ms if the first match comes
sooner. The editor can apply smart punctuation one frame later.

Gram uses the confirmed `AXValue` for the next key. The replacement can
now take a different number of UTF-8 bytes. Gram adjusts the following
ranges and returns the actual replacements in `ReplaceOutcome.normalized`
so Core builds Undo against the text the editor kept. A later change to
any quote fails the usual exact comparison. Undo itself stays exact.

Web editors can update `AXValue` and `AXSelectedTextRange` in either order.
After moving the selection or posting a key, Gram can start another poll
for up to 500 ms. If a poll finishes after that deadline, Gram still
accepts an exact match. It never starts another poll after the deadline.
While the selection moves, the text must stay unchanged. The old selection
can persist, or the caret can appear at either end of the old or requested
selection. Gram requires the exact requested selection before posting a key.

Some web editors report success but ignore `AXSelectedTextRange`. Gram waits
50 ms before it tries the same selection again. It waits another 100 ms
before a second and final retry. Both retries share the original 500 ms
deadline. Each requires a fresh poll that confirms the unchanged text,
the same focused web editor, Accessibility trust and inactive secure input.
The range must still match the old selection or a caret at either old edge.
A caret that reaches only an edge of the requested selection stops retries.
Gram keeps polling for an exact match and never retries a posted key.

After a key, Gram can see the old text, the deletion of the selected span,
or a prefix of the posted text. The surrounding text must match exactly.
For example, Gram selects `ever` in `evertime` and types `every` followed by
a space. The editor can briefly show `time` or `everytime`. Gram also waits
for one missing line break immediately after the complete insertion, as can
happen before a mail signature.

The old selection can remain or collapse at either end. Inside that span,
an intermediate caret must match the end of the visible prefix. Beyond the
old span, the caret can lead or lag the text at a character boundary in the
posted text.

Each poll rechecks focus, secure input and the field's `AXWebArea` ancestry.
Unrelated text or range changes stop the edit immediately. Gram continues
only when the full text, including any break, and the mapped caret match.
Only complete, confirmed Corrections count toward Undo.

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
4. **Re-verification between select and replace:** After setting
   `AXSelectedTextRange` and before writing text or sending a key, gram re-verifies focus and
   secure-input state, confirms `AXValue` is still unchanged, and confirms
   `AXSelectedTextRange` matches the requested UTF-16 `CFRange`. Gram also requires
   `AXSelectedText` to match the original slice exactly. A web selection can omit
   only the breaks that the full `AXStringForRange` map omits. If a control omits this
   attribute at a caret, Gram checks the empty range with `AXStringForRange`.
   A mismatch or failed read stops the edit without a whole-field retry.
5. **Post-write confirmation:** After each write, gram re-verifies focus and secure-input
   state before reading `AXValue` back (so a sudden switch to a password field never reads
   from it), then compares `AXValue` with the expected post-edit text. Only the
   [current web key](#text-keys-and-confirmation) allows quote substitutions.
6. **UTF-16 offsets & line breaks:** All `CFRange` offsets are converted through
   `crates/gram-macos/src/offsets.rs`, rejecting negative values, overflows, out-of-bounds
   offsets, and split UTF-16 surrogate pairs. Native multiline fields allow line breaks.
   Only multiline web fields (`AXTextArea`) can use Shift+Return. gram preserves embedded-object
   placeholders (`U+FFFC`) outside edits and refuses any edit that touches one.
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

The [diagnostic log](config.md#diagnostic-log) records a fixed reason for
each partial or unconfirmed write. `selection_timeout` means the editor
never confirmed the requested selection. `key_timeout` means gram sent a
key and could not confirm the resulting text and caret in time.
A selection timeout after an earlier paragraph of one Rewrite still
reports the whole Rewrite as unconfirmed.

## Known limit

Because macOS Accessibility cannot make "re-read and compare, then write" atomic across
processes, a keystroke typed in the instant between gram's pre-write check and
`AXUIElementSetAttributeValue` or event delivery can collide with the write. If the
read-back shows a mismatch, gram stops and reports an unconfirmed result.

## Verification

- **Portable CI checks (Linux + `macos-15`):** `crates/gram-macos/src/write.rs` unit tests
  and `crates/gram-macos/tests/core_replace.rs` + `core_privacy.rs` drive `MacAdapter` and
  `gram-core::Core` over fake `AxBackend` implementations (range replace, `AXValue`
  fallback, UTF-16 emoji/combining/CRLF math, caret/selection restoration, partial apply,
  changed-text refusal, Undo, Review, `U+FFFC`, and secure-field refusal).
  The web editor cases cover paragraph offsets, omitted Unicode separators,
  backward selections, lost blank lines with unchanged text and caret, mismatched selections,
  leading spaces and breaks across keys, mixed case, delayed smart quotes,
  six-key Rewrite and exact Undo,
  refusal of quote changes outside the current key, changes to paragraph offsets during Fix,
  temporary and permanent signature break loss, deletions, matching and changed
  paragraphs, refused breaks, single-use Rewrite Undo, Firefox Undo,
  exact Undo in an unlisted Electron app, staggered text and selection updates,
  partial insertions and an ignored seventh selection during a nine-edit Fix,
  bounded retries, timeout reasons, UTF-16 chunk boundaries and
  focus or text changes between keys. On macOS, a separate test reads the
  Unicode text, Return key code and flags from local Core Graphics events without posting them.
- **Live macOS AppKit check (requires a real Mac with Accessibility granted):**
  `cargo test -p gram-macos --test macos_ax -- --nocapture` exercises `MacPlatform::replace`
  and Undo against the native AppKit `examples/ax_fixture.rs` (`NSTextField`, `NSTextView`,
  and `NSSecureTextField`). Headless CI runners skip the live fixture tests when
  `AXIsProcessTrusted()` is false or WindowServer cannot activate the fixture window.
- **Live web editors:** See the [macOS app matrix](chromium-electron.md#macos)
  for browser and Electron checks pending on a maintainer's Mac.
