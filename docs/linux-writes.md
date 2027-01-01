# How gram writes text on Linux

gram changes a field through AT-SPI, the accessibility interface. AT-SPI has no
"replace this range" call and no atomic "check, then write". The code is in
`crates/gram-linux/src/write.rs`.

## Focus and placement

Check the active Hyprland window before its AT-SPI field. A closed window can lose its accessibility objects before Core receives an event. The watch clears focus on deactivation only for the matching bus sender. A verified non-password `focus()` lookup repairs stale watch state.

If the field reaches one third of the window height, the adapter requests a caret location with a 300 ms deadline. Anchor to a visible caret when the visible field exceeds half the window height after clipping to the work area. Otherwise use field placement. See [web coordinates](chromium-electron.md#caret-placement-in-tall-editors) and [Qt exceptions](#surface-placement-in-qt-on-wayland).

## Accessibility bus

Setup reads `org.a11y.Status.IsEnabled` immediately, after 100 ms and after another 250 ms. It reads the saved `org.gnome.desktop.interface toolkit-accessibility` switch with `gsettings`.

| Result | Condition | Setup action |
| --- | --- | --- |
| On | A true reply, or a false reply with the saved switch on | No change |
| Off | A false reply, no true reply and the saved switch off or unreadable | Offer Turn on the accessibility bus. Only here can Fix offer to set `IsEnabled`. |
| Unknown | No reply | Show “Cannot tell whether the accessibility bus is on” with the error. Make no change. |

Before at-spi2-core 2.61, `IsEnabled` read the saved switch. Since 2.61, `at-spi-bus-launcher` starts with it off and keeps it on only while listeners exist. Turning it on saves the switch. Losing the last listener leaves that saved value intact. AccessKit can hide its tree then, so `scripts/check-settings.sh` enables the bus before each lookup.

## Settings shortcut test

In **Help & Troubleshooting → Try it**, the practice box uses the same guarded desktop read, write and Undo as an editor. Core runs offline spelling even when the user skipped the model download. Review, Rewrite and Quiet hints leave the sample alone. AccessKit can withdraw the Settings tree when the last AT-SPI listener leaves.

After the Blocklist check, gram recognizes its own process and checks the saved accessibility setting. With that setting on and no existing watch, gram requests active state and waits up to one second for its window. It checks the active window again before looking for the focused field. `PlatformAdapter::is_setup_practice` accepts only the editable, non-password field with the setup practice ID. Repeat Fix guards still apply. Rune shows the result inside the setup card, separate from the other checks.

The temporary registration collects no signals. For a matching field, it keeps the tree available until the regular watch starts or one more second passes. All other Settings fields remain outside the desktop Fix path.

Other apps can see the registration on the shared accessibility bus. If the saved setting is off or unknown, gram skips the temporary registration. A separate [notice watch can change the saved setting after a refusal](https://github.com/v3rse/gram/issues/316).

## Spelling suggestions and manual edits

[Spelling in other apps](config.md#spelling-in-other-apps-on-linux) only reads and locates text. It never selects, writes, catches keys or arms Undo. It requires a visible caret even in a short field. It skips a selection, ambiguous character offsets, embedded objects, clipped snapshots and text over 4,000 bytes.

The switch leaves Fix, Review, Rewrite and their Undo actions available. These can still write through the methods below. In some editors, typing during a manual edit can replace selected text or land at the wrong position. See [#302](https://github.com/v3rse/gram/issues/302). Wait for the edit to finish before typing.

Core shares the Always-on watch. Only a text event schedules `SpellingHint` after 65 ms. `PlatformAdapter::spelling_context` supplies the surrounding text and a verified byte offset. One worker runs `spell_practice_text` outside the configured Corrector. It skips new requests while busy. Only a matching finished word can reach the click-through capsule. Diagnostics omit both words.

Core compares the field, text, caret and measured placement before display and every 100 ms while visible. A selection or failed read invalidates the result. Pending work expires after 1.2 seconds. The capsule expires after three seconds. Field events, settings changes and manual triggers cancel both. The Quiet hints timer takes priority.

## Write methods

These calls cover native edits. [Chromium paragraphs](#chromium-paragraphs) use the input method instead.

| Change | Fields | Call |
| --- | --- | --- |
| Delete a range | all | `DeleteText` |
| Replace a range | GTK text views | `InsertText` after the old word, then `DeleteText` of the old word |
| Replace a range | all other fields | one `SetTextContents` with the whole new text |

GTK text views use the range edit because `SetTextContents` resets the whole
`GtkTextBuffer`. It drops formatting outside the corrected word and clears the
app's native undo history. Inserting first means a failed write never loses the
user's text. If the delete fails, gram deletes the inserted text again. If the
field changes between the two calls, gram stops and leaves both words in place.
Qt text widgets also use `SetTextContents`. Whether that keeps their formatting
has not been checked.

In Gecko, a focused multiline editor can expose its text in a child with
neither the single-line nor the multiline flag. Gram can write across line
feeds in that child only when the replacement keeps the same line count
and blank lines within the replaced span. This lets one Undo restore both
paragraphs after Fix. Separate child blocks still expose only the active block.

## The app's own undo in Qt

This is the app's `Ctrl+Z`, after gram's undo window has closed or where gram
shows no `Ctrl+Z undo` cue. Qt 5 and Qt 6 behave the same:

| Widget | Can the app's `Ctrl+Z` undo gram's write? |
| --- | --- |
| `QLineEdit` (one line, such as the filter field in Qt Designer) | No. The user's earlier undo history in the field is lost too. |
| `QTextEdit`, `QPlainTextEdit` | Yes. A replacement takes two presses: the first empties the field and the second brings the old text back. A deletion takes one. |

The reason is in Qt's accessibility bridge, not in gram. It turns
`SetTextContents` into `replaceText` and `DeleteText` into `deleteText` on the
widget. For a `QLineEdit`, both call `QLineEdit::setText`, and Qt documents that
`setText` clears the undo history. For the text widgets, both edit through a
`QTextCursor`, which records each removal and insertion as an undo step
(`qaccessiblewidgets.cpp` and `simplewidgets.cpp` in Qt's `widgets/accessible`).

So in a one-line Qt field where gram cannot catch keys, nothing undoes a Fix.
Use Review there to choose each change first. The `undo` cases in
`scripts/check-writes.sh` hold these answers.

## Length limits

A GTK or Qt entry with a maximum length can accept only a prefix of the new
text and still report success. A text that is a prefix of gram's write is not
proof: the user may have pressed Backspace right after a full write. gram
inserts one test character at the end. If the field refuses it, the field is at
its limit and gram restores the original. If the field takes it, gram removes the
test character and leaves the field as it is, and reports "Text changed".

## Caret and selection checks

The first write of a Fix or Review and the write for Rewrite use the snapshot
from the original read. Linux checks the focused editor, text, selection, and
caret. It refuses to write when the saved or current caret is unavailable or
when any of those values change. The caret also tells gram which end of a
selection is active. Undo checks the focused editor and text, so moving the
caret after applying a correction still allows one Undo.

GTK, Qt, Gecko and Rune can receive several Corrections in one write.
To restore the caret and each end of a selection, gram uses the individual
edits in UTF-8 byte ranges before converting back to toolkit offsets. In unchanged text, only earlier edits shift the position. A caret at
the start of an edit stays before it. A caret inside the edit or at its end
moves to the end of the replacement. Undo uses the current position, so it
respects a move you made after Fix. Restoration depends on the editor
accepting the requested caret or selection.

After Fix changes selected text, gram checks which selection the editor kept.
Undo stays available during this check. Clearing a confirmed selection lets
the next Fix check the whole field. If gram could not confirm what the editor
kept, a repeat can match either the resized selection or a collapsed one.
While a repeated Fix looks up the focused editor, an intercepted Undo can
still use the saved AT-SPI target. A new field takes its place only after
gram checks the window, focus and password ancestry. The next read must
match that same field, even if a newer field has since taken focus.
When the input changes, gram retires the old Fix and rechecks the saved
editor’s focus and password ancestry. It refreshes Chromium’s paragraph
list on that editor alone. If focus moved, gram stops before sampling
text from the next editor. When validating an active block, it also
checks the path to the saved block before sampling a child’s text.
An earlier write or Undo still requires the original paragraph list.

For GTK and other AT-SPI writers, gram reads the caret and selection again
after the last focus check, before it sends the first edit. AT-SPI has no
atomic check-and-write call. A change after the final read can still race the
write. A full-value write can overwrite input in that gap. A GTK text view
also uses two calls for a replacement. If the text changes after the first
call, gram can leave the inserted text in place to avoid deleting user text.

A live offer is a correction saved for later acceptance. It must use the
original snapshot, including the caret, when the user accepts. No Linux route
can guarantee an atomic live-offer write. GTK text views, Chromium textareas,
and plain Chromium contenteditable fields have fixture coverage for a
caret-only move and a fresh correction with Undo. Treat them as guarded
routes with the limits above and below. Rich, clipped, or partially mapped
snapshots need their own evidence before use for live offers. A position that
changes and returns to the same value between reads is invisible to the check.

## What a write reports

`replace` returns one of these, on every toolkit:

| Result | Meaning |
| --- | --- |
| `Err(..)` | None of the edits is in the field: gram sent nothing, the app refused, or gram took the edit back and saw that. |
| `Ok(ReplaceOutcome { error: None, .. })` | gram saw every edit in the field. |
| `Ok(ReplaceOutcome { applied, error: Some(..), unconfirmed: false })` | gram saw the first `applied` edits, stopped, and sent no more. |
| `Ok(ReplaceOutcome { applied, error: Some(..), unconfirmed: true })` | The next edit after the first `applied` was sent, or may have been, and gram did not see the result. With `applied: 0`, gram sent the first edit and confirmed none. |

An edit is unconfirmed when the field does not show the new text or caret in time,
when the field changes or loses focus right after the write, or when the reply to
the write is lost. On Chromium, edits go through the fcitx5 add-on
(`chromium::replace`). A refusal from the add-on is definite. A lost reply is not.

Undo turns this into the capsule's notice: "Undo skipped. Text changed." for `Err(Changed)`,
"Undo partly applied." for a known part, and "Undo could not be verified." for an
unconfirmed edit. A Fix builds its undo from the confirmed edits only. If it
confirmed none, it reports the error and has no undo, even though the field text
may have changed. For partial and unconfirmed writes, the [log](config.md#diagnostic-log)
records the number of confirmed edits and a fixed reason code.

## Chromium paragraphs

When a Chromium or Electron editor exposes supported editable paragraph child
blocks, gram joins those blocks for the bounded read and selects each
Correction inside the block that owns it. Rust verifies the focused field and
the whole bounded snapshot. The add-on compares the projected text of that
block around the edit. The line feed between two blocks exists only in
the joined read. If a Fix Correction crosses that boundary, gram stops
at that Correction. Earlier confirmed Corrections stay applied and one
Undo restores them. A selection can still span several blocks when each
Correction fits inside its own block.

For a [Rewrite](rewrite.md#preview-and-accept) across blocks, gram compares
the whole passage with the preview before it sends the first edit.
It refuses a different line count, a changed blank line or a change to a
line with an embedded object. Before writing, gram checks each planned
selection move against the original paragraph and inline text boundaries.
If a later move is unsafe, the entire passage stays unchanged. Gram checks
again before each edit in case the field changes during the batch.
The editor keeps its paragraph breaks, including any extra
line feed inside an empty block. One Undo reverses a confirmed Rewrite
with the same checks. If the batch stops partway through, use the editor’s Undo.

If only the outer editor reports a selection, Fix refuses the edit. This also
applies when gram reads one active child because the editor contains a list.
The private Chromium check verifies Fix and Undo with a caret or a selection
inside a paragraph beside a list. It also checks that selecting only the break
between paragraphs sends no edit.

For Review Undo, Chromium and Electron receive one guarded batch with one
edit per accepted step. Each edit stays inside its block. Skipped text,
blank lines and formatting between edits stay out of the commits.
If the batch stops, gram reports the [Undo outcome](#what-a-write-reports)
and never retries the batch.

Some editors report adjacent pieces of inline text as separate static text
nodes with no children. Selecting another piece can reveal hidden punctuation
or collapse a link into an object. Both changes invalidate the offsets that
gram needs to restore the original caret. Before moving a selection, gram
checks the child lengths in the affected blocks. It stops if the move touches
or crosses a boundary between adjacent text leaves. It also stops if a
move enters or leaves a block with such a boundary or the lengths do not
match the block. Chromium gives a line break (`<br>`) the same static role
as inline text. For a one-character static leaf, gram reads that character.
Only a line feed separates the text runs. A space or a single letter still
counts as inline text. The check uses character offsets throughout.

gram can move the selection past these literal line feeds. If a single
commit within a block would replace one, gram refuses the batch before
its first edit. This also applies to a body that occupies a single block.
Chromium can turn the breaks into new blocks and invalidate Undo. In an
editable `div`, Rewrite and Undo use the same line checks as for separate
blocks. This also rules out adding a line break to a single line.
A native `textarea` still accepts changes to the line breaks.

An embedded object separates two pieces of text. Even if Chromium gives a
bold container the same static role, the container has children and occupies
one object placeholder in its parent.

For Chromium and Electron, gram places the caret with `SetSelection` at
two equal offsets. This selects no text. `SetCaretOffset` can move focus
out of the editor when a paragraph contains a focusable object. The
paragraph can still report the requested caret while the next key does
nothing. The private Chromium check types after Fix and checks the new
text, caret, selection and embedded URL.

Chromium can acknowledge a caret move before it reports the new position.
After a confirmed write, gram waits while the editor reports the previous
caret or no position. A single [one-second deadline](defaults-inventory.md) covers
all reads in this wait, including replies in flight. gram never repeats the
edit or moves the caret again.

Before writing the next automatic Fix part, gram checks focus, text and
the last confirmed caret in AT-SPI characters. The selection must still be
empty, even if a new selection ends at that same caret. This check also
applies when no caret move was needed or a clean sentence came between edits.

A new selection, a different caret, lost focus, a failed read or a timeout
stops automatic Fix before the next part. Confirmed edits still count and
share one Undo. If the last part was already written, Fix reports completion.

If the add-on refuses an edit after a move, gram can restore the old range
only while the original field, text, write token and requested selection
still match. It leaves newer input and selections alone. If the add-on
could have sent the edit, gram does not move the selection back.

An editor can advertise support for surrounding text before it sends any.
In that case, the [add-on](addon-dbus.md#writes) tracks the focused context before gram selects the first correction.
It cannot write until that context sends matching text and selection offsets.

After gram moves the selection, the add-on needs a new revision of the
surrounding text. If the first read still shows the old revision, gram checks
focus and reads the revision once more before pausing. The new revision can
arrive during that focus check. If it is still pending, gram waits between
further reads. Gram still checks the exact text and selection before the
add-on sends the edit.

Chromium reports a selection's offsets wrongly after a character outside the
Basic Multilingual Plane, such as an emoji. `chromium_field::selection` corrects
them from a fresh read of the text before the reported selection end. That
read grows with the selection offset and can exceed the 4000-byte correction
window. The write guard skips it while the add-on waits for new surrounding
text and while a sent edit still has a selection. After sending an edit, gram waits for the selection to clear before confirming the new text. Once the edit settles, gram
discards the range it requested for that edit. See the limits in
[chromium-electron.md](chromium-electron.md#limits).

## Private editor checks

`scripts/check-writes.sh` runs fixtures for GTK 3 and 4, Qt widgets and Qt Quick in a
private desktop. The `rich` GTK fixtures check that bold text outside the word and the
user's earlier edit in native undo (GTK 4) survive a fix. The GTK 4 position
fixture checks that a stale caret refuses the write, a fresh snapshot applies
the correction, and a text-only Undo restores the original after another move.

### Privacy rule for reads

Core checks the Blocklist after `focused_app()` and before any field lookup. For an approved app, `focus_for_app()` checks identity. `find_field` and `find_field_via_collection` use `GetState`. `window_ancestry` reads `GetRole` and `Accessible.Parent` up to the window. A password ancestor stops `field_nodes` before descent. Only after proving editability and safety can `field_nodes`, `chromium_blocks` and `descend_active_block` read `character_count`, `caret_offset`, text or selection.

`scripts/check-privacy.sh` and `scripts/check-always-on.sh` check that gram reads no
text from a password field or a Blocklisted app. They share one rule, in
[`scripts/lib/atspi-calls.sh`](../scripts/lib/atspi-calls.sh):

- No call on the `org.a11y.atspi.Text`, `EditableText` or `Value` interfaces.
- No `org.freedesktop.DBus.Properties` call, except
  `Get("org.a11y.atspi.Accessible", "Parent")`. gram reads `Parent` to walk from
  the focused node up to its window and learn whether a password field is an
  ancestor. That is tree structure, not content. A `GetAll`, a `Set`, or a `Get` of
  any other interface or property fails the check.
- No call without an interface, because the check cannot classify it.

For a Blocklisted app, `check-privacy.sh` is stricter. gram may make no call at all
to the app's process. Once the app has focus, gram may only set up the event watch
that dismisses its notice: `Hello`, `AddMatch` and `RemoveMatch` to the bus daemon,
`RegisterEvent` and `DeregisterEvent` to the registry, and `Socket.Embed`. Any other
call, to any application, fails.

One `dbus-monitor` records every method call on the private accessibility bus,
with its arguments, from all of gram's connections. Each privacy step reads the recording
twice:

- From a mark taken before the step launches its fixture, it reads the calls gram
  sent to the fixture's own process. So a read made when the field first gets focus
  is checked too. This window can also hold gram's last calls to the fixture of the
  step before, which is not private, so it is limited to the fixture.
- From a mark taken once the fixture has focus, it reads every call gram made, to
  any destination.

Before each read, the helper checks that the monitor is still running. Then it sends
a marker call with a unique name and waits until the monitor has written it. A dead
or stalled monitor, or an empty recording, therefore fails the check.

## Surface placement in Qt on Wayland

A private Hyprland session used Qt Designer 5.15.19 and Omarchy Write 0.7.9
(Qt 6.12.1). Hyprland gave gram the window rectangle and the pointer position
for each app. The apps reported these accessibility coordinates.

| App | Focused field | Caret |
| --- | --- | --- |
| Qt Designer, Widget Box Filter | The window-relative rectangle started at the dock's origin and was 99 px high. The screen-relative rectangle matched the 22 px input after subtracting the top-level window's accessibility origin. | The caret offset and character rectangle were available without a fcitx5 input context. The screen-relative rectangle matched the typed line after the same origin correction. |
| Omarchy Write | Both coordinate requests gave the whole editor rectangle. It included blank space below the text and left a gutter beside the editor. | The caret offset was available. Character extents returned a zero-size rectangle, so gram had no position for the caret line. |

For a short Qt 5 field with corrected bounds, gram uses the caret's horizontal
position and keeps the full field clear. If a tall Qt editor gives bounds
without a usable caret, gram looks for room beside the editor's start or beyond
its top or bottom edge. It keeps the editor rectangle clear, including the space
for the orb and shadow. If neither field bounds nor a caret provide a location,
gram uses the pointer only inside the visible window and leaves space around it
for the line the user clicked. With no accepted pointer position, gram uses the
window fallback.
