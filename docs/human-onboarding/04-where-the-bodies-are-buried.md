# Level 4. Where the bodies are buried

[Reading map](README.md) · [Privacy](#privacy-and-security) · [Mac editors](#macos-accessibility-and-web-editors) · [Mac windows](#macos-keys-windows-and-setup) · [Linux](#linux-editors-wayland-and-tray) · [Text](#core-models-and-text) · [Builds](#ui-builds-and-releases)

Start with the symptom. Each entry names the failure, the code that explains it and a way to catch it before shipping.

## Privacy and security

### A refusal notice reads the blocked app

Even positioning a notice can cross the privacy boundary. [Core](../../crates/gram-core/src/focus.rs) checks app identity before field lookup.
Keep Mac [`notice_anchor`](../../crates/gram-macos/src/geometry.rs) on the [window server](../../crates/gram-macos/src/sys.rs) via `CGWindowListCopyWindowInfo`.
An AX window query here would contact an app the writer excluded. Keep the zero-AX-call [adapter test](../../crates/gram-macos/src/adapter.rs).

### The focused child looks safe

A password control can contain a plain-looking text editor.
Walk [Linux ancestry](../../crates/gram-linux/src/atspi.rs) with `GetRole` and `Accessible.Parent`.
For password fields, the [private bus assertion](../../scripts/lib/atspi-calls.sh) permits only Parent among property reads. It rejects `GetAll` and calls to Text, EditableText or Value.
A blocked app has a stricter rule. Make no calls to its process.
On Mac, reject Secure Event Input and secure ancestors before reading any value.

### A useful debug message becomes a public quote

[Reports](../../crates/gram/src/report.rs) can include recent logs. Never include a field value, Dictionary word, search query, model answer or credential in a diagnostic.
For a [partial or unconfirmed write](../../crates/gram-core/src/flow_log.rs), keep the confirmed count and use a fixed [`ReplaceReason`](../../crates/gram-core/src/logline.rs) such as `reason=selection_timeout`.
Run [the privacy cases](../../crates/gram/tests/daemon_log.rs) with invented text.

### A test reaches your desktop

An inherited session bus can answer a test that expects no daemon. The normal runtime directory can point clients back to live sockets.
Use [the isolated test command](01-first-hour.md#set-up-a-safe-test-command) for both builds. For desktop checks use [the private harness](../../scripts/lib/private-session.sh).
A real keyring prompt means stop.

## macOS Accessibility and web editors

### The range shifts after an emoji

In `😀a`, the letter starts at UTF-8 byte 4 and UTF-16 unit 2. Unit 1 splits the emoji's surrogate pair.
[`utf16_to_byte`](../../crates/gram-macos/src/offsets.rs) rejects that offset. Never round it to a nearby character. Test both ends of a range and its inverse.

### A successful AX call changes nothing

A browser can ignore `AXSelectedText`. Assigning the whole `AXValue` can flatten rich content.
[Classify the focused element](../../crates/gram-macos/src/adapter.rs) by same-process `AXWebArea` ancestry. A browser's native Cocoa field can take a different route in the same process.
Choose the [write method](../../crates/gram-macos/src/write.rs) before mutation. Never try another method after a possibly delivered key.

### The sixth edit lands a paragraph late

A newline in `AXValue` can occupy zero positions in `AXSelectedTextRange`. Blank lines can add several such gaps.
Use `AXStringForRange` and [`WebOffsets`](../../crates/gram-macos/src/offsets.rs) to map both ends and require a round trip.
Refresh after edits. [The blank-line fixture](../../crates/gram-macos/src/write.rs) changes the map before edit six.

### Chrome ignores a selection or shows half an edit

Chromium can update the value and selection in either order. [`check_web_state`](../../crates/gram-macos/src/write.rs) allows specific intermediate states such as a matching prefix.
A changed suffix or unrelated caret means stop.

For a stuck old selection, allow at most two retries of `AXSelectedTextRange` after waits of 50 ms and 100 ms within the 500 ms budget.
A caret at a new edge shows progress. Never resend a navigation or text key.
Test `chrome_retries_the_ignored_seventh_selection_and_undo_restores_all_nine`.

### Slack curls a quote after the first read

Slack can publish `'` and change it to `’` one frame later, about 17 ms. The two forms take different byte counts.
[The writer](../../crates/gram-macos/src/write.rs) allows 25 ms for frame settling. Accept only the permitted conversion inside the new chunk under the snapshot guard.
Use confirmed bytes for subsequent offsets and Undo. Keep [the Slack cases](../../crates/gram-macos/tests/core_replace.rs) exact about surrounding text.

### Firefox loses a blank line while text and caret match

At a shared paragraph offset, Gecko's `GeckoTextMarker` can resolve the start to the preceding block.
Typing over the right letters can collapse an empty block such as `<div><br></div>`.
The flat value can still read `Done. I’ve`. [The marker explanation](../macos-writes.md#paragraph-starts) shows why equality misses this loss.

Select backward from the end of the range. Cross mapped breaks separately. Use character bounds to compare the line gap again once the right side is measurable.
Keep [`lost_blank_line_stops_even_when_text_and_caret_match`](../../crates/gram-macos/src/write.rs) and [ADR 0013](../adr/0013-macos-web-paragraphs.md) together when changing this logic.

## macOS keys, windows and setup

### Return sends the draft

A synchronous AX request can stall the `CGEventTap` callback. macOS can disable the tap and deliver Return to Slack.
[ADR 0014](../adr/0014-macos-card-key-capture.md) records the failure.
The [worker](../../crates/gram-macos/src/keytap/native.rs) checks field metadata after each 40 ms pause. The [tap](../../crates/gram-macos/src/keytap.rs) uses cached focus, frontmost process, secure input and deadline.
Keep one capture queue across tone changes. Hide hints when capture ends. A lost Return cannot be recovered.

### Accessibility stays enabled after leaving an app

`AXEnhancedUserInterface` changes the target app's behavior. [Activation](../../crates/gram-macos/src/editor_access.rs) prefers `AXManualAccessibility` and limits when the broader switch can run.
Enable only a switch known to be off. Keep the original application element because process IDs can be reused.
Restore gram's change on leaving the app and [at shutdown](../../crates/gram-macos/src/lib.rs). Never disable a switch that was already on.

### The card jumps displays or Settings opens behind another window

- [Read `NSScreen` on the main thread](../../crates/gram-macos/src/sys.rs). AppKit measures upward. Convert once with [`ScreenRect::from_appkit`](../../crates/gram-shell/src/platform.rs), using `primary_height - y - height`. AX already measures downward. Test a display above the primary in points.
- [`LSUIElement`](../../packaging/macos/Info.plist) keeps the daemon out of the Dock. [Settings](../../crates/gram-shell/src/settings_window.rs) needs Regular activation while open. Raise that window and restore Accessory on close. A callback from an older window must not hide a new one.

### Setup names a pane the writer cannot find

Use the [shared wording](../../crates/gram-macos/src/setup/guidance.rs). On macOS 14 through 26, direct the writer to Accessibility.
On 27+, System & App Protection Override can offer Choose Apps. Explain Always for selected apps. Override System Protections covers all apps.
Test both the setup sheet and Help with [these steps](../onboarding.md#macos-setup-and-reset-checks).

## Linux editors, Wayland and tray

### A link moves the selection or a paragraph disappears

Chromium exposes text blocks and inline nodes separately. Moving across adjacent inline nodes can reveal hidden punctuation and invalidate offsets.
[`verify_move`](../../crates/gram-linux/src/atspi/chromium_field.rs) guards the move. Refuse an unplaceable selection, including one reported only by the outer editor.
Use a zero-length selection to place the caret. `SetCaretOffset` can move focus to a link.

Adding a paragraph can invalidate saved child handles. Refresh them for a fresh Fix only while the original editor still owns focus.
[Refresh tests](../../crates/gram-linux/src/atspi/refresh_tests.rs) assert that gram never reads the newly focused editor. Keep [the fcitx5 revision guard](../../crates/gram-linux/src/chromium.rs) even after AT-SPI shows the selection.

### The card covers a Qt field or swallows a click

- Qt 5 Designer reported a dock rectangle 99 px high for a 22 px input. [The measurements](../linux-writes.md#surface-placement-in-qt-on-wayland) explain the origin correction. Keep the [corrected field clear](../../crates/gram-linux/src/geometry.rs) even when the caret supplies a better horizontal position.
- Rune's Wayland layer-shell path supplies no background blur. [Draw Cobalt](../../crates/gram-shell/src/lib.rs) for both platforms. Clamp the transparent shadow margin to the work area on three sides. Add 0 px toward the field.
- A transparent pixel can still intercept input. Use `OverlayInput::None` for passive views and `Regions` for visible controls. Test closing and folding with [the input region cases](../../crates/gram-shell/src/lib.rs) and [placement fixtures](../../scripts/check-placement.sh).

### The muted tray shows the launcher icon

Qt drops hyphenated suffixes during fallback. A name starting with `gram-` can resolve to `gram`.
Keep the [`gram.tray` names](../../crates/gram/src/host/tray.rs). [The Linux bundle](../../scripts/build-release.sh) also copies extensionless files into the [advertised icon directory](../../crates/gram/src/host/tray/sni.rs) for Quickshell.

### Reset risks overwriting custom binds

[The ownership test](../../crates/gram-linux/src/setup/shortcuts.rs) compares `hypr/gram.lua` byte for byte with `gram/hypr-gram.lua.written`.
It stores the bytes themselves. Without a record, only the exact old default qualifies.
Preserve later edits, including whitespace. Recheck after consent. Test a file change while the prompt is open.

### The protocol looks right but the loaded add-on is old

Cargo leaves `libgramaddon.so` alone. Even a matching [version](../../addon/VERSION) can hide an older implementation.
[The real add-on fixture](../../crates/gram-linux/src/addon/fcitx.rs) compares build time with the C++ source and version.
[Rebuild with CMake](01-first-hour.md#build-and-widen-the-test-run) and use a fresh private session. Bump the version for protocol changes and rename the interface for breaking changes.

### A reload test passes only on Linux

[Inotify](../../crates/gram/src/host/watch/inotify.rs) reports close after a write and moves. [FSEvents](../../crates/gram/src/host/watch/fsevents.rs) groups events without a close notification.
The Mac watcher waits for 100 ms of quiet or one second of activity. A paused writer can expose an incomplete file.
In [reload tests](../../crates/gram/tests/live_reload.rs), wait for watch startup, then the creation event, then edit. Compare contents after each wake.

## Core, models and text

| Symptom | Cause and regression case |
| --- | --- |
| A mention vanishes | `U+FFFC` can stand for a rich object. [Protect it](../../crates/gram-core/src/protected.rs) even when a model removes it. On Mac, its presence anywhere rules out [whole-value fallback](../../crates/gram-macos/src/write.rs). Test an edit beside the object. |
| Fix straightens an apostrophe | For `staying.i’ve` the model returns `staying. I've`. The inserted space shifts the quote. [Align words and marks](../../crates/gram-core/src/llm_correction/writer_forms.rs) so [Fix and Review](../../crates/gram-core/tests/review.rs) produce `staying. I’ve` and Undo restores the original. |
| Paragraphs merge after a Correction | [`LINE_BREAKS`](../../crates/gram-core/src/platform.rs) includes LF, CR, NEL (`\u{0085}`), `\u{2028}` and `\u{2029}`. Test [CRLF and Unicode separators](../../crates/gram-core/tests/llm_correction.rs). Splitting only on LF misses real boundaries. |
| Review creates a grammar error | [Link the article and following word](../../crates/gram-core/src/review.rs) for `a` ↔ `an`. A checklist or revert row must not separate them. Test both accepting and skipping. |
| A selection changes half a word | A fragment can look like a typo in isolation. [Guard the passage edges](../../crates/gram-core/src/correction_run.rs) against field context. Withhold [the linked article](../../crates/gram-core/tests/review.rs) with a cut word and still allow independent Corrections. |

## UI, builds and releases

| Symptom | Cause and prevention |
| --- | --- |
| Search cannot find a setting | [The section table](../../crates/gram-shell/src/settings/sections.rs) feeds sidebar, content and [search](../../crates/gram-shell/src/settings/search.rs). Add public metadata and the availability rule there. Search must never index user-entered values. |
| Rune builds locally but fails with the lockfile | Keep every [workspace patch](../../Cargo.toml) aligned with the [shell's Rune revision](../../crates/gram-shell/Cargo.toml). Update the pin, patches and lockfile together. |
| Provider tests run zero cases | [Feature conditions](../../crates/gram/tests/openai_compatible.rs) can remove an entire suite. Run [both builds](01-first-hour.md#build-and-widen-the-test-run). The [Mac tester](../../crates/gram/src/host/desktop/macos.rs) refuses to launch a nonempty `GRAM_DAEMON` override because it could start an all-provider daemon. |
| The dependency audit needs a waiver | [`deny.toml`](../../deny.toml) records `RUSTSEC-2026-0724`. AT-SPI dependencies, Rune's `accesskit_unix` and `ksni` still require `zbus` 5. Revisit the exception when all support the fixed line, 6.9.0 or later. |
| `macos-15` cancels before any step | [Retry policy](../../scripts/ci-retry-macos.py) requires evidence of runner acquisition failure, no runner or steps, the current head and expected sibling results. [The retry workflow](../../.github/workflows/retry-macos.yml) can retry once. A general capacity warning alone is insufficient. |
| Release stops before upload | [Draft selection](../../scripts/release_linux.py) requires exactly one draft prerelease named `Gram X.Y.Z beta for Linux and macOS` targeting `main`. Create it before tagging. [Linux Release](../../.github/workflows/release.yml) needs protected `release` approval for both `prepare-key-check` and `sign-linux`. Leave a failed draft unpublished. |
| Public hygiene fails | Keep private notes, personal paths, credentials and personal email out of files and commits. Use GitHub's noreply address. Run [`scripts/check-public-hygiene.sh origin/main`](../../scripts/check-public-hygiene.sh) before pushing. Its scan includes untracked files that Git does not ignore. |

[Back to the task map](README.md#i-want-to-change)
