# How gram writes text on Linux

gram changes a field through AT-SPI, the accessibility interface. AT-SPI has no
"replace this range" call and no atomic "check, then write". The code is in
`crates/gram-linux/src/write.rs`.

## Write methods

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
Qt text widgets also use `SetTextContents`; whether that keeps their formatting
and undo has not been checked.

## Length limits

A GTK or Qt entry with a maximum length can accept only a prefix of the new
text and still report success. A text that is a prefix of gram's write is not
proof: the user may have pressed Backspace right after a full write. gram
inserts one test character at the end. If the field refuses it, the field is at
its limit and gram restores the original. If the field takes it, gram removes the
test character and leaves the field as it is, and reports "Text changed".

## Known limit

A keystroke typed in the instant between gram's last guard check and the
`SetTextContents` call can be erased, because AT-SPI cannot make the check and
the write atomic. The check after the write still sees a changed field, so gram
reports "Text changed". gram does not route these toolkits through the
input-method add-on to close that gap.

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
may have changed. The log says `result=unconfirmed` with the number of confirmed
edits.

## Chromium paragraphs

When a Chromium or Electron editor exposes supported editable paragraph child
blocks, gram joins those blocks for the bounded read and selects each
Correction inside the block that owns it. Rust verifies the focused field and
the whole bounded snapshot. The add-on compares the projected text of that
block around the edit. A replacement whose range crosses a block boundary is
refused because committing it would overwrite the paragraph break. The batch
stops there and earlier Corrections stay applied. Corrections that each fit
inside one block still apply to a cross-block selection.

If only the outer editor reports a selection, Fix refuses the edit. This also
applies when gram reads one active child because the editor contains a list.

Chromium reports a selection's offsets wrongly after a character outside the
Basic Multilingual Plane, such as an emoji. `chromium_field::selection` corrects
them from the text before the selection. See the limits in
[chromium-electron.md](chromium-electron.md#limits).

## Live check

`scripts/check-writes.sh` runs fixtures for GTK 3 and 4, Qt widgets and Qt Quick in a
private desktop. The `rich` GTK fixtures check that bold text outside the word and the
user's earlier edit in native undo (GTK 4) survive a fix.
