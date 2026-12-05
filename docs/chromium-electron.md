# Chromium, Electron, Slack and Discord

gram works in Chromium-based browsers and in Electron apps such as Slack and Discord. This page says how, what limits apply, and the steps a tester does by hand until Setup (GRAM-41) does them.

## How gram works here

* **Read.** gram reads the field through AT-SPI, as in every app. Chromium shows a web page to AT-SPI only when accessibility is on (see below). When Chromium exposes a rich editor as supported editable paragraph child blocks (`<p>` or `<div>`), gram joins their text into one read and projects your caret or selection onto the joined text. A selection that crosses blocks is read as one bounded passage with its exact projected range. Every direct child of the editor must be such a block. If one is not (for example, a bulleted list, `<ul>`), gram does not join any of them. It reads the active child (the one with your caret or selection) when it can identify one. Otherwise it may stay on the outer editor, for example when your selection spans several children. The outer editor's own text holds only placeholders for its children.
* **Read cap.** gram reads up to **4000 bytes** around your selection or caret. It trims at spaces where it can without dropping the selection. The capsule says **"Only part of this field was checked"** after a Fix. gram changes only text inside that part.
* **Write.** gram uses AT-SPI to select each Correction's range in the paragraph block that owns it. The [fcitx5 add-on](addon-dbus.md) sends each change separately, so formatting between Corrections stays in place. Rust checks the focused field and the whole bounded snapshot before each write. The add-on checks the projected block context around the edit. A deletion uses one request to delete the characters before the caret. A Correction whose range crosses a block boundary is refused in this grouped path. In a cross-block selection, Corrections that each sit inside one block still apply.
* **Embedded objects.** Inline child elements show to AT-SPI as `U+FFFC` placeholder characters. gram treats every `U+FFFC` as hard **Protected text**, so no Correction can edit or delete an embedded object.
* **Guard.** gram checks the text and selection again before each write. The add-on refuses to write during composition, after a key press, or after a change of input context. If something interrupts a batch, earlier Corrections stay applied and gram stops sending changes.
* **Undo.** Press `Ctrl+Z` within four seconds to undo the whole batch through gram, as long as the field still holds the expected text. After four seconds, the app handles `Ctrl+Z`. In rich editors, the app can give separate Corrections separate undo steps. [Chromium accessibility selection code](https://chromium.googlesource.com/chromium/src/+/9f771c84231a80894401b400f1a0d9ce34db6019/third_party/blink/renderer/modules/accessibility/ax_selection.cc#407)
* **Which route.** gram-linux asks the app for its toolkit name. Chromium and Electron write through the add-on. Other apps use toolkit editing when available. The core asks for one guarded batch in either case.

## What you need

1. gram's fcitx5 add-on, loaded: see "Install by hand" in [addon-dbus.md](addon-dbus.md). Restart fcitx5 once.
2. gram running **before** you start the app. gram turns the accessibility switch on while it listens.
3. The app on Wayland with the input method working: type in a field with fcitx5 running. Chromium 138 and later does this by default. For an older bundled Electron, add `--enable-wayland-ime --wayland-text-input-version=3` next to the flag in the steps below.
4. Accessibility on **at launch**. Chromium and Electron check once at start and never again. After you change a file below, quit the app fully and start it again.

## Chromium, Google Chrome and Omarchy web apps (Discord on Omarchy)

Omarchy's Discord, and every other Omarchy web app, runs in Chromium or Google Chrome app mode (when Chrome is installed, `omarchy-launch-webapp` prefers `google-chrome.desktop`). Chromium reads `~/.config/chromium-flags.conf` and Google Chrome reads `~/.config/chrome-flags.conf`. `gram setup` configures both (along with `brave-flags.conf`, `vivaldi-stable.conf`, `claude-desktop-flags.conf`, and `code-flags.conf` when those apps are installed).

1. Add one line to `~/.config/chromium-flags.conf` (and `~/.config/chrome-flags.conf` if Google Chrome is installed):

   ```
   --force-renderer-accessibility
   ```

2. Quit every Chromium/Chrome window and web app. Start gram. Start the app again.

If gram cannot reach a field, start the app once with the environment variable too:

```sh
ACCESSIBILITY_ENABLED=1 chromium
```

## Slack (bundled Electron)

Slack ships its own Electron. It ignores `chromium-flags.conf` and every Electron flags file. Give it a launcher of your own:

1. Copy the system entry:

   ```sh
   mkdir -p ~/.local/share/applications
   cp /usr/share/applications/slack.desktop ~/.local/share/applications/slack.desktop
   ```

2. In your copy, change the `Exec=` line. `%U` stays at the end:

   ```
   Exec=env ACCESSIBILITY_ENABLED=1 /usr/bin/slack --force-renderer-accessibility %U
   ```

3. Quit Slack fully, including its tray process. Start it from the launcher.

Slack needs both the flag and the variable. The flag alone gives no web tree.

The same recipe fits any other bundled Electron app: copy its `.desktop` file, put `env ACCESSIBILITY_ENABLED=1` in front of the command and `--force-renderer-accessibility` after it.

## Electron from the system package

Apps run with Arch's own `electron` packages read `~/.config/electron-flags.conf`, or `~/.config/electron<N>-flags.conf` for a numbered package. Put `--force-renderer-accessibility` on its own line there. Start the app with `ACCESSIBILITY_ENABLED=1` in front the first time.

## Check that it works

1. Focus a text field in the app. Type `teh dog and recieve it`.
2. Press `Super+.`. The field should read `the dog and receive it` and the capsule should say `2 fixed`.
3. Press `Ctrl+Z` within four seconds. The field should read `teh dog and recieve it` again.
4. Type `I saw the the movie last night.` in a fresh field and press `Super+.`. Wait five seconds, then press `Ctrl+Z` once. The repeated `the` should return.
5. Paste a field of more than 4000 bytes and press `Super+.`. Only the text near your caret changes. The capsule should end with `Only part of this field was checked`.


If nothing happens, run `gram doctor`. It prints each check with a ✓ or a one-line fix. Also check that the add-on version answers (`gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon --method org.gram.Addon3.Version`), gram was running before the app started, and the app was fully restarted after the flag change.

## Limits

* gram's undo is exact: it reverses only the Corrections it sent, as long as the field still holds the text gram left. If a batch is interrupted (you type, or focus moves), gram reports only the Corrections it sent and builds its undo for those. The notice says when an undo restores only part of a batch.
* The app's own undo can need several steps. Chromium closes the current typing group when accessibility moves a rich-text selection, and gram selects each Correction's range before it sends the edit. So one `Ctrl+Z` in the app after the four-second window may undo only one of several separate Corrections. Within four seconds, gram's own undo reverses the whole batch.
* A deletion-only Correction, and gram's undo of an insertion-only Correction, use a request to delete the characters before the caret, because Chromium ignores an empty commit. A live check that Chromium treats this as one undo step is still pending.
* In the grouped paragraph path, gram refuses a Correction that crosses a paragraph boundary or introduces a newline. Committing one would rewrite the paragraph break and could change each paragraph's formatting (a list, a quote). gram stops the batch at that Correction, and earlier Corrections stay applied. A cross-block selection can still apply Corrections that each sit inside one block.
* In the grouped paragraph path, if the editor reports a selection but no paragraph block holds any of it (for example, only the break between two paragraphs is selected), gram changes nothing and says the text changed. The first read for a Fix, and the last check before the first edit, never read again: a later read could show only a caret where you had selected something. Only while gram waits for the app to show its own selection or edit does it read again, because a selection that is moving can look like this.
* A selection larger than 4000 bytes: gram corrects the first 4000 bytes of it.
* Chromium can take a moment to show an edit. For each edit, gram waits up to one second, its reads of the field included, for the app to show its selection and then the edit. If a field is too slow to read for that, gram still looks three times for each.
* Real Chromium, Slack and Discord fields have not been checked live yet. See `scripts/check-chromium.sh`.
