# Level 4. Where the bodies are buried

[Reading map](README.md) · [Privacy](#privacy-and-security) · [Mac editors](#macos-accessibility-and-web-editors) · [Mac windows](#macos-keys-windows-and-setup) · [Linux](#linux-editors-wayland-and-tray) · [Text](#core-models-and-text) · [Builds](#ui-builds-and-releases)

Each entry explains a symptom and its cause. Start with the problem that you see.
Use the linked tests to reproduce it. A private session isolates tests from your desktop.
For desktop tests, use a private session.

Coding agents, do not load the optional `diagrams/*.html` or `diagrams/*.svg` files into context.

## Privacy and security

Focus identifies the target for keyboard input.
The Blocklist names apps that gram never reads. AX means macOS Accessibility.
On Linux, AT-SPI2 exposes controls to other apps.

### A refusal notice reads the blocked app

[Core](../../crates/gram-core/src/focus.rs) tests app identity before field lookup.
For Mac notices, keep [`notice_anchor`](../../crates/gram-macos/src/geometry.rs) on the [window server](../../crates/gram-macos/src/sys.rs) through `CGWindowListCopyWindowInfo`.
An AX window request contacts the blocked app. Keep the [adapter test](../../crates/gram-macos/src/adapter.rs) that expects zero AX calls.

### The focused child looks safe

Ancestry means the chain of parent controls. A password control can contain a plain text editor.
Walk [Linux ancestry](../../crates/gram-linux/src/atspi.rs) with `GetRole` and `Accessible.Parent`.
For password fields, the [private bus assertion](../../scripts/lib/atspi-calls.sh) permits only Parent among property reads.
It rejects `GetAll` and calls to Text, EditableText or Value.

For a blocked app, make no calls to its process.
Secure Event Input protects sensitive input on Mac.
Before any value read on Mac, rule out Secure Event Input and secure parents.

### A useful debug message becomes a public quote

A diagnostic describes a program event. [Reports](../../crates/gram/src/report.rs) can include recent logs.
Keep field values, Dictionary words, search queries, model answers and credentials out of diagnostics.
An uncertain edit can still arrive.

For a [partial or unconfirmed write](../../crates/gram-core/src/flow_log.rs), record only the number of changes that gram saw and a fixed [`ReplaceReason`](../../crates/gram-core/src/logline.rs).
One example is `reason=selection_timeout`. Run [the privacy cases](../../crates/gram/tests/daemon_log.rs) with invented text.

### A test reaches your desktop

A session bus carries messages between desktop programs. A socket connects local programs.
An inherited bus can answer a test that expects no daemon. The daemon stays active between commands.
The usual runtime folder can direct tests to live sockets.

For both builds, use [the isolated test command](01-first-hour.md#set-up-a-safe-test-command). For desktop tests, use [the private harness](../../scripts/lib/private-session.sh).
A keyring stores credentials. If a real keyring prompt appears, stop.

## macOS Accessibility and web editors

A range identifies a section of text. An offset measures distance from the start of text.
The caret marks the insertion point. A snapshot records field text and positions.
A guard sets the conditions for a write.

### The range shifts after an emoji

Core counts UTF-8 bytes. AX counts UTF-16 units.
A surrogate pair uses two units for one character.
In `😀a`, the letter starts at byte 4 and unit 2. Unit 1 splits the pair.

[`utf16_to_byte`](../../crates/gram-macos/src/offsets.rs) rejects that position. Never round it to a nearby character.

An inverse edit undoes a change. Test both ends of the original range.
For the inverse edit, run the test again.

### A successful AX call changes nothing

A browser can ignore `AXSelectedText`. A whole `AXValue` write can erase formatting.

A web area contains web content. [Classify the focused element](../../crates/gram-macos/src/adapter.rs) by its `AXWebArea` ancestry in the same process.
A native Cocoa field in that browser can use a different [write method](../../crates/gram-macos/src/write.rs).
Before the first change, choose the method. If a key can still arrive, never switch methods.

### The sixth edit lands a paragraph late

`AXValue` holds text. `AXSelectedTextRange` describes the selection.
A newline in the value can occupy zero selection positions. Blank lines can add several such gaps.

Use `AXStringForRange` and [`WebOffsets`](../../crates/gram-macos/src/offsets.rs) to map both ends.
Make sure that the reverse conversion returns the original range.
After edits, rebuild the map. [The blank-line fixture](../../crates/gram-macos/src/write.rs) changes the map before edit six.

### Chrome ignores a selection or shows half an edit

Chromium can update the value and selection in either order. A prefix is the beginning of a string.
[`check_web_state`](../../crates/gram-macos/src/write.rs) permits specific intermediate results such as a matching prefix.
If the ending changes or the caret moves elsewhere, stop.

If the old selection persists without progress, retry only `AXSelectedTextRange`.
The 500 ms limit allows at most two retries. The first wait lasts 50 ms and the second lasts 100 ms.
Before a paragraph break, the editor can leave a caret at either edge of the requested word.
Retry that same range within the limit. Never resend a navigation or content key.
Run `gmail_trailing_word_recovers_a_collapsed_end_before_the_signature`.
Run `chrome_retries_the_ignored_seventh_selection_and_undo_restores_all_nine`.

### Slack curls a quote after the first read

A frame is one screen update. Slack can show `'` and change it to `’` one frame later, about 17 ms.
The forms take different byte counts. [The writer](../../crates/gram-macos/src/write.rs) allows 25 ms for the frame to settle.
The `Snapshot` guard compares text and selection. `TextOnly` compares text without requiring the same selection.

A paste or a `Snapshot` text key permits this quote change only inside the new text.
For later offsets and Undo, use the bytes that the editor actually wrote.
In [the Slack cases](../../crates/gram-macos/tests/core_replace.rs), require an exact match for surrounding text.

### Firefox loses a blank line while text and caret match

Gecko lays out pages in Firefox. A block groups content such as a paragraph.
At a shared offset, `GeckoTextMarker` can place the start in the previous block.
Typing over the right letters can remove an empty block such as `<div><br></div>`.
The text can still read `Done. I’ve`. [The marker explanation](../macos-writes.md#paragraph-starts) explains why.

Bounds describe the rectangle around a character. A grapheme is one visible character.
For a nonempty range at a paragraph start, place the caret at the end.
Extend backward through the range. Cross each mapped separator separately.
Skip only breaks that the mapping proves absent.

```mermaid
flowchart TD
    A["Paragraph start at a shared AX index"] --> B["Place the caret at the far end"]
    B --> C["Extend backward through the editor"]
    C --> D{"Exact range and selected text?"}
    D -->|No| X["Stop without a forward retry"]
    D -->|Yes| E["Send one edit and read it back"]
    E --> F["When the right side is visible, compare the gap"]
    F -->|Gap lost| G["Even if text and caret match, stop"]
    F -->|Gap intact| H["Continue with the actual bytes"]
```

For short runs, use Shift+Left once per grapheme.
Only after an explicit break can Shift+Option+Up select a run longer than 20 UTF-16 units.
If the original gap shrinks or disappears, stop.
Without a visible break or usable bounds, gram cannot independently establish the document structure.

An architecture decision record (ADR) explains a design choice.
When you change this logic, read [ADR 0013](../adr/0013-macos-web-paragraphs.md).
Keep [`lost_blank_line_stops_even_when_text_and_caret_match`](../../crates/gram-macos/src/write.rs) as a test for matching text with missing structure.

### A Rewrite can empty a web editor

The first chunk can delete the selection before the editor rebuilds the paragraphs.
Keep Rewrite and its Undo as one paste each. See [ADR 0015](../adr/0015-macos-atomic-web-paste.md).
The [drop guard](../../crates/gram-macos/src/pasteboard.rs) must leave a newer copy alone.
Use the fake pasteboard for tests. Never log the saved bytes or type names.

## macOS keys, windows and setup

A card shows information beside the field. A `CGEventTap` filters key events.
A callback runs when an event arrives. A thread runs part of a program. A worker runs tasks on another thread.

### Return sends the draft

An AX request can stall the `CGEventTap` callback. macOS can disable the tap and deliver Return to Slack.
[ADR 0014](../adr/0014-macos-card-key-capture.md) records this failure. The [worker](../../crates/gram-macos/src/keytap/native.rs) tests field identity and safety after each 40 ms pause.
The [tap](../../crates/gram-macos/src/keytap.rs) uses saved focus information, the frontmost process, secure input and the deadline.

A tone sets the style of a Rewrite. Keep one queue for captured keys across tone changes.
When capture ends, hide the hints. gram cannot recover a Return that reached the editor.

![Two omitted breaks give B a shared index. Chrome, Firefox and Slack need different safeguards. The key callback makes no AX request.](diagrams/macos-web-write-minefield.svg)

[Interactive version](diagrams/macos-web-write-minefield.html)

### Accessibility stays enabled after leaving an app

`AXEnhancedUserInterface` changes how the target app behaves. [Activation](../../crates/gram-macos/src/editor_access.rs) prefers `AXManualAccessibility` and limits the broader switch.
If a switch was off, gram can turn it on. Otherwise, leave it alone.

Keep the original app element. The system can reuse process IDs.
When gram leaves the app and [at shutdown](../../crates/gram-macos/src/lib.rs), restore only the changes that gram made.
Never turn off a switch that was already on.

### The card jumps displays or Settings opens behind another window

[Read `NSScreen` on the main thread](../../crates/gram-macos/src/sys.rs). AppKit measures upward. AX measures downward.
Convert once with [`ScreenRect::from_appkit`](../../crates/gram-core/src/platform.rs) and `primary_height - y - height`.
Test a display above the primary display in points.

[`LSUIElement`](../../packaging/macos/Info.plist) keeps the daemon out of the Dock. [Settings](../../crates/gram-shell/src/settings_window.rs) needs Regular activation while open.
Raise the new window. On close, restore Accessory activation.
A callback from an older window must leave a new one visible.

### Setup names a pane the writer cannot find

Use the [shared wording](../../crates/gram-macos/src/setup/guidance.rs). On macOS 14 through 26, direct the writer to Accessibility.
On 27+, System & App Protection Override can offer Choose Apps.
Explain Always for selected apps. Override System Protections covers all apps.
Use [these steps](../development.md#macos-setup-and-reset-checks) to test the setup sheet and Help.

## Linux editors, Wayland and tray

Chromium exposes text blocks and inline elements separately. An inline element sits within a line of text.
An input context identifies the active input target.
A revision counts changes to surrounding text. D-Bus carries messages between processes.

### A link moves the selection or a paragraph disappears

Movement across inline elements can reveal hidden punctuation and invalidate offsets.
[`verify_move`](../../crates/gram-linux/src/atspi/chromium_field.rs) guards that move. If gram cannot place a selection, refuse it. This includes selections that only the outer editor reports.
Use a zero-length selection to place the caret. `SetCaretOffset` can move focus to a link.

A handle identifies a control. A new paragraph can invalidate child handles.
If the original editor still owns focus, gram can refresh the handles for a fresh Fix. Otherwise, gram stops.
[Refresh tests](../../crates/gram-linux/src/atspi/refresh_tests.rs) make sure that gram never reads the new editor.
Even after AT-SPI shows the selection, keep [the fcitx5 revision guard](../../crates/gram-linux/src/chromium.rs).

```mermaid
sequenceDiagram
    participant A as AT-SPI2
    participant R as Linux adapter
    participant F as fcitx5 add-on via D-Bus
    R->>F: BeginWrite for the focused context
    F-->>R: Token
    R->>F: WriteRevision with token
    F-->>R: Current revision
    opt Selection must move
        R->>A: Set the range in the correct block
        R->>A: Read back position and text
    end
    R->>F: GuardedCommit with range and minimum revision
    F-->>R: Delivery result
    R->>A: After delivery, read back text and caret
```

### The card covers a Qt field or swallows a click

Qt 5 Designer reported a dock 99 px high for a 22 px input.
[The measurements](../linux-writes.md#surface-placement-in-qt-on-wayland) explain the coordinate correction. Even when the caret supplies a better horizontal position, keep the [corrected field clear](../../crates/gram-linux/src/geometry.rs).

The Wayland layer-shell path in Rune supplies no background blur. [Draw Cobalt](../../crates/gram-shell/src/lib.rs) on both platforms.
Limit the transparent shadow to the work area on three sides.
Allow 0 px toward the field.

A transparent pixel can still intercept input. Use `OverlayInput::None` for passive views.
Use `Regions` for visible controls.
Test closing and folding with [the input region cases](../../crates/gram-shell/src/lib.rs) and [placement fixtures](../../scripts/check-placement.sh).

### The muted tray shows the launcher icon

The tray shows status in the desktop panel.
Qt drops hyphenated suffixes when it looks for another icon.
A name that starts with `gram-` can resolve to `gram`.
Keep the [`gram.tray` names](../../crates/gram/src/host/tray.rs). [The Linux bundle](../../scripts/build-release.sh) also copies files without extensions into the [advertised icon directory](../../crates/gram/src/host/tray/sni.rs) for Quickshell.

### Reset risks overwriting custom binds

A bind links a shortcut to a command.
[The ownership test](../../crates/gram-linux/src/setup/shortcuts.rs) compares `hypr/gram.lua` byte for byte with `gram/hypr-gram.lua.written`.
The record stores the actual bytes. Without a record, only the exact old default qualifies.
Preserve later edits, even whitespace. After consent, compare the files again.

While the prompt stays open, change the file in a test.
Make sure that reset preserves that edit. The original comparison cannot detect a later change.

### The protocol looks right but the loaded add-on is old

A protocol defines messages between programs. Cargo leaves `libgramaddon.so` alone.
Even a matching [version](../../addon/VERSION) can hide older code. [The real add-on fixture](../../crates/gram-linux/src/addon/fcitx.rs) compares build time with the C++ source and version.

1. [Rebuild with CMake](01-first-hour.md#build-and-widen-the-test-run).
2. Start a fresh private session.
3. For protocol changes, increase the version.
4. For incompatible changes, rename the interface.

### A reload test passes only on Linux

A watcher detects changes to files. [Inotify](../../crates/gram/src/host/watch/inotify.rs) reports moves and closes after writes.
[FSEvents](../../crates/gram/src/host/watch/fsevents.rs) groups events without a close notification.
The Mac watcher waits for 100 ms of quiet or one second of activity.
A paused writer can expose an incomplete file.

1. In [reload tests](../../crates/gram/tests/live_reload.rs), wait for the watcher to start.
2. Wait for the creation event.
3. Edit the file.
4. After each wake, compare the contents.

## Core, models and text

A Correction changes a short span of text. A linked step keeps related Corrections together.
A passage is the text for one request.
The examples below pair a failure with a test that can catch it.

| Symptom | Cause and test |
| --- | --- |
| A mention vanishes | `U+FFFC` can represent a rich object. Even when a model removes it, [protect it](../../crates/gram-core/src/protected.rs). On Mac, its presence anywhere rules out [whole-value fallback](../../crates/gram-macos/src/write.rs). Test an adjacent edit. |
| Fix straightens an apostrophe | For `staying.i’ve` the model returns `staying. I've`. The space shifts the quote. [Align words and marks](../../crates/gram-core/src/llm_correction/writer_forms.rs) so that [Fix and Review](../../crates/gram-core/tests/review.rs) produce `staying. I’ve`. Undo must restore the original. |
| Paragraphs merge after a Correction | [`LINE_BREAKS`](../../crates/gram-core/src/platform.rs) includes LF, CR, NEL (`\u{0085}`), `\u{2028}` and `\u{2029}`. Test [CRLF and Unicode separators](../../crates/gram-core/tests/llm_correction.rs). Splitting only on LF misses boundaries. |
| Review creates a grammar error | For `a` ↔ `an`, [link the article and following word](../../crates/gram-core/src/review.rs). Keep them together in checklist and revert rows. Test acceptance and refusal. |
| A selection changes half a word | A fragment can look like a typo. [Guard the passage edges](../../crates/gram-core/src/correction_run.rs) against field context. Withhold [the linked article](../../crates/gram-core/tests/review.rs) with a cut word. Allow independent Corrections. |

## UI, builds and releases

A lockfile records exact dependency versions. A provider runs a model.
Continuous integration (CI) tests proposed changes. A runner runs CI jobs.
A prerelease lets people test a build before publication.

| Symptom | Cause and prevention |
| --- | --- |
| Search misses a control | [The section table](../../crates/gram-shell/src/settings/sections.rs) supplies the sidebar, content and [search](../../crates/gram-shell/src/settings/search.rs). Add its public description and availability rule there. Search must never index user input. |
| Rune builds locally but fails with the lockfile | Match every [workspace patch](../../Cargo.toml) to the [Rune revision in the shell](../../crates/gram-shell/Cargo.toml). Update the revision, patches and lockfile together. |
| Provider tests run zero cases | [Feature conditions](../../crates/gram/tests/openai_compatible.rs) can remove an entire suite. Run [both builds](01-first-hour.md#build-and-widen-the-test-run). The [Mac tester](../../crates/gram/src/host/desktop/macos.rs) refuses a nonempty `GRAM_DAEMON` override because it can start a daemon with all providers. |
| The dependency audit needs an exception | [`deny.toml`](../../deny.toml) records `RUSTSEC-2026-0724`. AT-SPI dependencies, `accesskit_unix` in Rune and `ksni` still require `zbus` 5. When all support 6.9.0 or later, revisit the exception. |
| `macos-15` cancels before any step | [Retry policy](../../scripts/ci-retry-macos.py) requires evidence that runner assignment failed. The job must have no runner or steps. The latest commit and related results must match. [The retry workflow](../../.github/workflows/retry-macos.yml) can retry once. A general capacity warning alone does not qualify. |
| Release stops before upload | [Draft selection](../../scripts/release_linux.py) requires exactly one draft prerelease named `Gram X.Y.Z beta for Linux and macOS` for `main`. Before you tag the release, create that draft. [Linux Release](../../.github/workflows/release.yml) needs protected `release` approval for both `prepare-key-check` and `sign-linux`. Leave a failed draft unpublished. |
| Public hygiene fails | Keep private notes, personal paths, credentials and personal email out of files and commits. Use a GitHub noreply address. Before you push, run [`scripts/check-public-hygiene.sh origin/main`](../../scripts/check-public-hygiene.sh). The script scans untracked files unless Git ignores them. |

[Back to the task map](README.md#i-want-to-change)
