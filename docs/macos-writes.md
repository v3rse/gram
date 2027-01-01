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

## App identity, focus and location

`focused_app`, `open_apps` and `field_identity` use `NSWorkspace` and `NSRunningApplication` to identify the frontmost app and regular running apps without Accessibility calls. `NSWorkspace::frontmostApplication` identifies the active app. Use the bundle ID or the executable name for an unbundled app. Return `AccessDenied` without stable identity.

After the Blocklist check, verify the approved app and Secure Event Input before Accessibility calls. Confirm trust and query the process-scoped `AXFocusedUIElement`. Inspect only `AXRole`, `AXSubrole`, `AXEnabled` and whether the value or web selection is settable. Walk `AXParent` to `AXApplication`. Errors, cycles, secure ancestors and cross-process elements stop the read. Verify focus, editability and security before and after reading `AXValue` and `AXSelectedTextRange`. Convert UTF-16 to UTF-8 byte ranges through `offsets.rs`.

`locate` applies the same guards. Measure the field with `AXPosition` and `AXSize`, the window with `AXWindow` or the window server, and the caret with `AXBoundsForRange`. Recheck focus afterward. `notice_anchor` uses only the window server. See [geometry and focus watch](adr/0006-macos-platform-adapter.md#geometry-and-focus-watch).

In a tall editor, Accessibility can put an insertion point just above the first line.
If its bottom touches the field's top edge, gram asks for the previous character's rectangle.
Gram uses that character's right edge only when the character starts at the field's top and matches the caret's x position and height.
This lookup reads no text. It leaves selections and in-field carets alone.

`gram-ax-watch` creates, uses and releases each `AXObserver` on its own `CFRunLoop`. The last stream closing stops that thread. `WatchHub` rejects old observer generations and background text changes. It tracks `AXFocusedUIElementChanged`, `AXFocusedWindowChanged` and `AXValueChanged`. A verified `focus()` repairs the tracked element only if no intervening focus event arrived.

`keytap.rs` limits `CGEventTap` to requested keys in the focused editor process. A worker verifies focus metadata. The tap uses cached focus, frontmost process, secure input and deadline. It never waits on Accessibility. After a write it can catch Cmd+Z once. See [the capture rules](adr/0014-macos-card-key-capture.md).

The tap thread checks both port validity and capture status between run loop
slices of up to 40 ms. A valid port can stop delivering keys without a
disable notification. Only an explicit timeout allows gram to enable the same
tap again. Otherwise, a disabled tap closes the key stream. Rewrite checks
the tap again before it renews the deadline for a new Tone or a completed preview.

## Write methods

Core passes the original flow through `replace_for_flow` for both Apply and Undo. Choose the method before trimming shared text. See [ADR 0015](adr/0015-macos-atomic-web-paste.md).

| Strategy | When used | Accessibility calls |
| --- | --- | --- |
| Accessibility range replace | Outside the web editor keyboard path, when both `AXSelectedTextRange` and `AXSelectedText` are settable | Per edit, in ascending offset order: `AXUIElementSetAttributeValue(AXSelectedTextRange)` with a UTF-16 `CFRange`, then `AXUIElementSetAttributeValue(AXSelectedText)` with the replacement string |
| Web paste | A web Rewrite, its Undo, a replacement longer than 20 UTF-16 units, or a break on either side of the edit | One plain-text item on `NSPasteboard` and one Cmd+V pair through `CGEventPostToPid` |
| Web text key | A short single-line Correction, or an empty replacement | One Unicode key pair or Backspace with cleared modifiers |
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
Gram chooses keyboard input before the first edit based on the field's `AXWebArea`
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

When a selection reaches an empty paragraph at the end of the field,
`AXSelectedTextRange` can count a final break that `AXSelectedText` omits.
Gram checks the selection the same way when it reads the passage and
before it writes. It leaves trailing breaks outside the passage only if
`AXSelectedText` matches the remaining nonempty text exactly, including
any omissions proven by the paragraph map. If both attributes include
the break, it stays selected. A change to that selection stops Rewrite.
The full field must still match, including every trailing break.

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

For an explicit break before the selection, a visible line change or unavailable
bounds, gram places the caret at the end of the range. It selects backward one paragraph
at a time. Shift+Option+Up selects a run longer than 20 UTF-16 units only
when it starts immediately after an explicit break. For shorter runs and
partial paragraphs, gram uses Shift+Left once per grapheme. It also uses
Shift+Left to cross each separator that occupies a selection position.
A wrap, indentation or missing bounds cannot justify a paragraph jump.
Gram checks each movement and requires the exact range and selected text
before typing. It never retries a navigation key or changes direction.
A bare insertion or deletion at a measured line change stops
before typing because one direction would need a bare caret there.

Gram confirms the text and caret after each edit. To measure a line change,
gram needs a non-whitespace character on the right. It can use the first
visible character after leading spaces and breaks or an unchanged word
after the selection. If neither can supply a character, gram refuses the edit.

Once the character is available, gram allows one frame for layout and
checks the separation again. If a blank line shrinks to a single break,
the gap disappears or the bounds become unreadable, gram reports
`ambiguous_boundary` and stops. A soft wrap can also trigger this guard.
When the editor exposes neither the break nor usable bounds, gram can
select backward but cannot independently confirm the document structure.
Undo uses the same checks.

### Short Corrections at paragraph ends

A web editor can collapse every range that ends just before a break.
For example, Fix keeps `all` in `allday` and needs to select `day` before
an email signature. Repeating the same range can leave the caret on the
blank line below the word.

For a short inline Correction before an explicit break, gram places the
caret at the start of the text to replace. It presses Shift+Right once per
grapheme. This applies to single-line replacements with up to 20 UTF-16
units on each side. Paragraph starts keep the backward selection above.
Gram confirms each movement against the unchanged text. It requires the
exact range and selected text before it types ` day.`. Undo uses the same
checks to replace ` day.` with `day`. Neither selection includes the break.

### Multiline Rewrite and Undo

A web editor can show a blank line between paragraphs but report only one
LF in `AXValue`. Before Rewrite, gram measures the first 32 single LFs
between nonblank lines in the passage. This bounds the number of Accessibility
calls. Gram uses the [paragraph start](#paragraph-starts) gap threshold
and maps both characters into selection coordinates. A measured blank line
adds one LF to the plain text for the Provider and the Undo paste.
Adjacent lines, missing bounds, later breaks and explicit blank lines keep
their original separators. Gram never infers a break from a wrap alone.

The field snapshot and selection stay in the original coordinates. After
Accept, Undo checks the exact value the editor kept, even when the editor
reports the pasted blank line as one LF again.

Core identifies a Rewrite and its Undo even when the passage is short.
Gram replaces the entire verified selection in one paste. It also pastes a
Correction if either side contains a break or the replacement exceeds
20 UTF-16 units. An empty replacement uses one Backspace instead.
Gram never sends Return or Shift+Return. It rejects tabs and other control
characters in both directions. Only multiline fields accept breaks.

After the focus, privacy and selection checks, gram saves every item,
type identifier and byte from the general pasteboard. A failed read or
changed owner stops the edit. Gram rechecks the field before clearing
the clipboard. It publishes only UTF-8 text and the three empty markers
listed in [ADR 0015](adr/0015-macos-atomic-web-paste.md). It checks the
selection and ownership again and posts one layout-aware Cmd+V pair
to the verified process. The editor decides how to format paragraphs
and record native Undo.

The [pasteboard guard](../crates/gram-macos/src/pasteboard.rs) restores
the original items immediately on confirmation. An unconfirmed shortcut
gets another 50 ms for delivery. The guard also runs on errors, focus
loss, timeout and panic unwinding. It checks the change count before
restoring so a newer copy wins. Clipboard managers can ignore the markers.
A crash or a system error can prevent restoration.

Only a complete, confirmed Rewrite arms gram's Cmd+Z. Gram never resends
a key or rolls back a write automatically. If confirmation fails after
sending the key, gram leaves Undo to the editor and shows
“Rewrite stopped. Use the editor’s Undo.”

### Text keys and confirmation

For a short Correction, gram leaves an unchanged suffix and then a shared prefix in place when
both sides of the replacement still contain text. It keeps the wider
span if trimming it exposes a break at either edge. LLM Corrections keep
[the original quote style](rewrite.md#what-llm-corrections-leave-as-written).
To change `i’ve` to `I’ve`, Gram selects only the first letter. To change `workin` to
`working`, Gram selects the word and sends `working` in one key-down
and key-up pair. Each pair carries up to 20 UTF-16 units.

For a paste or a text key guarded by the original snapshot, gram accepts
a straight quote and its curly counterpart in either direction. A paste
can also change one LF to two or two LFs to one between paragraphs.
Gram requires the exact prefix, suffix and mapped caret. It checks quotes
and paragraph layout again after 25 ms if the first match comes sooner.

Gram uses the confirmed `AXValue` for the next edit. Normalization can
change both UTF-8 and UTF-16 lengths. Gram adjusts following ranges and
the saved selection. It returns the actual replacements in
`ReplaceOutcome.normalized` so Core checks the exact text on Undo.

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
The old selection or a caret at either old edge permits a retry.
A direct selection that ends just before a paragraph break can also
collapse to either requested edge. Gram retries that same range, then
requires the exact selection and selected text. In other positions,
a new edge stops retries. Gram never retries a posted key.

After a key, Gram can see the old text, the deletion of the selected span,
or a prefix of the posted text. The surrounding text must match exactly.
For example, Gram selects `ever` in `evertime` and types `every` followed by
a space. The editor can briefly show `time` or `everytime`. Gram also waits
for one missing line break immediately after the complete insertion, as can
happen before a mail signature.

The old selection can remain or collapse at either end. Inside that span,
an intermediate caret must match the end of the visible prefix. Beyond the
old span, the caret can lead or lag the text at a character boundary in the
posted text. A multiline paste can also publish its final caret before the
value arrives. Gram waits if the offset fits the pasted text after omitting
breaks or expanding internal single LFs to pairs. Confirmation still requires
the exact caret mapped from the new value.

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
   A web editor can publish the text, paragraph map and selection separately.
   Before any edit, gram allows one 25 ms recheck of a mismatched snapshot.
   A selection change on the final poll before edit zero also requires a fresh
   snapshot match. A moved caret still counts as no selection. A persistent
   change to the [mapped selection](#web-editor-selections) stops the write. Focus or privacy failures
   always stop immediately.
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
   [current web edit](#text-keys-and-confirmation) allows normalization.
6. **UTF-16 offsets & line breaks:** All `CFRange` offsets are converted through
   `crates/gram-macos/src/offsets.rs`, rejecting negative values, overflows, out-of-bounds
   offsets, and split UTF-16 surrogate pairs. Native multiline fields allow line breaks.
   Only multiline web fields (`AXTextArea`) can paste breaks. gram preserves embedded-object
   placeholders (`U+FFFC`) outside edits and refuses any edit that touches one.
7. **Clipboard:** Only verified web pastes access the general clipboard.
   Saved bytes stay in memory and never enter logs, reports or Provider requests.

## What a write reports

`MacPlatform::replace` uses the [shared result and Undo contract](linux-writes.md#what-a-write-reports). A definite refusal includes denied access or an unsupported attribute with unchanged `AXValue`. After success, gram tries to restore the mapped caret or selection. After a partial write, the last selected range can remain. A timeout with uncertain delivery counts as unconfirmed.

The [diagnostic log](config.md#diagnostic-log) records a fixed reason for
a refused preflight or a partial or unconfirmed write. `selection_timeout` means the editor
never confirmed the requested selection. `key_timeout` means gram sent a
key and could not confirm the resulting text and caret in time.
A `refused` warning can distinguish `text_mismatch`, `selection_mismatch`
and `focus_lost` without recording field text or clipboard data.

## Known limit

Because macOS Accessibility cannot make "re-read and compare, then write" atomic across
processes, a keystroke typed in the instant between gram's pre-write check and
`AXUIElementSetAttributeValue` or event delivery can collide with the write. If the
read-back shows a mismatch, gram stops and reports an unconfirmed result.
AppKit also lacks a conditional clear. A copy can race the last count check
or arrive after Cmd+V is posted but before the editor reads it.

## Verification

- **Portable CI checks (Linux + `macos-15`):** `crates/gram-macos/src/write.rs` unit tests
  and `crates/gram-macos/tests/core_replace.rs` + `core_privacy.rs` drive `MacAdapter` and
  `gram-core::Core` over fake `AxBackend` implementations (range replace, `AXValue`
  fallback, UTF-16 emoji/combining/CRLF math, caret/selection restoration, partial apply,
  changed-text refusal, Undo, Review, `U+FFFC`, and secure-field refusal).
  The web editor cases cover paragraph offsets, omitted Unicode separators,
  backward selections, lost blank lines with unchanged text and caret, mismatched selections,
  leading spaces and breaks, delayed smart quotes, one-paste Rewrite and Undo,
  trailing empty paragraphs, structural paragraph normalization, changes to paragraph offsets during Fix,
  signature breaks and collapsed selections, and a nine-edit Fix with exact Undo.
  The Core test repeats Fix and Undo for eight Corrections with the caret
  on the blank line above a signature.
  The pasteboard tests use memory only. They exercise item preservation, ownership,
  errors, privacy guards and panic unwinding. The macOS event tests inspect
  Unicode text, key codes and modifiers without posting events.
- **Live macOS AppKit check (requires a real Mac with Accessibility granted):**
  `cargo test -p gram-macos --test macos_ax -- --nocapture` exercises `MacPlatform::replace`
  and Undo against the native AppKit `examples/ax_fixture.rs` (`NSTextField`, `NSTextView`,
  and `NSSecureTextField`). Headless CI runners skip the live fixture tests when
  `AXIsProcessTrusted()` is false or WindowServer cannot activate the fixture window.
- **Live web editors:** See the [macOS app matrix](chromium-electron.md#macos)
  for browser and Electron checks pending on a maintainer's Mac.
