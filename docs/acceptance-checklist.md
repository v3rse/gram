# Live acceptance checklist

A person runs this release checklist on a live Omarchy desktop. Allow about three hours. Agents run only the [private suite](development.md#5-live--headless-desktop-checks). For macOS, use the [Mac checklist](macos-acceptance.md).

How to use it:

- Do the sections in order. Each setup serves the checks that follow it. The checks that remove gram (`gram reset`) come last.
- Tick the box when a check passes. Fill in **Result** with `pass`, `fail` or `skip`, and add a short note.
- Items marked **[HW]** need hardware you may not have (a second display). Mark them `skip` if you don't have it.
- When a check fails, collect the [failure capture](#when-a-check-fails) and file a GitHub issue. Put the issue number in the notes.
- At the end, add a line to [Recorded runs](#recorded-runs).

Default shortcuts used below: **Fix** `Super+.`, **Review** `Super+Shift+.`, **Rewrite** `Super+Alt+.`. They come from [`config.md`](config.md#shortcuts-hotkeys).

## Automated coverage

Run the private desktop suite in [0.3](#03-scripted-checks) first. Count a row as automated only when its script passes in this run. If a script fails or skips, run the matching manual steps.

The local-only build skips `check-keyring`. For that build, follow [7.2a](#72a-local-only-tester).

| Checklist | Coverage |
| --- | --- |
| 0.1–0.5 | **Automated** 0.3. **Manual** package install, service startup, desktop setup, and the tray on your bar. `check-settings.sh` checks the tray menu on a private D-Bus; `check-launcher-restart.sh` checks Quit then reopening from the launcher and `gram settings`. |
| 1.1–1.5 | **Automated on fixtures** GTK 3, GTK 4, Qt 6 and Qt Quick writes, GTK 3 undo, Review keys and clickable buttons (GTK 3 and Chromium, including click-through and double-click guard) and Always-on, and Qt 5 fallback Review. **Manual** the named editors, their shortcuts, real clicks on a live desktop, real Mac clicks, screen reader checks, and placement in their actual windows. |
| 2.1, 2.2 | **Automated** by `check-chromium.sh` on this checklist's page. Chromium runs eight three-paragraph rounds and three 300-paragraph rounds. |
| 2.3 | **Automated on fixtures** by `check-surfaces-judge`: pixel checks across white, black, and busy backdrops (including WCAG `>= 4.5:1` text contrast, `<= 2%` field-cut shadow alpha, high-contrast solid card with no outer shadow, and no 4 px gap dark seam) plus the `GRAM_QA_JUDGE` judge on the surfaces screenshots, against [`surfaces-rubric.md`](../scripts/qa/surfaces-rubric.md). Without a judge it reports `NEEDS REVIEW`: compare the contact sheet with the rubric. Known issues listed in the rubric report `EXPECTED FAILURE`. **Manual** contrast on actual Chromium fields. |
| 2.4 | **Automated** by `check-typing-feel`: about 60 s of typing in Chromium with Always-on on, compared with 60 s off. No dropped keys, and key delay within the limits in `scripts/qa/typing-feel.py`. **Manual** how typing feels on your hardware. |
| 2.5 | **Automated** by `check-placement.sh` in Firefox (`firefox-tall-middle`, `firefox-tall-bottom`) and Chromium at 125% scale (`chromium-viewport-*`). Both browsers use throwaway profiles. **Manual** placement in your own browser and Electron windows. |
| 3.1 | **Manual** restart with live sign-ins. |
| 3.2 | **Automated on a fixture** by `check-lexical`: a Lexical composer set up like T3 Code's, in Chromium. **Manual** the T3 Code composer itself. |
| 4.1, 4.2 | **Automated on fixtures** the white, black, and busy screenshot checks (animated, reduced-motion, and high-contrast), settled busy-orb motion, and the judge in 2.3. **Manual** the opening and closing motion of capsules and cards. Shell unit tests cover their motion rules. |
| 4.3 | **Manual** change the user service environment and exercise real Fix and Review. |
| 5.1 | **Automated measurement** via the separate CPU command in section 5. **Manual** interpret results on your hardware. |
| 6.1–6.3 | **Automated on virtual displays** by `check-placement.sh`. **Manual** physical displays and your desktop's display settings. |
| 7.1a, 7.1b | **Automated on fixtures** password-field refusal and the KeePassXC Blocklist guard. **Manual** use a test database and the Chromium password field. |
| 7.2a | **Manual, local-only tester** check the available controls and make sure that a Settings save leaves the secrets file alone. |
| 7.2b | **Development build only.** `check-keyring.sh` covers unlock, cancel, and file consent on a private keyring. The manual check uses a throwaway account. [Build and run the private check](development.md#tester-builds). |
| 8.1 | **Automated in private session** `check-reset-reinstall.sh` simulates stopping and restarting the private user units without Setup and verifies Fix and Undo; `check-addon.sh` verifies the add-on. **Manual** real log out or reboot on your user service manager. |
| 9.1, 9.2 | **Automated** `check-reset-reinstall.sh` covers `9.2` (`install.sh`, `gram setup --yes`, `gram reset --yes`, reinstall, and Fix/Undo) in a throwaway `$HOME`. **Manual** `9.1` (rebind and clash checks in Settings), and inspecting real user units. |

## Sample texts

Type these exactly. They hold known typos.

| Name | Text | After Fix |
| --- | --- | --- |
| **S1** | `teh dog and recieve it` | `The dog and receive it` (`2 fixed`) |
| **S2** | `teh cat and recieve it` | `The cat and receive it` (`2 fixed`) |

## What to look for

These are the words gram shows. They come from the code, so a different text is worth a note.

| You did | gram shows |
| --- | --- |
| Fix, with typos | The busy orb, then a capsule: `2 fixed · Ctrl+Z undo` |
| Fix, no typos | `Nothing to fix` |
| `Ctrl+Z` while the capsule says `Ctrl+Z undo` | The original text is back in one step |
| Review | A card at the field with `Review 1/2` and the orb on its corner, `from → to`, one dot per step, and clickable **Accept**, **Skip**, and **Close** buttons with their shortcuts |
| Always-on, after a typing pause | A capsule: `2 to fix · Super+.`. The text does not change |
| Fix in a blocked app (KeePassXC) | `off in KeePassXC` |
| Fix in a password field | Nothing. The log gets a `refused flow=fix kind=password` line |

The undo window is 4 seconds and starts when the write finishes. Wait until the capsule says `Ctrl+Z undo`, then tap `Ctrl+Z` once. Do not hold it. Without the cue, gram does not hold the undo key, and `Ctrl+Z` goes to the app.

## When a check fails

Collect these before you change anything else:

1. Run `gram doctor` and copy the output.
2. Run `tail -n 60 ~/.local/state/gram/gram.log`. The log has no typed text, so you can paste it into an issue.
3. Run `gram report` in a terminal. It prints gram's version, the add-on version, the `gram doctor` output, the focused app and toolkit (the terminal, in this case), and recent log lines. It never includes typed text, keys, the config file or window titles. It then asks whether to open a pre-filled GitHub issue. Nothing is sent unless you submit that issue in the browser. Say in the issue which app failed.
4. Take a screenshot if the problem is visual (placement, contrast, motion).
5. File the issue on `v3rse/gram` and write its number in the notes.

---

## 0. Before you start

### 0.1 Packages

Install the tools for the build, the scripted checks and the test apps. `wlrctl` is in the AUR, so use `yay` for it.

```sh
sudo pacman -S --needed libxkbcommon dbus cmake ninja extra-cmake-modules pkgconf fcitx5 curl unzip gcc \
  labwc wtype grim jq ripgrep at-spi2-core quickshell imagemagick tesseract tesseract-data-eng \
  python-pillow python-gobject gtk3 gtk4 qt6-base qt6-declarative \
  mousepad gnome-text-editor featherpad qt5-tools qt5-wayland \
  chromium firefox signal-desktop keepassxc
yay -S wlrctl
```

The first three lines are for the build and the scripted checks. Each `scripts/check-*.sh` lists what it needs in its header comment.

| Package | Used for |
| --- | --- |
| `mousepad` | GTK 3 app |
| `gnome-text-editor` | GTK 4 app |
| `featherpad` | Qt 6 widgets app |
| `qt5-tools`, `qt5-wayland` | Qt 5 app (`designer-qt5`) |
| `omawrite` | Qt Quick app. Omarchy ships it as Omarchy Write. |
| `chromium`, `firefox` | Browser checks with the local test page |
| `signal-desktop` | Signal restart check |
| `keepassxc` | KeePassXC check |
| T3 Code | Manual composer and restart checks in the installed app. |

### 0.2 Build and install the release bundle

Run this from the root of a clean checkout of the commit you want to release:

```sh
git status --short          # must print nothing
git rev-parse --short HEAD  # write this in Recorded runs

cargo build --locked --release -p gram
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
scripts/build-release.sh --out target/release-bundle

GRAM_BUNDLE="target/release-bundle/gram-$(target/release/gram version)-x86_64-unknown-linux-gnu.tar.gz" sh scripts/install.sh
```

Here `<version>` means the version of the binary you built. The installer reads the checksum from the `.sha256` file next to the bundle. It prints `Installed gram <version>` and two paths. It enables and starts `gram.service`, and links `~/.local/bin/gram`.

When a running gram switches builds, the installer restarts `gram.service` and any running `omarchy-fcitx5.service`. It prints `Restarted gram.service. gram <version> is running.` If the installer lists older build files that gram or fcitx5 still uses, close or restart the processes that use those files. Then run the installer again. After an install over a running gram, make sure that `gram settings` shows the new build and Input method has no "Needs setup" notice.

Then run Setup and answer `y` to each required change. Press Enter to leave optional reliability stats off.

```sh
gram setup
```

- [ ] **0.2 Install and setup**
  1. Run `gram version`. The output must match `target/release/gram version`.
  2. Run `gram doctor`. Every check line shows `✓`. The last line, `Install path: …`, has no mark. `Input method: ✓` means the fcitx5 add-on is loaded.
  3. Run `systemctl --user is-active gram.service`. It prints `active`.

  **Result:** ______ **Notes:** ______

### 0.3 Scripted checks

These run in a private, headless session with a debug build. [Prepare a Fast model and Linux runtime fixture](development.md#5-live--headless-desktop-checks) for the checks that exercise desktop Corrections.

```sh
GRAM_ACCEPTANCE_REWRITE_DIR=/path/to/fixture/gram/rewrite scripts/run-acceptance.sh
```

Logs go to `target/acceptance-logs/<check>.log`. The placement check uses two virtual displays at `1.25×` and `1.5×` (rotated), with a top bar. The surfaces check saves PNGs in `target/acceptance-logs/surfaces-*/`.

- [ ] **0.3 Scripted suite.** Count only `PASS` as a pass. Record `EXPECTED FAILURE` and `NEEDS REVIEW` separately. Neither fails the run. For `NEEDS REVIEW`, compare `contact-sheet.png` in the surfaces folder with [`surfaces-rubric.md`](../scripts/qa/surfaces-rubric.md), and note the result. Record the pass, skip and fail counts. Include the issue number for known failures, such as the [Settings paint probe](https://github.com/v3rse/gram/issues/81). For a skip or failure, see the summary and the check's log.

  **Result:** ______ **Notes:** ______

#### Private Linux shortcut checks

Keep the Fast suite above. Run this separate check on the local-only release build with its matching add-on.
Use a trusted, disposable [model and runtime fixture](development.md#5-live--headless-desktop-checks).
Choose a new private output directory outside the checkout for each attempt.

```sh
export GRAM_ACCEPTANCE_REWRITE_DIR=/path/to/fixture/gram/rewrite
export GRAM_CHECK_ELECTRON=/usr/bin/electron43
python3 scripts/qa/verify/linux/run.py --build target --model balanced --output "$(mktemp -d)"
```

Use `--model fast` for a separate Fast comparison.
Each run starts fresh private desktops for Setup, Chromium compose with a signature, an Electron composer with grouped lines, and Zen.
Only loopback is available. No fixture signs in.
Read `results.json` and each editor's `actions.jsonl` in the printed directory.
Keep the logs, text differences and screenshots private.
Exit 1 means a failure. Exit 2 means incomplete coverage or pending review.
Keep all attempts, including failed ones.

- Inspect the Welcome label and switch at 100% and 125%. Both must fit above the footer.
  Leave stats off. After Back, the chosen model must still show Ready. Finish Practice.
- Compare the first Fix with the two paragraphs in [the reference test](../crates/gram-core/tests/passage.rs).
  Check the blank line and “I’ve been thinking about Christmas all day.” before looking at the second press.
  Wait for the Undo window to end. A second press that preserves a partial result leaves the repeat check blocked.
- Check the selection boundaries and focus. One Ctrl+Z must restore each batch after Fix, Review and Rewrite.
  Fix must leave the clean control unchanged. Fixing an added paragraph must preserve earlier paragraphs.
- In Review, wait for the total to include both paragraphs. Use Shift+Enter on every step except the last.
  Press Enter once. Only `allday` must change to `all day.` and one Undo must restore the original draft.
  The separate three-error control checks the same keys on a single line.
- In Rewrite, the first Tab must select Friendly. The draft must stay unchanged until one Enter accepts.
  Compare the accepted text with the Friendly preview and the original. Reject invented facts, lost meaning and changes to the blank line or signature.
  Setup layout, the exact preview match and meaning need visual review. The driver leaves them open even when the automated checks succeed.

Signed-in mail, chat and physical keyboard checks remain manual.
With a supervised test account, repeat these steps in an unsent draft and an empty test conversation.
Use only the sample text. Stop at any credential prompt or if a key could send the draft.
Record the app, version and each result separately.

### 0.4 Turn on Always-on

Before the live editor tests, download [Fast](rewrite.md#local-provider) in Settings → Models. The private suite uses its own copy. Leave Labs experiments off for these tests.

Run `gram settings`. Under **Models**, confirm that the selected Local AI model is **Ready**. Open **Writing** and choose **Quiet hints**. Keep the pause at **Normal** (700 ms). This writes `enabled = true` under `[always_on]` in `~/.config/gram/config.toml`, and gram applies it at once.

### 0.5 Tray icon

`check-settings.sh` tests the menu with no panel. This step checks the icon in your own bar. Note which bar you checked (Omarchy's Quickshell bar, Waybar, or another). If you can, check both Quickshell and Waybar.

- [ ] **0.5 Tray icon**
  1. Look for a filled Pixel Orb in the bar's foreground colour, not a solid square. Point at it. The tooltip says `gram is active`. If sounds start muted, choose **Unmute sounds** first.
  2. Choose **Mute sounds**. The orb becomes hollow and keeps the bar's foreground colour. The tooltip says `gram is active, sounds muted`. Choose **Unmute sounds** and make sure that the filled orb returns.
  3. Click the icon. Pass: Settings opens. Close it.
  4. Restart the bar. Pass: the icon comes back.
  5. Choose **Send Feedback**. Open the diagnostic preview and cancel without sending.
  6. Choose **Quit gram**. Wait 5 seconds and run `systemctl --user is-active gram.service`. Pass: it prints `inactive`.
  7. Open gram from your app launcher (or run `gram settings`). Pass: `gram.service` starts again (`systemctl --user is-active gram.service` prints `active`), Settings opens, and the tray icon comes back. Close Settings.
  8. If you see a failing Setup check during this run, look for an exclamation point beside the orb in the same foreground colour. The tooltip says `gram needs setup`, even with sounds muted. Record whether you saw this state.

  **Bar:** ______ **Result:** ______ **Notes:** ______

---

## 1. GTK and Qt apps

Do the steps below in each app. Start each app after gram is running. Use a fresh empty document or field each time.

**A. Read, locate and caret anchoring.**
1. Type **S1** and leave the caret at the end.
2. Press `Super+.`.
3. Pass: the busy orb and the capsule appear beside the field and do not cover the line you typed. In a field taller than half the window (all the editors here), the surfaces sit next to the caret line, not at the top or bottom edge of the editor.

**B. Replace and one undo.**
1. After A, the field reads `The dog and receive it`. The capsule says `2 fixed · Ctrl+Z undo`.
2. When you see `Ctrl+Z undo`, tap `Ctrl+Z` once.
3. Pass: the field reads `teh dog and recieve it` again, in one step.

**C. Review keeps focus.**
1. Clear the field. Type **S1**.
2. Press `Super+Shift+.`. A card opens with `Review 1/2`, the orb on its corner, the first change, and clickable **Accept**, **Skip**, and **Close** buttons with their shortcuts (`Enter`, `Shift+Enter`, `Esc`).
3. Press `Enter` (or click **Accept**) for the first change. Press `Shift+Enter` (or click **Skip**) for the second.
4. Pass: the first change is in the field and the second is not. The capsule says `1 fixed · 1 skipped · Ctrl+Z undo`. Type a letter: it goes into the field, so focus never left the app. Clicking non-button areas of the card passes through to the window.
5. Do it once more and press `Esc` (or click **Close**) at the first step. Pass: the card closes and nothing changes.

**D. Always-on.**
1. Clear the field. Type **S2** and stop typing.
2. Pass: within about a second, the capsule says `2 to fix · Super+.`. The text does not change.
3. Fix the two typos by hand. Pass: the indicator goes away.
4. Type **S2** again, wait for the indicator, then switch to another window. Pass: the indicator goes away.
5. Switch back, add a word, pause. Pass: the indicator comes back (it re-checks after an edit and a re-focus).

### 1.1 GTK 3: Mousepad

Start it with `mousepad`. Use the main text area.

- [ ] A Read, locate, caret anchoring  - [ ] B Replace + undo  - [ ] C Review keeps focus  - [ ] D Always-on

  **Result:** ______ **Notes:** ______

### 1.2 GTK 4: GNOME Text Editor

Start it with `gnome-text-editor`. Use the main text area.

- [ ] A Read, locate, caret anchoring  - [ ] B Replace + undo  - [ ] C Review keeps focus  - [ ] D Always-on

  **Result:** ______ **Notes:** ______

### 1.3 Qt 6 widgets: FeatherPad

Start it with `featherpad`. Use the main text area. The write script covers a Qt 6 text-edit fixture. This step covers the same toolkit in FeatherPad. Note any difference from a GTK app.

- [ ] A Read, locate, caret anchoring  - [ ] B Replace + undo  - [ ] C Review keeps focus  - [ ] D Always-on

  **Result:** ______ **Notes:** ______

### 1.4 Qt 5 with no input context: Qt Designer

This app has no fcitx5 input context, so gram cannot catch keys in it. Review then uses the shortcuts as its keys (see [review.md](review.md#keys)).

Start it without an input method module, on Wayland:

```sh
env -u QT_IM_MODULE QT_QPA_PLATFORM=wayland designer-qt5
```

Close the **New Form** dialog. Use the **Filter** field at the top of the **Widget Box**. It is a one-line field.

1. **A.** Type **S1** and press `Super+.`. Pass: the capsule sits outside the field and the field reads `The dog and receive it`.
2. **B.** Pass: the capsule shows the outcome (`2 fixed`) **without** `Ctrl+Z undo`, because gram cannot hold the key here. The app's own `Ctrl+Z` does not undo the change in this one-line field, which is expected (see [linux-writes.md](linux-writes.md#the-apps-own-undo-in-qt)).
3. **C (fallback keys).** Clear the field, type **S1**, press `Super+Shift+.`. Pass: the card shows **Accept** (`Super+.`), **Skip** (`Super+Shift+.`), and **Close** (`Super+Alt+.`). Press `Super+.` (or click **Accept**) to accept the first step and `Super+Shift+.` (or click **Skip**) to skip the second. The field gets only the first change. The capsule says `1 fixed · 1 skipped`.
4. **C (close).** Clear the field, type **S1**, press `Super+Shift+.`, accept the first step, then press `Super+Alt+.`. Pass: the card closes, the first change stays, the second word is unchanged and no Rewrite starts. `Esc` goes to the app, not to gram; clicking **Close** also ends Review.
5. **D.** Always-on: do step D above and note what happens. It is not required here.

- [ ] A Read and locate  - [ ] B Replace (no undo cue)  - [ ] C Review fallback keys and close

  **Result:** ______ **Notes:** ______

### 1.5 Qt Quick: Omarchy Write

Start it with `omawrite`. Read, locate, replace and undo already passed here in the 2026-12-04 run. On Wayland Qt Quick, the field-edge orb bounds are not reported, so the orb uses the fallback position. Fix still works.

- [ ] C Review keeps focus  - [ ] D Always-on

  **Result:** ______ **Notes:** ______

---

## 2. Browsers with the local test page

The test page is [`scripts/fixtures/acceptance-fields.html`](../scripts/fixtures/acceptance-fields.html). It loads nothing from the network. Open it from the repository root:

```sh
chromium --new-window "file://$PWD/scripts/fixtures/acceptance-fields.html#three"
```

Change the ending (`#white`, `#black`, `#three`, `#lines`, `#tall`, `#password`) in the address bar to switch fields.

**Prefilled fields.** Before a Fix in `#three` or `#lines`, click in the field, press `Ctrl+End`, type `x` and press `Backspace`. Chromium may not share the text of a field nobody has typed in yet, and gram then says `Text changed. Press again.`. The scripted check does the same key press (see PR #70).

### 2.1 Partial undo, three paragraphs

1. Open `#three`. Do the prefilled-field key press.
2. Click at the end of the **first** paragraph.
3. Press `Super+.`. Pass: the capsule says `3 fixed · Ctrl+Z undo` and all three paragraphs read `receive`.
4. Tap `Ctrl+Z` once at the cue. Pass: all three paragraphs read `recieve` again.
5. Reload the page and repeat steps 1–4 until you have done **five rounds**.

Fail: any round where undo restores only some paragraphs, or the capsule says `Undo partly applied.`, `Undo could not be verified.` or `Undo skipped. Text changed.` In a fail, note which round and what the capsule said. Those notices are honest reports, not crashes, but undo should be complete here.

- [ ] **2.1** Five rounds, all restored.

  **Result:** ______ **Notes:** ______

### 2.2 Long field, 300 paragraphs

1. Open `#lines`. Do the prefilled-field key press. Leave the caret at the very end of the last paragraph.
2. Press `Super+.`. This can take several seconds on a field this long ([#19](https://github.com/v3rse/gram/issues/19)). Pass: the capsule says `3 fixed · Only part of this field was checked · Ctrl+Z undo`. The field is longer than the 4000-byte read cap, so gram checks only the text near the caret (see [chromium-electron.md](chromium-electron.md#how-gram-works-on-linux)). Paragraphs 299 and 300 read `I will receive it.` and `I can receive one and receive two.`.
3. Tap `Ctrl+Z` once at the cue. Do not hold it, and do not type while the undo runs: a key press stops it. Undo also takes several seconds here.
4. Pass: both paragraphs read `recieve` again.
5. Do three rounds (reload between rounds).

Fail: text left partly restored, or a capsule other than the expected one. If it fails, also note how long the Fix took. Link the report to the [original case](https://github.com/v3rse/gram/issues/68).

- [ ] **2.2** Three rounds, all restored.

  **Result:** ______ **Notes:** ______

### 2.3 Orb and capsule on real white and black fields

1. Open `#white`. Type **S1** and press `Super+.`.
2. Watch the busy orb and the capsule. Pass: the luminous pixel orb with its soft halo has no hard dark disc on white, stays attached at the end of the result capsule, and the capsule edge is clearly visible.
3. Open `#black` and do the same. Pass: the orb and its halo remain clearly visible on black, the orb stays attached at the end of the result capsule, and the capsule edges are not faint.
4. On both pages, with Always-on on, type **S2** and pause. Pass: the `2 to fix` capsule shows its count at once without an orb and is easy to read on both.

- [ ] **2.3** Readable on white and on black.

  **Result:** ______ **Notes:** ______

### 2.4 Chromium typing feel with Always-on (CPU item, live part)

1. Open `#white`. With Always-on on, type normal text for about a minute, with short pauses.
2. Pass: typing never stutters or lags, and keys never drop.

The CPU numbers come from the scripted run in [section 5](#5-chromium-accessibility-cpu-scripted).

- [ ] **2.4** No stutter in Chromium.

  **Result:** ______ **Notes:** ______

### 2.5 Tall editors anchor to the caret

```sh
firefox --new-window "file://$PWD/scripts/fixtures/acceptance-fields.html#tall"
```

Wait a few seconds after the page opens: Firefox reports field bounds late.

1. Click in the middle of the tall field (around line 40). Press `End`, then type a space and **S1**.
2. Press `Super+.`. Pass: the orb and capsule appear next to the line you typed, not at the top or bottom of the field. The line is not covered.
3. Scroll so the caret line is near the bottom of the window. Repeat. Pass: the surfaces stay inside the window and the display.

Repeat with the same page in Chromium. For Electron, repeat in a tall editor
in the app. When gram cannot locate a visible caret, it uses the usual field
placement.

- [ ] **2.5** Firefox, Chromium and Electron anchor to the visible caret in tall editors.

  **Result:** ______ **Notes:** ______

---

## 3. Electron apps: T3 Code and Signal

### 3.1 Signal and T3 Code: one setup pass, restart while signed in

Sign in to both apps first.

1. Run `gram doctor`. Note whether it lists a launcher change for Signal (for example `signal-desktop.desktop`) or T3 Code.
2. If it lists one, run `gram setup` **once** and answer `y` to the changes. For T3 Code, Setup can show two launchers for the same app (`t3code.desktop` and `com.t3tools.T3Code.desktop`). They must both be handled in this one run.
3. Quit Signal fully, including its tray icon. Quit every T3 Code window and process. Start both again from the app launcher.
4. Run `gram doctor` again. Pass: no change is listed for either app, and no second `gram setup` run is needed.
5. Pass: both apps are still signed in after the restart.
6. In Signal, open **Note to Self** and type **S1** in the message box. Do not send it. Press `Super+.`. Pass: `2 fixed · Ctrl+Z undo`, and `Ctrl+Z` at the cue restores the text. Clear the box.

If a Fix shows `Enable Text access for … in Settings → Help & Troubleshooting` or `Restart … so gram can reach it`, follow it, and note that the single pass did not work.

- [ ] **3.1 Signal** restart while signed in, Fix works.
- [ ] **3.1 T3 Code** needs only one setup pass, restart while signed in.

  **Result:** ______ **Notes:** ______

### 3.2 Fix and undo in T3 Code's Lexical composer

Open an empty or scratch thread in the T3 Code app. Use its composer and leave the message unsent. Record `check-lexical` as a separate fixture result.

1. Type **S1**. Press `Shift+Enter` for a new paragraph. Type **S2**.
2. Press `Super+.`. Pass: the capsule says `4 fixed · Ctrl+Z undo`. Both paragraphs are corrected, and the paragraph break is still there.
3. Tap `Ctrl+Z` at the cue. Pass: both paragraphs read as typed, in one step.
4. Clear the composer.

- [ ] **3.2** Fix and undo across two paragraphs.

  **Result:** ______ **Notes:** ______

---

## 4. Status orb fixtures and reduced motion

Run this from the repository root. It shows the status states on a pure white, then a pure black backdrop: idle, busy, streaming, ready and error.

```sh
cargo run -p gram-shell --example surfaces -- fixtures
```

- [ ] **4.1 Fixtures.** Each state reads clearly on both backdrops: the luminous pixel orb and its soft halo show no hard dark disc on white and stay visible on black, the orb sits at the end of the `applied` result capsule and on the corner of the `review` card, and `ready` (Always-on `2 to fix`) shows its count at once with no orb.

Run it again with reduced motion:

```sh
GRAM_REDUCED_MOTION=1 cargo run -p gram-shell --example surfaces -- fixtures
```

- [ ] **4.2 Reduced motion, fixtures.** The orb holds still without pulsing. Capsules and cards open at full size and close at once without growing, folding, or fading.

Now check the installed daemon with reduced motion. This sets the variable for your user services until you remove it:

```sh
systemctl --user set-environment GRAM_REDUCED_MOTION=1
systemctl --user restart gram.service
```

Do one Fix with **S1** in Mousepad, and one Review.

- [ ] **4.3 Reduced motion, live.** Same as 4.2, on a real Fix and Review.

Put it back:

```sh
systemctl --user unset-environment GRAM_REDUCED_MOTION
systemctl --user restart gram.service
```

**Result:** ______ **Notes:** ______

---

## 5. Chromium accessibility CPU (scripted)

This runs in a private, headless session with its own Chromium and GTK fixture. It types about 60 words a minute and prints gram's CPU use. Run it with a release build:

```sh
cargo build --locked --release -p gram
export GRAM_ACCEPTANCE_REWRITE_DIR=/path/to/fixture/gram/rewrite
export GRAM_SCRATCH="$HOME/.cache/gram-scratch"
mkdir -p "$GRAM_SCRATCH"
labwc_dir=$(mktemp -d target/cpu-labwc-XXXXXX)
printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' > "$labwc_dir/rc.xml"
PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $labwc_dir" \
  scripts/check-always-on.sh target/release/gram cpu
rm -rf "$labwc_dir"
```

`GRAM_SCRATCH` holds the throwaway browser profiles. The script removes them at the end. `PS_PARENT_CMD` names the private headless `labwc` that the check runs inside, as `scripts/run-acceptance.sh` does. Without it the script stops at once.

Each sample prints a line such as `CPU Chromium editor, typing (60 s) gram 1.23% of one core (…); whole system …% busy`. The first line names the power profile. The power-saver profile makes the numbers higher.

There is no fixed CPU limit yet. Copy the six `CPU …` lines into the notes. Mark a fail if `Chromium editor, typing` is many times higher than `GTK3 entry, typing`, or if the script prints `Warning: the system stayed busy`; in that case, close other apps and run it again.

- [ ] **5.1** CPU numbers recorded and reasonable.

  **Result:** ______ **Notes (paste the `CPU` lines):** ______

---

## 6. Two displays and fractional scaling [HW]

Needs a second display. Skip this section if you have only one. The scripted `check-placement.sh` in 0.3 already covers this on virtual displays.

1. Connect the second display. Set one display to scale `1.25` and the other to `1.5` in your Hyprland monitor settings. Run `hyprctl monitors` and check the `scale:` lines.
2. On each display, open Mousepad and a Chromium window with `#white`.
3. In each window: Fix with **S1**, then Review with **S1**, then pause after **S2** with Always-on on. Select a word and press `Super+Alt+.` for the Rewrite card.
4. Put a window near the right edge, then near the bottom edge of a display, and repeat Fix.

Pass: every surface appears on the display that holds the focused field, stays inside the work area (not under the top bar), and is never cut off at a display edge.

- [ ] **6.1** Display at `1.25×`.  - [ ] **6.2** Display at `1.5×`.  - [ ] **6.3** Near edges.

  **Result:** ______ **Notes:** ______

---

## 7. KeePassXC and the keyring

Use a **new test database** with a throwaway password. Do not use your real password database.

### 7.1 KeePassXC is refused before any read

1. Start `keepassxc`. Create a test database (`Database → New Database`) and give it a throwaway password. Lock it (`Ctrl+L`).
2. Click in the unlock password field and type `teh dog`. Press `Super+.`. Pass: the capsule says `off in KeePassXC`. Nothing in the field changes.
3. Unlock the database. Open a new entry and type **S1** in its **Notes**. Press `Super+.`. Pass: `off in KeePassXC` again.
4. Run `grep refused ~/.local/state/gram/gram.log | tail -n 3`. Pass: the newest lines say `refused flow=fix kind=blocked_app`.
5. With Always-on on, type in the Notes and pause. Pass: no `to fix` capsule.

KeePassXC is on the built-in Blocklist, so gram stops before it reads anything in it. To check the password-field guard on its own, without the Blocklist:

1. In Chromium, open the test page with `#password` (see [section 2](#2-browsers-with-the-local-test-page)) and click in the password field.
2. Type `teh dog` and press `Super+.`. Pass: no capsule appears and the field does not change.
3. Run `grep refused ~/.local/state/gram/gram.log | tail -n 1`. Pass: it says `refused flow=fix kind=password`.
4. With Always-on on, type in that field and pause. Pass: no `to fix` capsule.

- [ ] **7.1a** KeePassXC refused (`blocked_app`).  - [ ] **7.1b** Password field refused (`password`).

  **Result:** ______ **Notes:** ______

### 7.2 Provider controls and credential storage

Run `gram build-info` to identify the build.

#### 7.2a Local-only tester

If the command prints `local-only`, run this check in the tester. [Configuration guide](config.md)

1. Note whether `~/.config/gram/secrets` exists. If it exists, record its checksum with `sha256sum`.
2. Open **Settings → Models**. Check for Fast, Balanced and Accurate under **Local model**. Check for **Idle unload**.
3. Make sure that **Models** has no external provider or API key controls. **General** must show **Config file** and **Open folder**. The Correction engine picker must be absent.
4. In **General**, change **Sounds**. Make sure that the change saves without a keyring prompt. Restore your original choice.
5. Make sure that an existing `secrets` file has the same checksum. If it was absent, it must still be absent.

- [ ] **7.2a** Local controls only. Saving a preference leaves the secrets file alone.

  **Result:** ______ **Notes:** ______

#### 7.2b Development build only

If `gram build-info` prints `development`, use a throwaway Linux account with a test keyring and a fresh gram configuration. Secret Service is the Linux interface that gram uses to store API keys in the system keyring.

1. Lock your keyring with your keyring tool (for example Seahorse: right-click **Login** → **Lock**).
2. Run `gram settings`. On **Models**, note the current Rewrite provider so you can put it back. Choose **OpenAI**. Type the fake key `gram-test-not-a-key` and press **Save key**.
3. Pass: your keyring asks you to unlock it. Unlock it. The page shows no error and says `stored in your system keyring`. That line can show before you save, too; step 7 is the proof that the key is in the keyring.
4. Run `ls ~/.config/gram/`. Pass: there is **no** `secrets` file.
5. Lock the keyring again. Type the fake key again and press **Save key**. When the keyring asks to unlock, cancel it.
6. Pass: the page says `Your keyring is locked. Unlock it and try again.`, and `ls ~/.config/gram/` still shows no `secrets` file.
7. Close Settings and run `gram settings` again with the keyring still locked. Pass: **Models** shows the same locked message.
8. Unlock the test keyring. Restore the original provider. Delete the dummy gram key in the keyring tool.

If no keyring is available at all, Settings asks before it saves to a file (`No system keyring is available. Save this key in a file only you can read?`). That is the only time a `secrets` file is correct.

- [ ] **7.2b** Unlock and cancel keep the key out of the fallback file. An unavailable keyring requires consent to use the file.

  **Result:** ______ **Notes:** ______

---

## 8. fcitx5 add-on after a fresh login

1. Save your work. Log out of your desktop session and log back in, or reboot.
2. Do not run `gram setup`. Run `gram doctor`. Pass: `Input method: ✓`.
3. Run:

   ```sh
   gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon --method org.gram.Addon3.Version
   ```

   Pass: it prints a version, not an error.
4. In Mousepad, type **S1** and press `Super+.`. Pass: `2 fixed · Ctrl+Z undo`.

- [ ] **8.1** Add-on loaded after a fresh login.

  **Result:** ______ **Notes:** ______

---

## 9. Shortcuts, then reset and reinstall (destructive, do last)

This section changes your shortcuts, then removes gram and installs it again.

### 9.1 Rebind Fix, Review and Rewrite, and Apply to Hyprland

1. Run `gram settings`. Open **General**.
2. On the Fix row, press **Change**, then press `Super+Alt+F9`. Do the same for Review with `Super+Alt+F10` and Rewrite with `Super+Alt+F11`. If one of these is already bound on your system, pick another free chord and note it.
3. Press **Apply to Hyprland**. Pass: each row says `Active on your system.`.
4. In Mousepad, type **S1**:
   - Press `Super+Alt+F9`. Pass: Fix runs.
   - Press `Super+.`. Pass: gram does nothing.
   - Type **S1** again and press `Super+Alt+F10`. Pass: Review opens. Press `Esc`.
   - Select a word and press `Super+Alt+F11`. Pass: the Rewrite card opens. Press `Esc`.
5. **A chord Hyprland already uses.** The recorder cannot see a chord your desktop already holds, so set this one in the file. Run `hyprctl binds` and pick a chord you see there, for example `Super+Return` if it opens your terminal. In `~/.config/gram/config.toml`, under `[hotkeys]`, set `fix = "Super+Return"` and save.
6. In Settings → General, press **Apply to Hyprland**. Pass: Apply refuses, names the other bind, and changes nothing. Your terminal bind still works.
7. Put `fix = "Super+Alt+F9"` back and save.

- [ ] **9.1** Rebind, Apply, new chords work, the clash is refused.

  **Result:** ______ **Notes:** ______

### 9.2 `gram reset` and reinstall round trip

Use ordinary reset for this round trip. `gram reset --purge` also offers to remove settings and downloaded models. In the local-only tester, purge keeps the old `secrets` file and system credentials. The development build can also remove gram's saved keys with consent.

1. Write down what gram changed, so you can check it comes back:

   ```sh
   gram doctor
   ls ~/.config/hypr/gram.lua ~/.local/share/applications/
   ```

2. Run `gram reset`. It lists each change and asks. Answer `y` to each one.
3. Pass, after reset:
   - The `[hotkeys]` table is gone from `~/.config/gram/config.toml`. Your other settings (for example `[always_on]`) are still there.
   - If the profile had a saved provider and model, those values are still in `config.toml`. Any existing `secrets` file and downloaded models stay in place.
   - `~/.config/hypr/gram.lua` is gone, and `Super+Alt+F9` and `Super+.` do nothing.
   - The Slack, Signal, T3 Code and other launcher overrides that Setup wrote are restored or removed. If reset says it left a launcher because it changed, follow [What reset does with a launcher](chromium-electron.md#what-reset-does-with-a-launcher) and note which one.
   - `gram.service` is stopped, and `~/.local/bin/gram` is gone.
4. Install again, from the repository root:

   ```sh
   GRAM_BUNDLE="target/release-bundle/gram-$(target/release/gram version)-x86_64-unknown-linux-gnu.tar.gz" sh scripts/install.sh
   ```

5. Pass, after the install:
   - `systemctl --user is-enabled gram.service` prints `enabled`, and `systemctl --user is-active gram.service` prints `active`.
   - The Setup window opens by itself, once. The installer writes `~/.local/share/gram/first-run`, and the daemon opens Settings on Help & Troubleshooting and deletes the marker when it starts. So the file is gone now; that is correct.
   - Close Setup and run `systemctl --user restart gram.service`. Setup does not open again.
6. Run `gram setup` and answer `y` to each change.
7. Pass: `gram doctor` shows `✓` on every check line. In Mousepad, **S1** with `Super+.` gives `2 fixed · Ctrl+Z undo`. `Super+Alt+F9` does nothing.
8. Restart Signal and T3 Code once from the launcher, and check one Fix in each.

- [ ] **9.2a** Reset removed everything it should, kept other settings.
- [ ] **9.2b** Reinstall enabled the service and opened first-run Setup once.
- [ ] **9.2c** Setup brought back `Super+.` and Text access.

  **Result:** ______ **Notes:** ______

---

## Recorded runs

Add one line per run. Get the Hyprland version with `hyprctl version | head -n 1`.

| Date | gram version / commit | Omarchy / Hyprland | Scripted suite | Manual sections | Issues filed |
|---|---|---|---|---|---|
| 2026-12-04 | 0.1.0 (`gram-48-acceptance`) | Omarchy (Hyprland 0.57.2) | PASS (12/12 scripts; `check-always-on` in `functional` mode, Electron unset) | Pending manual desktop run | Fixed on branch: GRAM-54, GRAM-55, GRAM-56, GRAM-57, GRAM-58 |
| 2026-12-04 | 0.1.0 (`3139821`) | Omarchy `4.0.0.alpha` (Hyprland 0.57.2) | PASS (12/12 scripts from `ee5a955`) | MVP live run PASS across Chromium, Zen/Firefox, Slack, Discord, T3 Code, Cursor, OpenCode, WhatsApp, and Write (`omawrite`). GTK 3, GTK 4, Qt 6, Qt 5, two displays, KeePassXC and reset were covered only by scripts and unit tests; they are the open items in #7 and this checklist. | Filed from live run: GRAM-66, GRAM-70 (now #17), GRAM-71 (fixed during run: GRAM-22, GRAM-63, GRAM-64, GRAM-65, GRAM-67, GRAM-68, GRAM-69) |
