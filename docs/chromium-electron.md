# Chromium, Electron, Slack and Discord

See [macOS](#macos) for Chromium and Electron on Mac. The Linux steps below cover
Text access, launcher setup, and its limits.

## How gram works on Linux

If you add or remove a paragraph after Fix, press Fix again to check the edited text.
Gram refreshes the paragraph list only while that editor still has focus.
If focus moves, the new editor needs its own press. One Undo reverts only the new corrections.

* **Read.** gram reads the field through AT-SPI, as in every app. Chromium shows a web page to AT-SPI only when accessibility is on (see below). When Chromium exposes a rich editor as supported editable paragraph child blocks (`<p>` or `<div>`), gram joins their text into one read and projects your caret or selection onto the joined text. A selection that crosses blocks is read as one bounded passage with its exact projected range. Every direct child of the editor must be such a block. If one is not (for example, a bulleted list, `<ul>`), gram does not join any of them. It reads the active child (the one with your caret or selection) when it can identify one. Otherwise it may stay on the outer editor, for example when your selection spans several children. The outer editor's own text holds only placeholders for its children.
* **Read cap.** gram reads up to **4000 bytes** around your selection or caret. It trims at spaces where it can without dropping the selection. The capsule says **"Only part of this field was checked"** after a Fix. gram changes only text inside that part.
  If a correction makes that part longer, pressing Fix again compares exactly the part gram wrote, even when it now exceeds 4000 bytes. Moving the caret outside that part or making a new selection starts a fresh check on the next press. If gram cannot locate the caret or confirm a selection, the repeat leaves the existing Undo alone.
* **Write.** The toolkit name selects the route. Chromium and Electron use [guarded fcitx5 commits](addon-dbus.md#writes). Each Correction must fit its [own block](linux-writes.md#chromium-paragraphs). Separate commits keep formatting between Corrections. Deletions remove characters before the caret. Composition, a new key or a changed input context can stop the batch. Earlier changes stay.
* **Embedded objects.** AT-SPI represents inline objects as `U+FFFC`. Corrections can never change or delete them.
* **Undo.** Press `Ctrl+Z` while the Undo cue appears to undo the whole batch through gram, as long as the field still holds the expected text. After [Review](review.md#writing-and-undo), gram reverses only the accepted steps and leaves the content between them intact. The window lasts four seconds by default, or seven with [Click to revert](review.md#click-to-revert) on a fully read field. Afterward the app handles a new `Ctrl+Z` press. In rich editors, the app can give separate Corrections separate undo steps. [Chromium accessibility selection code](https://chromium.googlesource.com/chromium/src/+/9f771c84231a80894401b400f1a0d9ce34db6019/third_party/blink/renderer/modules/accessibility/ax_selection.cc#407)

### Read-only spelling

An editor can expose only the nearby paragraphs, even when the exposed text fits under the read cap. [Spelling in other apps](config.md#spelling-in-other-apps-on-linux) uses the local word and measured caret. A suggestion says nothing about coverage of the rest of the document. It does not enable in-place acceptance or change any write guard.

### Caret placement in tall editors

The capsule can follow the typing position in a tall Chromium or Electron
editor. The viewport is the part of the window that displays the page.
For a window-relative AT-SPI query, Chromium measures characters from the
viewport's origin. gram converts the character position and viewport offset
to logical pixels before clipping the caret to the viewport and scroll containers.
If the viewport or a visible caret is unavailable, gram uses the usual field
placement.

## Setup finds app launchers

`gram setup`, `gram doctor`, and **Settings → Help & Troubleshooting** scan `$XDG_DATA_HOME/applications` first, then each `applications` directory under `$XDG_DATA_DIRS`. A user entry wins over a system entry with the same ID. Setup skips `Hidden=true` entries and Omarchy web apps. It keeps `NoDisplay=true` entries, so a URI handler for the same app gets the same change. Entries that launch the same executable appear as one app, except apps that share a system `electron` runtime. Symlinked aliases are replaced before anything they point through, so one run covers a whole chain.

Setup recognizes a short legacy list (Slack, Discord, Signal, Obsidian, Cursor, Notion, T3 Code), `X-Electron=true`, an `electron` or `electron<N>` runtime, or installed Electron resources. It does not match every `.AppImage`. For an unknown type-2 AppImage, optional `7z` reads the SquashFS listing read-only. gram never runs or extracts the image. Without `7z`, or when it fails, an unknown AppImage is skipped.

Setup also recognizes `grok-bot.desktop` when it runs `grok-bot`. If Grok Bot exposes only a window frame, gram does not show the automatic prompt. Open **Settings → Help & Troubleshooting → Text access for apps**. Select **Enable Text access** next to **Grok Bot**. Quit Grok Bot completely and reopen it from the launcher. With Text access enabled, offline checks on Grok Bot 1.11.3 and 1.15.1 exposed the web document and its controls. Chat editing after sign-in remains unverified.

**Password managers are excluded.** Setup never offers or changes a launcher for 1Password, Bitwarden, KeePassXC, Proton Pass, Enpass or Dashlane, and `gram setup --yes` does not either. Renderer accessibility would expose their windows to every program on the accessibility bus. gram matches the desktop ID, name, `StartupWMClass` and program name, after it decodes the quoting in `Exec=`. There is no opt-in. `gram reset` still restores a password-manager launcher that gram changed earlier.

The exclusion covers launchers only. The session variables and `electron-flags.conf` that Setup writes are not per app: a password manager that reads them (for example, one started with the system `electron` command) can still get them.

Setup writes a user launcher override with `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility`. It keeps the original in a backup or source copy, keeps an exact copy of what it wrote in `<app>.desktop.gram-written`, and refreshes the desktop database after a batch, so MIME and `x-scheme-handler` aliases update. The change takes effect at the next launch.

On the first trigger in a recognized app that has no AT-SPI tree, gram shows **Enable Text access for … in Settings → Help & Troubleshooting**. If the launcher already has the flags, it shows **Restart … so gram can reach it** instead. Click the button next to the named app to approve its launcher changes (during the first-run guided wizard, **Text access for apps** sits below the current step collapsed under **Show apps** so the wizard stays visible). Open **Technical details** to inspect the paths and flags before you click. Quit the app completely, including its tray process, and open it once from the launcher. If a launcher that gram changed no longer has the settings (for example, after an app update), Settings shows **Restore Text access**. **Restarts** in **Settings → Help & Troubleshooting** lists open apps whose window class matches a discovered launcher and that gram cannot read yet.

### Discovery and write rules

The shared implementation lives in `crates/gram-linux/src/desktop.rs` and `setup.rs`.

- The default search starts in `~/.local/share/applications`, then uses `/usr/local/share:/usr/share`. In tests `GRAM_APPLICATION_DIRS` replaces the system search. Even a hidden user entry masks the system entry. Skip `omarchy-launch-webapp`, Flatpak, Snap, `sh` and `bash` wrappers.
- Check for `resources/app.asar`, `app.asar` or `resources/app/package.json` with `chrome_crashpad_handler`. The SquashFS listing can also identify Chromium runtime files. Known IDs and `X-Electron` work without `7z`. Tests use `OmarchySetup::with_appimage_inspector` and `crates/gram-linux/tests/fixtures/`.
- Only a failed on-request trigger without an AT-SPI application root uses `text_access_app` to map the window class. This lookup reads no field.
- Plan each change before consent and recheck under the lock. Apply only approved changes. Use atomic writes, preserve permissions and never write through symlinks. Process the longest chain first. Set `DBusActivatable=false` when needed. A missing `update-desktop-database` is harmless. Reset also covers apps since uninstalled. See [saved paths](architecture.md#linux).

### What reset does with a launcher

Reset is exact or hands-off. For each launcher it writes, gram keeps the original, an exact copy of what it wrote (`<app>.desktop.gram-written`), and what the launcher was before (`<app>.desktop.gram-kind`: a file, a symlink, or none because gram generated it from the system launcher).

* **The launcher is a regular file with exactly the bytes gram wrote**, and the saved copy that its kind needs is there: reset puts the original file or symlink back, or removes the generated override, and deletes gram's saved files.
* **Anything else** (an app update, your own edit, a symlink where gram wrote a file, a damaged or missing `.gram-written` or `.gram-kind`, a missing saved copy): reset changes nothing. The launcher and the saved files stay, and `gram reset` prints which file it left, which settings to inspect, and where the saved files are.

So after an app update, reset can ask you to clean up by hand:

1. Open the file named in the message, and compare it with the saved files the message lists. gram cannot tell which settings in a changed file are its own.
2. On its `Exec=` lines, look at `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility`. Delete the ones the app or you did not have before (and `env`, if nothing else follows it).
3. If the message mentions `DBusActivatable`, compare that line too. The message says so when gram's own record shows that it changed `true` to `false`.

Same-user tampering with gram's own recovery files is outside the threat model: a program that can write both a launcher and gram's copy of it already controls your session.

**Restoring Text access after a change.** Setup shows the change first, and asks again if the launcher or the saved files change while it is shown. If the changed launcher has none of gram's settings left, gram saves the current file as the new original, so reset can later restore it exactly. If some settings are left, gram edits the launcher and leaves its saved files as they are (it creates none if there were none), so a drifted file never becomes the "original". Reset then leaves the launcher to you, unless it is again exactly what gram recorded. gram does not replace a changed symlink that still has settings. **Technical details** says which case applies.

**Launchers from older gram versions** have no record. Reset restores or removes one only when it is a regular file, byte-identical to what a released gram version would have written for that app from the saved original or from the system launcher. The first release edited only Slack; the next one edited Slack, Discord, T3 Code, Obsidian, Cursor and Notion. Otherwise reset keeps the file and, when the file looks like gram's, says so. Older versions edited the target of a symlinked launcher without noting which file it was, so reset leaves those alone.

## What you need

1. gram's fcitx5 add-on, loaded: `gram setup` installs it, or see "Install by hand" in [addon-dbus.md](addon-dbus.md). Restart fcitx5 once.
2. gram running **before** you start the app. gram turns the accessibility switch on while it listens. With at-spi2-core 2.61 or later, the switch (`org.a11y.Status.IsEnabled`) goes off again when no program listens. That is normal: the launcher flags and environment that Setup writes keep the apps' trees on.
3. The app on Wayland with the input method working: type in a field with fcitx5 running. Chromium 138 and later does this by default. For an older bundled Electron, add `--enable-wayland-ime --wayland-text-input-version=3` next to the flag in the steps below.
4. Accessibility on **at launch**. Chromium and Electron check once at start and never again. After you change a file below, quit the app fully and start it again.

### First Fix after launch

Some editors send the input method their first surrounding text only when gram selects a correction.
Gram can start that selection on the first Fix. If the editor never confirms the text and selection, gram sends no edit.

Some Chromium and Electron windows report their active state only after an accessibility client registers for events.
With **Only when asked**, gram waits for your request.
For a recognized window, gram briefly registers for active state changes if your saved desktop accessibility setting is on.
Skip registration if a gram watch already runs. A transient [bus status](linux-writes.md#accessibility-bus) alone does not grant permission.
The `object:state-changed:active` connection has no signal match. It closes after discovery or cancellation.
The adapter rechecks the Hyprland window and requires AT-SPI `ACTIVE` before field lookup.
If gram cannot read the setting or the setting is off, it skips this step.

The accessibility bus serves all apps. Other apps can see the registration and start exposing their accessibility trees.
On at-spi2-core 2.62.2, the existing watch for a notice can also turn on the saved setting, even after a refused Fix.

gram still requires an active window and a focused editable field. It never repeats your shortcut.
If the editor is still starting, check focus and press Fix again.
If the renderer lacks accessibility support, [check the launcher](#setup-finds-app-launchers) and restart the app.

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

Slack ships its own Electron. Setup adds the launcher override for it. To do the same by hand:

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

The same recipe fits an app that Setup does not recognize: copy its `.desktop` file, put `env ACCESSIBILITY_ENABLED=1` in front of the command and `--force-renderer-accessibility` after it.

## Electron from the system package

Apps run with Arch's own `electron` packages read `~/.config/electron-flags.conf`, or `~/.config/electron<N>-flags.conf` for a numbered package. Setup writes `~/.config/electron-flags.conf`. To do it by hand, put `--force-renderer-accessibility` on its own line there. Start the app with `ACCESSIBILITY_ENABLED=1` in front the first time.

## Check that it works

1. Focus a text field in the app. Type `teh dog and recieve it`.
2. Press `Super+.`. The field should read `The dog and receive it` and the capsule should say `2 fixed · Ctrl+Z undo`. Without the cue, gram does not hold the undo key.
3. Press `Ctrl+Z` within four seconds. The field should read `teh dog and recieve it` again.
4. Type `I saw the the movie last night.` in a fresh field and press `Super+.`. Wait five seconds, then press `Ctrl+Z` once. The repeated `the` should return.
5. Paste a field of more than 4000 bytes and press `Super+.`. Only the text near your caret changes. The capsule should include `Only part of this field was checked`, before the `Ctrl+Z undo` cue.


If nothing happens, run `gram doctor`. It prints each check with a ✓ or a one-line fix. Also check that the add-on version answers (`gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon --method org.gram.Addon3.Version`), gram was running before the app started, and the app was fully restarted after the flag change.

## Signal and T3 Code checks

**Signal.** Run `gram doctor`. If Signal needs a change, the check lists its installed launcher (for example, `signal-desktop.desktop`). If it lists one, run `gram setup` and approve the Signal launcher change. Quit Signal fully, including its tray process, and start it from the launcher. If gram still finds no tree, check that the Signal override Setup created (for example `~/.local/share/applications/signal.desktop`) exists and its `Exec=` line has `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility`, then run `gram doctor` again.

On Hyprland, gram recognizes the window class `signal` for the [first Fix after launch](#first-fix-after-launch) and for restart guidance.
With **Only when asked**, type a misspelled word in a new draft. Press `Super+.` once.
Press `Ctrl+Z` within four seconds to restore the draft. Leave the message unsent.

**T3 Code.** T3 Code can install `t3code.desktop` and `com.t3tools.T3Code.desktop` for the same AppImage. Setup groups them as one app and shows both pending changes under one Settings item. Approve once, quit every T3 Code process, and start it once from the launcher. Check both files for the flags and confirm `gram doctor` reports the app ready. The setup fixture checks both entries after one run. A restart check in a signed-in T3 Code session is pending.

## Caret checks before a write

In a compose body, gram can move the selection across line breaks that
Chromium reports as single line feeds. This includes a blank line made
with two `<br>` elements. The same check applies to Fix, Review, Rewrite
and Undo. In an editable `div`, Rewrite keeps the existing line breaks.
If the preview changes the blank lines or line count, gram refuses
it before writing. The [limits on edits across separate blocks](#limits)
still apply.

Before moving the selection, gram [checks its direction and caret](linux-writes.md#caret-and-selection-checks). A move across [adjacent text nodes](linux-writes.md#chromium-paragraphs) can expose markup or hide a link. This can rule out a safe edit across styled spans. A change within one span can still work. An empty selection keeps focus near a link. gram never asks the editor to take focus back.

AT-SPI selection and Wayland input are separate. A change can arrive after
the last accessibility read or before the input method sees new surrounding
text. The add-on can guard only the state it received, and the editor still
applies the commit separately. If a change races the request to set a
selection, a key pressed during Fix or Undo can replace the selected letters
or land at the edit before gram restores the caret. Undo still checks the
editor and text after a caret move.

Run `scripts/check-chromium.sh target/debug/gram target/addon position` in
the private fixture suite. Build the `write_check` example first. This checks
a stale caret, a fresh correction, and Undo in a textarea and a
plain contenteditable field with Unicode text. It also checks Rewrite and
Undo in a compose body and a multiline textarea. The full Chromium suite covers
Unicode selections and one-step Ctrl+Z.
The adapter tests cover delayed commits.

## Limits

* **Missing accessibility tree.** A Wayland client can send fcitx5 up to 4000 UTF-8 bytes and the cursor and selection offsets. It can omit the text and supplies the sensitive-field hint itself. Without AT-SPI, gram lacks independent field identity, password detection, and selection geometry. The add-on uses the surrounding text to verify edits that gram planned through AT-SPI. See the [Wayland text-input-v3 protocol](https://wayland.app/protocols/text-input-unstable-v3).
* gram's undo is exact: it reverses only the Corrections it sent, as long as the field still holds the text gram left. If a batch is interrupted (you type, or focus moves), Fix reports only the Corrections that it saw in the field, and builds its undo from those confirmed Corrections only. A last Correction that gram sent and could not confirm can be in the field without being in the undo.
* The notice says what gram knows about its undo. **"Undo partly applied."**: gram saw some of the Corrections undone and sent no more. **"Undo could not be verified."**: gram sent an edit, or may have, and did not see the result. The undo can be complete, partial or missing, so check the text. **"Undo skipped. Text changed."**: the undo changed nothing.
* Undo can take several seconds in a field with hundreds of paragraphs. On a very busy machine it can take over 20 seconds. The Corrections come back one by one, and the capsule stays until Undo ends. If gram catches `Ctrl+Z`, the fcitx5 add-on keeps repeats of that press from interrupting Undo or reaching the app. This lasts until you release Z, the field loses focus, or the gram daemon disconnects. Other key presses can still stop Undo. Once gram releases capture, a new `Ctrl+Z` goes to the app.
* gram holds `Ctrl+Z` only for a Fix whose capsule has a place on screen. A field that fills its window has no room beside it, so the capsule goes to the bottom of the window. A field that is out of sight gets no capsule and no gram undo, and `Ctrl+Z` goes to the app.
* The app's own undo can need several steps. Chromium closes the current typing group when accessibility moves a rich-text selection, and gram selects each Correction's range before it sends the edit. So one `Ctrl+Z` in the app after the Undo window may undo only one of several separate Corrections. During that window, gram's own undo reverses the whole batch.
* A deletion-only Correction, and gram's undo of an insertion-only Correction, use a request to delete the characters before the caret, because Chromium ignores an empty commit. A live check that Chromium treats this as one undo step is still pending.
* In a grouped editor, Fix stops at a Correction that crosses a paragraph boundary or introduces a newline. Earlier confirmed Corrections stay applied and one Undo restores them. A selection may span paragraphs when each Correction fits inside one paragraph. A literal `<br>` inside a paragraph has a separate [safety check](linux-writes.md#chromium-paragraphs). If one commit would overwrite that break, gram refuses the batch before the first edit.
* If the outer editor reports a selection that no child block holds, Fix changes nothing and says **Text changed**. This includes selecting only the break between two paragraphs, even when the editor contains a list. The first read for a Fix, and the last check before the first edit, never read again: a later read could show only a caret where you had selected something. Only while gram waits for the app to show its own selection or edit does it read again, because a selection that is moving can look like this.
* **Emoji and other characters outside the Basic Multilingual Plane.** After such a character (an emoji, a flag, a ZWJ sequence), Chromium reports a text selection at the wrong offsets: its AT-SPI `GetSelection` converts UTF-16 offsets to characters twice ([`GetSelectionWithText`](https://chromium.googlesource.com/chromium/src/+/main/ui/accessibility/platform/ax_platform_node_auralinux.cc)). The caret, the text and `SetSelection` are correct. gram corrects each selection that it reads. Sometimes Chromium cannot report a selection at all, for example the `eh` of `😂😂😂 teh`. For a range that gram selected itself, gram then accepts the selection only when the caret is at the end of that range. The add-on still checks the selection's length and the text around it before it commits. If you selected such a range yourself, Fix changes nothing and says **Text changed**. Select a slightly different range, or Fix with only a caret.
* A selection larger than 4000 bytes: gram corrects the first 4000 bytes of it.
* Chromium can take a moment to show an edit. During Fix and Undo, gram allows about one second for each edit, including reads of the field. It still looks at least three times at each stage if those reads take longer. If the add-on needs new surrounding text, gram waits for that update. Before it tries to send the edit, gram checks the exact range, the caret, and the text again. A caret and selection can briefly disagree while the app moves them. gram waits for that move and stops if the caret or range moves elsewhere. After it sends the edit, gram waits for the selection to clear. It then verifies the updated text and caret before starting the next edit. Reading an exact range still requires the live text from the start of the node to the reported selection end.
* The private Chromium suite checks forward and backward selections after emoji and across an empty paragraph. It also checks that Fix refuses a user selection that Chromium cannot report. See `scripts/check-chromium.sh`. Manual checks in Chromium, Slack, and Discord are still pending.

## macOS

Grant gram Accessibility permission in **Settings → Help & Troubleshooting**.
After the Blocklist and secure input checks, gram looks for the focused field.
If focus is missing or on a placeholder, gram checks the frontmost app for
[Electron's `AXManualAccessibility` switch](https://www.electronjs.org/docs/latest/tutorial/accessibility).
If the switch is absent, gram can try `AXEnhancedUserInterface` when the
placeholder is an `AXWebArea`. In known Chromium browsers, gram can also
try it before the web area appears. A native window alone gives gram no
evidence of a web editor.

Gram enables a switch only if it reads as off. It leaves enabled settings
alone and stops on a failed read. It restores a setting it changed when you
switch apps or quit gram normally.

When the app cannot measure a text range, gram tries the caret and then the
editor's frame. If neither is available, gram uses the visible window.

Only editable fields inside a same-process `AXWebArea` use keyboard events. Native fields in the same app use Accessibility. See [macOS write methods](macos-writes.md#write-methods) for selection checks, single-paste Rewrite and Undo, and clipboard limits.

The macOS CI job runs live AppKit fixtures for guarded edits, geometry, and
password-field checks. Portable fixtures cover web editor activation and
restoration, bounds, and guarded keyboard writes. The CI runner could not bring
the disposable Chrome window to the foreground. The app matrix needs a
maintainer check on a Mac.

| App | Field to check |
| --- | --- |
| Chrome and Chromium | A plain textarea, a read-only textarea, and a rich text editor |
| Firefox and Safari | A rich text editor with a blank paragraph |
| An unlisted Electron app such as T3 Code | An unsent draft with two corrections |
| Slack and Discord | A draft in the message composer |
| VS Code | The editor and the search input |
| Notion and Obsidian | A document with several paragraphs |

Use an unsent draft or a disposable document. Type `😀 teh fox`, run Fix,
and make sure that only `teh` changes. Try Undo where gram shows its cue.
In the unlisted app, Chrome, Slack and Firefox, put `teh` in the first paragraph.
Leave a blank line and type `i’ve been teh`. Run Fix and check the first letter, apostrophe,
spaces and paragraph breaks. Repeat with `teh` at the start of the second paragraph.
Check the blank line after each edit, even if gram reports success.
Undo must restore the exact original text and blank line.
In a disposable draft, select both paragraphs with Cmd+A. Use Rewrite and
click **Accept** on a preview that joins them. Repeat with previews that
keep and change the blank line. Each draft must stay unsent and match
the preview. When gram shows the Undo cue, press Cmd+Z once and compare
the entire original, including the blank line. If you type after a Rewrite,
gram must leave your edit alone on Undo.

In Confluence, Slack and Firefox with Gmail, try Local Rewrite with
two paragraphs separated by one blank line. Try Concise, Friendly and Formal.
Look for exactly one blank line in each preview, after Accept and after Undo.
Repeat with a single line break and make sure that no blank line appears.

In Confluence or Slack, add an empty paragraph after the second paragraph.
Drag from the first paragraph to the start of the empty one. Accept a
Rewrite and press Cmd+Z once. Compare the full draft, including the final
empty paragraph. Repeat with a change to the text or selection before
you accept. Gram must leave the changed draft alone.

In Confluence and T3 Code, let the gram Undo cue expire. Press Cmd+Z once.
Check for the entire original draft, real paragraphs and no intermediate chunks.
In Chrome, end a Gmail draft with `allday` and a blank line before the signature.
Put the caret on that blank line. Run Fix once. Make sure that the last
word changes to `all day.` with the earlier Corrections. Press Cmd+Z once
while the Undo cue is visible. Compare the entire original draft, including
the blank lines and signature. Repeat Fix on the restored draft.

Switch apps and confirm the previous app's Accessibility setting is restored
if gram changed it.
Try Fix in the read-only textarea and make sure its value stays the same.
