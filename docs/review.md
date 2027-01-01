# Fix and Review

Use [Fix](config.md#shortcuts-hotkeys) or `gram trigger fix` to apply Corrections as they arrive. Keep the original field focused. When the Undo cue appears, press Ctrl+Z on Linux or Cmd+Z on macOS to restore the batch. The default four seconds start when the write finishes. On Linux the cue requires a compatible [fcitx5 add-on](addon-dbus.md).

During a check, a captured Esc stops the next change. You can still undo earlier changes. Pressing Fix again on the same text shares the result without extending Undo. If you type or change the selection, press again for a new check. See [repeat Fix](architecture.md#repeat-fix-and-undo).

AI Fix and Review keep common contractions such as `they're working` and `I’ve been` when the model only spells them out.
They can still correct `their working` to `they're working` or capitalize `i’ve` without changing the apostrophe.
Local AI keeps the [invisible marker](rewrite.md#the-local-llm-checks-one-sentence-at-a-time) that some web editors use for a blank paragraph.
In Review, you can skip the capital in the next paragraph and still accept a later spelling correction.

## Review

Review shows one step at a time. Accept or skip each step without leaving the field.

Start Review with the [Review shortcut](config.md#shortcuts-hotkeys) or run `gram trigger review`. Review checks the selection or the whole field with the selected Correction engine, even when [Instant spelling-only Fix](config.md#labs) is on. Review changes nothing until the user accepts a step.

## Selection and Protected text

When the model reduces several blank lines to one, Fix and Review keep the original gap.
The last word before a signature can still get its own Correction.
This applies to repeated line feeds or repeated CRLF pairs.
If the model also changes indentation or removes the gap, gram skips the combined change.

When a selection cuts through a word or Protected text, Fix and Review skip edits to the fragment. For example, selecting the end of a link and the words after it still lets you fix a typo in those words. Select the whole word to check its spelling.

Fix and Review preserve recognized paths, shell assignments such as `PATH=/opt/teh/bin`, and shell command lines that start with a `$` prompt. Put a bare command such as `cargo check` in backticks to mark it as code in prose.

Core finds cut words and hard-protected spans in the available snapshot with the current Dictionary. If they cover the selection, it sends nothing. Otherwise the engine receives only the selection. Core checks selection-relative UTF-8 byte ranges and drops whole linked steps that touch a fragment.

Match handles and identifiers separately from domains so overlapping spans stay protected. This covers dotted handles, leading `::`, `parse::<usize>()` and `item->render()`. Pair each `${` with its closing brace on the same line, even in nested variables. At selection edges, keep attached digits and slash-linked words together. The same abbreviation rule protects names after titles in selections and whole fields. Never change embedded objects (`U+FFFC`).

Built-in spelling uses the snapshot to avoid adding a capital at a clipped start. It preserves lexical capitals and filters the original byte ranges.

## Peek before Fix

Turn on **Peek before Fix** in [Settings → Labs](config.md#labs) to preview a whole batch in another app. It is off by default.

1. Press Fix once. gram checks the selection or field and lists each proposed change as `from → to`. The text stays unchanged.
2. Read the list. gram ignores extra presses during the check and for the first 250 ms after the card appears.
3. Press Fix again to apply the list in one guarded write. One Undo restores the original text.

In the list, `∅` marks an empty side of an insertion or deletion. Dots show repeated spaces and spaces at the edges of a change.
Keep typing, switch fields or press `Esc` to dismiss the preview. If gram cannot capture `Esc`, the cue says “type to dismiss”.
The preview closes after one minute or when you change [Instant spelling-only Fix](config.md#labs). If the text or selection changes before the write, gram discards the batch.
If the full list cannot fit, gram suggests Review and makes no changes. You can also select a shorter passage.

**Pre-checked checklist** in Labs opens this preview even if **Peek before Fix** is off.
Every row starts checked. Click a row to skip it or include it again. The count shows how many changes you selected.
Press Fix again after the updated list appears. If you clear every check box, Fix closes the preview without writing.
Linked edits, such as `a aple → an apple`, share one row. If gram can read only part of the field, use Review instead.

![Peek with the middle change unchecked](images/change-card-labs/checklist.png)

Core normalizes the batch against the original snapshot. `SurfaceState::Peek` requires space for every row. Each toggle changes a flag and restarts the 250 ms wait after the new `SurfaceDrawn`. A fresh Fix verifies the snapshot, filters the original edits and calls `FixRun::write`. Both Labs cards group linked changes with `review_steps`.

The Review shortcut still starts step-by-step Review. During a preview it discards the batch and starts a fresh Review of the current selection or field.
Practice in Settings keeps its usual controls.

## Click to revert

Turn on **Click to revert** in [Settings → Labs](config.md#labs) to undo one change after Fix.
Click a row marked ↶ to restore its original text. Linked edits stay together. The row disappears and the count drops.
Only the listed changes take clicks. The `+N more` line and the capsule do not.

You have seven seconds from the end of Fix. A click does not restart the timer.
While the Undo cue is visible, press `Ctrl+Z` on Linux or `Cmd+Z` on macOS to undo all remaining changes.
If the field loses focus or its text changes, gram refuses the click.
If gram can read only part of the field, the card keeps its usual four-second Undo window without clickable rows.

Core accepts only a drawn row on the current card. It compares the full written text, submits one guarded inverse and waits for confirmation. It then updates the expected text and shifts later inverse ranges by the byte difference.

![Fix result with one revert arrow per row](images/change-card-labs/revert.png)

## What the user sees

* The card header reads "Review · i/N", with the status orb on the card's corner when there is room. Near the left edge, gram can extend the card to the right of a field or caret and omit the orb. The card still needs room above or below the anchor, inside the editor window and the current display's work area.
* The card shows `from → to`, a line of context, one dot per step, and clickable **Accept**, **Skip**, and **Close** buttons, each with its shortcut beside or under its label. The dots are green for accepted, dim for skipped and warm for the current step.
* Review needs the card. If the field has no room for it, or gram cannot place the field, Review shows "No room for the Review card" and the keys stay with the app.

Review defaults to Local AI. If you skip the download after Welcome, Review offers the selected model before checking the passage.
Choose **Download** or **Cancel**. Once the model is ready, press the Review shortcut again.

In builds with all providers, if Review asks you to unlock the keyring,
unlock it and press the Review shortcut again. See
[Provider key handling](rewrite.md#provider-keys).

With Local AI, sentences are checked one at a time, so the first card shows while the rest of the text is still being checked. The total and the dots on the card grow as more steps are found, for example from "1/1" to "1/3". The card keeps its place and its keys. If the user answers faster than the model, the busy orb shows until the next step, with `Esc` caught where gram can catch keys. Where it cannot, a trigger key pressed during that wait does nothing. It is still one Review, with one result and one undo. Bring your own AI checks the whole text first, so the total appears with the first card.

## Keys

| Where gram can catch keys in the field | Key | Effect |
|---|---|---|
| Yes (macOS with capture, Linux with a compatible input context) | `Enter` | Accept. The Correction lands in the field at once. |
| | `Shift+Enter` | Skip. |
| | `Esc` | Stop, including while gram checks the text before showing a card. Previously accepted changes stay in the field. |
| No (for example Qt5 or a denied macOS event tap) | The Fix shortcut (`Super+.` on Hyprland, `Ctrl+.` on macOS by default) | Accept. |
| | The Review shortcut (`Super+Shift+.` on Hyprland, `Ctrl+Shift+.` on macOS by default) | Skip. |
| | The Rewrite shortcut (`Super+Alt+.` on Hyprland, `Ctrl+,` on macOS by default) | Close. What was accepted stays and nothing else changes. No Rewrite starts. The card shows the active shortcuts. |

On macOS, use Return for Enter. If gram cannot capture the card keys, the card follows the current keyboard layout even while it is open. For example, switch from US to plain Dvorak with the defaults and the buttons show `Ctrl+V`, `Ctrl+Shift+V` and `Ctrl+W`. If a shortcut becomes unavailable, click its button instead.

If gram rejects the settings file at startup on macOS, it registers no shortcuts. You can still run `gram trigger review`. If key capture also fails, the card shows **Accept**, **Skip** and **Close** without shortcut hints. Fix the file and restart gram to register the shortcuts.

Where gram cannot catch keys, `Esc` goes to the app, so the Rewrite shortcut closes Review instead. The **Close** button shows it only if the system uses it. If the shortcut is not set up, the button shows none; click it. When the three shortcuts do not fit on one line, Close's goes under its label. Long custom shortcuts or a narrow card put all three under their labels. The app's own `Ctrl+Z` may not undo an accepted change there, see [linux-writes.md](linux-writes.md#the-apps-own-undo-in-qt).

The Rewrite shortcut closes only a card that is on screen. A press before the card is drawn, such as one made while an accepted change is being written, does nothing. After the press that closes Review, gram ignores more Rewrite presses until none has come for 500 ms, so a double press does not start a Rewrite. Another gram shortcut ends that wait at once.

Review ends by itself after a minute of no answer, or when focus leaves the field.

Review shows captured key hints only after the platform confirms capture. If capture ends, Review hides the hints before it checks focus and tries again. If capture fails in the same field, Review uses the trigger keys. The card buttons show the keys that work, truncating long custom shortcuts or dropping shortcuts only if the card has no room for them.

Other presses of the trigger keys follow the usual rule: where keys are caught, the Fix shortcut starts a Fix, the Review shortcut starts Review again and the Rewrite shortcut starts a Rewrite, and each cancels the Review that is open.

## Clicking buttons

* **Accept** is the main light blue button; **Skip** and right-aligned **Close** are quieter buttons. Clicking each button routes through the exact same core path as its keyboard shortcut (`Enter` / Fix shortcut to accept, `Shift+Enter` / Review shortcut to skip, `Esc` / Rewrite shortcut to close and keep already accepted changes).
* Focus, caret, and selection never leave the text field when clicking a button (`OverlayInput::Regions` with `KeyPolicy::None` on Wayland and a non-activating panel on macOS).
* Only the button rectangles take pointer input. Clicking anywhere else on the card, the orb, the shadow, or the transparent margin passes through to the app below, and the input region clears as soon as the card closes or folds.
* Buttons answer only once the card is drawn (`Command::SurfaceDrawn`), require the press and release to stay on that same card, carry the card's identity (`SurfaceFrame`), and ignore a follow-up press that continues an answering click run within the double-click interval so a double click or a click while a guarded write is running cannot answer the next card. If the app closes or changes the field because of a click, gram writes nothing and ends Review.

## Key lease

On Linux, the fcitx5 add-on catches the keys. On macOS, gram uses a temporary event tap for the focused editor process. Review requests only Esc while the busy orb shows. Once the card appears, Review requests Enter, Shift+Enter and Esc for 60 seconds. Each accept or skip starts a fresh 60 seconds for the next card. Capture ends when the field loses focus or the deadline passes.

gram shows each card first. It catches `Enter` and `Shift+Enter` and accepts button clicks only after the shell reports that card drawn and presented (`Command::SurfaceDrawn`), so no key or click answers a card that is not on screen yet. A card that replaces another waits for its own report; until then `Enter`, `Shift+Enter`, and button clicks do nothing. Rewrite pages use the same signal. The 60 s lease is the life of the card. A key, button click, or trigger that arrives at or after the deadline is handled as if the timer had fired first: the card is gone, so the key or click answers nothing. A press of the Fix shortcut that arrives then starts a fresh Fix: the old card is cleared without an Idle surface, so the waiting `gram trigger fix` is answered by the new Fix and not by the old card's dismissal. The Rewrite shortcut at that point likewise starts a fresh Rewrite.

If focus moves while a card is prepared, Review ends without a card. Where the trigger keys answer or close the card, a trigger rechecks that the field still has focus before it answers, because a queued trigger can reach the core before the focus event does.

If the focus moves to another field while Review reads and checks the text, gram drops the card and shows nothing. It looks at what holds focus before it shows the card, so a focus event from another object in the same window does not cancel the check.

After the last step, Linux can capture Ctrl+Z and Esc for four seconds. macOS can capture Cmd+Z once and leaves Esc with the editor.

## Writing and undo

* Each accepted step is its own guarded replace. gram checks that the field still holds the text it last wrote, writes, then moves later ranges by the length change.
* If the field changed meanwhile, gram writes nothing, shows "Text changed. Press again." and ends Review. What was accepted before stays.
* If part of the text could not be checked, the result adds "Only part of this field was checked".
* At the end the Apply card lists only the accepted changes, as "N fixed · M skipped", with the capsule showing the Undo shortcut while gram holds it. Where gram cannot catch keys, the capsule shows only the outcome. If every step was skipped, gram says "No changes · M skipped".
* Within four seconds, press the Undo shortcut to restore all accepted steps in one guarded batch. Keep the same field focused and its text unchanged. In Chromium and Electron on Linux, gram restores each accepted step separately to preserve paragraph breaks and formatting between steps. Other editors keep one replacement across the accepted steps.
* `Esc` stops at once and shows no Apply card. What was accepted stays; the app's own undo applies.

## Steps and dependent Corrections

`diff_llm_corrections` compares character and word boundaries even if the word count stays the same. When an LLM splits or joins words, the change can shift a word into the next edit. Review shows these linked edits on one card. Accept or skip the whole change. If any part touches a Dictionary word or other Protected text, Fix and Review leave the group alone. You can still accept an independent typo fix beside it.

A step is one Correction, except that an article change (`a` ↔ `an`, in any case, not a change of case alone) and the Correction that rewrites the word right after it (only whitespace between, both sides a word) are one step, written as one replace. A comma deletion or a capital-only change next to an article stays its own step. See the [grouping evidence](review-dependencies.md).

## Tests

* Core seam: `crates/gram-core/tests/review.rs`. Steps that arrive one sentence at a time: `crates/gram-core/tests/correction_run.rs`.
* Live: `scripts/check-review.sh target/debug/gram target/addon` (needs `labwc` as the private parent compositor).

## Live acceptance

`scripts/check-review.sh` runs on `scripts/lib/private-session.sh` (a private headless `labwc` + nested Hyprland). It verifies key-caught Review in GTK3 and Chromium, fallback trigger-key Review in Qt5 (real key presses through the private compositor's binds, including closing by the Rewrite shortcut and the Qt5 app's own `Ctrl+Z`), and clicking the **Accept**, **Skip**, and **Close** buttons (plus double-click safety and click-through on non-button areas) in GTK3 and Chromium while focus, caret, and selection stay in the field. In the Chromium case the page copies the keys, clicks, selection, and whether the textarea has focus into the window title, so the check reads real evidence from the browser.

Pending, to run on a person's live hardware: clicking the buttons on a real Linux desktop, clicking on a real Mac, the Firefox case without a fixture, the screen reader check, and a look at the card and capsule on a real screen ("1 fixed · 1 skipped" must fit its capsule).
