# macOS acceptance checklist

The manual checks need a person at an Apple Silicon Mac. Use a disposable account and throwaway documents. Reset removes local data. Follow the [desktop safety rules](development.md#5-live--headless-desktop-checks).

Start with the [signed development bundle](development.md#macos-dev-bundle-and-signing). Run the [offline tests](#offline-fix-and-rewrite-on-macos) and [shortcut checks](#live-macos-shortcut-and-undo-checks) before the final reset.

## Isolated AppKit verification

Use the driver on a disposable Apple Silicon Mac with macOS 14 or later, Python 3.9 or later and Xcode Command Line Tools.
Keep the app, assets and evidence outside the checkout.
Use a trusted local-only tester bundle and a trusted copy of the `rewrite` directory from a disposable model installation.
Never copy a personal profile. The driver downloads nothing.

The Balanced fixture needs both paths below. Keep the installation manifest and the relative links in the runtime directory.

```text
models/f6d5376be1ed/Qwen3.5-2B-Q4_K_M.gguf
runtime/llama-b12867-macos-arm64/.gram-runtime.json
```

For Fast, use `--model fast` with `models/6ab461498e20/Qwen3.5-0.8B-Q4_K_M.gguf` and the same runtime.
Run the default command from the repository root. Set the two paths to your disposable copies.

```sh
export GRAM_ACCEPTANCE_REWRITE_DIR=/path/to/fixture/rewrite
app=/path/to/gram.app
out=$(mktemp -d /tmp/gram-proof.XXXXXXXX)
python3 scripts/qa/verify/macos/run.py --build "$app" --output "$out" --model balanced
```

The default command needs no desktop permissions. It verifies the bundle signature, target, version and build type.
It copies the chosen weights and runtime into a temporary home. It verifies the model digest and compares the runtime files with the installation manifest.
The app's supervisor starts the model server on a private Unix socket with IP access blocked.
The driver sends each paragraph separately with Gram's correction prompt.
`model.json` records raw responses. This bypasses Gram's correction rules, editor writes and shortcuts.
Expect exit 2 and blocked desktop cases even when the raw answers match.

### Run the desktop cases

Only use a separately authorized test machine with a disposable standard account named `gramqa`.
Never use a personal or work desktop. Log in locally on its unlocked console with the US keyboard layout.
Start with no other Gram instance or open documents. Do not type or switch apps during the run.

The Gram executable needs existing Accessibility access to the editor and permission to capture keys.
The compiled AppKit helper needs existing Accessibility and event posting access under its launcher.
The driver checks the running app with `doctor`. It also checks for Gram's active key capture before sending card keys or Undo.
If macOS asks for credentials or permissions, stop. Do not change grants or signing identities for this check.

After separate authorization, run the same command with a fresh directory and the full flag.
No environment variable enables desktop input.

```sh
out=$(mktemp -d /tmp/gram-proof.XXXXXXXX)
python3 scripts/qa/verify/macos/run.py --build "$app" --output "$out" --model balanced --macos-isolated-session
```

The driver locks the test console against concurrent runs. It prints a reminder when it launches Gram.
`scripts/gram-qa verify` prints its own reminder before each authorized Mac attempt and keeps driver output in the private log.
The 25 seconds start when Gram opens, after the preliminary checks. Watch for Gram's Welcome window.
If Welcome appears but is inactive, click its title bar once. Leave the controls alone.
If you cannot identify Welcome, do not click. The driver never clicks or forces focus.

In `events.jsonl`, find the `welcome` event. `marker_observed` tells you whether the driver saw the `welcome-shown` file.
Only then does the helper look for a focused window in the new Gram process.
`window_focus` is `not-checked`, `unconfirmed` or `confirmed`. A window can appear without confirmed focus.
`app_exited` tells you whether the driver saw Gram exit before cleanup.

An early exit or a 25-second timeout fails Setup. The separate editor checks can still run.
If the helper cannot confirm the session, permissions or process ownership, the driver stops.
Each focus probe gets at most five seconds within the 25-second limit. A probe timeout stops the run.
Even with both observations, Setup needs human review. Only a person can confirm what the window showed.

For the editor checks, the driver restarts the daemon with the chosen tier in the temporary configuration. The helper owns one plain AppKit text view.

After Welcome, watch the title bar of the Gram test editor. If it says `Click this title bar within 60 seconds`, click the title bar once.
Leave the text area alone. Once the title says `Testing`, do not click or switch apps.
The driver waits up to 20 seconds for a visible window. The full minute for initial focus starts when the helper reports that window.
The driver sends no text or keys until the helper confirms focus in the same window.

It sends Ctrl+Period, Ctrl+Shift+Period and Ctrl+Comma through the session only while the fixture has focus.
It targets the editor process for Return, Shift+Return, Tab and Cmd+Z. Loss of focus stops input immediately. The helper never tries to regain focus.

In `events.jsonl`, look for `window-ready` and then `initial-focus`. If the editor exits early or either step times out, the shortcut cases stay blocked.
After initial focus, each request has a five-second reply limit. A missing reply stops the run without a retry.

Compare `results.json` with the actions, selections, surface labels, write counts and text in `events.jsonl`.
The [sample](../crates/gram-macos/src/write.rs) includes two paragraphs, a blank line and a curly apostrophe.

For each Fix, ignore any previous result before the first new `busy` label.
Look for one new Fix trigger and one result after `busy`. Gram can draw the same result again when it enables Undo.
For a changed field, add the counts from all successful Fix writes. The total must match the number on the result.
For `Nothing to fix`, the text must stay unchanged and the log must show no writes.

The driver allows 36 seconds for the evidence to agree, including 300 ms to catch late changes.
If the evidence stays incomplete or conflicts, the driver fails that case and stops before it changes the document again.
If a key reaches the editor during Fix, the driver also fails the focus check. It never retries the shortcut.

- One Fix must correct both paragraphs through “Christmas all day.” The driver saves this result before the second Fix.
  The second Fix runs after the Undo window. It must leave the entire result unchanged.
- Selection Fix must correct the same sample and leave both surrounding paragraphs unchanged.
  The clean control is “The meeting starts at noon.”
- After a fresh Fix, the driver appends another paragraph with a typo. Only that paragraph can change.
- The driver runs the same short Review before the two-paragraph Review and immediately after its Undo.
  Both short controls start with `We was waiting. Fix teh quick fox.` and accept only the first step.
  The result must be `We were waiting. Fix teh quick fox.`
  The long Review skips every step except the last. One Return must change only `allday` to `all day.`
  Review can add steps as the model checks later sentences. The driver waits through the 30-second correction deadline.
- Rewrite uses the entire sample between unchanged paragraphs. The first Tab must start another preview and save Friendly.
  One Return after the new preview must write once and keep the blank line.
- A separate two-paragraph Fix tests Cmd+Z within the four-second Undo window.
  The driver also compares the entire original after Undo for selection, the new paragraph, all three Reviews and Rewrite.

Compare `review_before`, `review_long` and `review_after` in the private `events.jsonl` file.
Each needs the exact edit and one exact Undo. The first failure stays in the `review` result even if later steps pass.
For a refusal, compare the surface labels and writes with the two `fixture_pt` events.
The helper measures before the Review shortcut and after the driver waits for the response, before any card key.

All measurements use AppKit points. `window` gives the width and height including the title bar.
`field` and `caret` give x, y, width and height from the top left of that window. Positive y goes down.
A zero-width caret can be valid. A missing caret rectangle appears as `null`.
These measurements describe only the test editor. They cannot establish what Gram's Accessibility lookup returned or why placement failed.

The separate `macos_geometry` test uses Gram's Accessibility adapter with a fresh 680 × 320 point text view for each passage.
Require both `Review short` and `Review long` lines. A skipped fixture proves neither case.
They use the same window-relative coordinates. For the short input, the caret must be inside the field and the card below the first line.
A missing `visible` rectangle means the field is outside the usable area. A missing `caret` means the adapter could not measure the insertion point.
Compare `last` with `caret` to spot a misplaced anchor. Compare `capsule` and `card` with the usable area.
This test measures placement only. The shortcut sequence and Undo still require the isolated driver.

Exit 1 means at least one failure. Exit 2 means incomplete evidence or pending human review. Only all passes return 0.
Keep each attempt private and use a new directory for retries. The driver stops its children and removes its temporary home.
After review, delete only the evidence directory that you created. Leave the source assets and grants unchanged.

The surface log omits preview text. Rewrite, meaning and visual Setup still need human review.
Compare the Friendly preview with the inserted text. Compare each preview and Fix with the original for lost clauses or invented facts.
In Welcome, check that sharing starts off and its switch and label fit above the footer at 100% and 125% scale.
Choose the model, go back and return. Confirm the choice persists, finish Practice and confirm model readiness.
Use the [Setup steps](#macos-setup-and-reset-checks) and [shortcut steps](#live-macos-shortcut-and-undo-checks) on a separate authorized test desktop.
Record the verdict separately. This fixture gives no evidence about signed-in apps or physical keyboards.

## Native services and displays

1. **Audible sound playback:** Run `cargo test -p gram --test sounds -- --ignored plays_through_coreaudio` on a Mac with speakers/headphones and confirm Start, Done, and Error chimes play cleanly in order.
2. **Bundled `SMAppService` login item register/unregister:** Build `target/macos-dev/gram.app` with `scripts/mac-dev.sh`, check `sfltool dumpbtm`, verify `gram` can register/unregister via `SMAppService.mainApp` inside the signed `.app` bundle, confirm **System Settings → General → Login Items** reflects the toggle without launching `gram` immediately, and remove the test item afterwards.
3. **Locked Keychain / GUI unlock prompt:** With the login keychain locked in **Keychain Access**, verify `read_secret` / `store_secret` prompts or returns `KeyringLocked` without falling back to `~/.config/gram/secrets`, and verify the item created under service `io.github.v3rse.gram` stays readable across rebuilds signed with the `gram Dev` certificate.
4. **Live AppKit Accessibility read and guarded replace:** With Accessibility permission granted, run `cargo test -p gram-macos --test macos_ax -- --nocapture` and confirm both fixture tests run without `SKIP:` notices (plain `NSTextField`, multiline `NSTextView` with CRLF/emoji, stale-snapshot refusal, Undo, read-only field, and `NSSecureTextField` blocking).
5. **Geometry on two displays with different scales:** Connect a 1x external display beside a Retina display, with their tops at different heights, and run `cargo test -p gram-macos --test macos_geometry -- --nocapture`. The test opens the fixture on every display in turn and checks for a `Text` watch event after a replace. It then measures the two Review editors. Confirm one `macOS geometry check` line per display, each `work_area` below that display's menu bar and above its Dock (in points, top-down from the primary display), and the test passing. Repeat with the menu bar moved to the external display (**System Settings → Displays → Arrange**). Once `gram daemon` runs on macOS, confirm the capsule and cards sit at the field's edge on both displays.
6. **Menu bar item ([#43](https://github.com/v3rse/gram/issues/43)).** Use a disposable macOS account. Open the signed `target/macos-dev/gram.app` in Finder.
   - Switch between Light and Dark in **System Settings → Appearance**. Make sure that the icon stays visible and sharp on Retina and 1× displays.
   - Click the icon. Make sure that the menu lists **Open Settings**, **Quiet hints**, **Mute sounds** or **Unmute sounds**, **Send Feedback**, and **Quit gram**.
   - Choose **Send Feedback**. Open the diagnostic preview and cancel without sending.
   - Click **Mute sounds**. Make sure that the orb becomes hollow when Setup checks pass and `~/.config/gram/config.toml` shows `sounds = false`. Click **Unmute sounds** to restore the filled orb.
   - Click **Quiet hints**. Make sure that the checkmark and `[always_on] enabled` change. With a remote Provider selected for Corrections, make sure that the menu item names the Provider.
   - Click **Open Settings**. Make sure that Settings opens or comes to the front. When setup needs attention, close Settings and click **Open Settings (setup needed)**. Make sure that Settings opens on **Help & Troubleshooting**.
   - Switch to TextEdit. Use **Open Settings** again. Make sure that the same window comes forward and accepts keyboard input. Repeat with Settings minimized and with gram hidden.
   - While Settings is open, find gram in the Dock and switch back with Cmd+Tab. In **Search settings**, make sure that Fix and Rewrite leave the text alone. Try the displayed Fix shortcut in [Practice](#macos-setup-and-reset-checks).
   - Close Settings. Make sure that gram leaves the Dock and Cmd+Tab and the menu bar item stays available. Reopen Settings and close it again.
   - Click **Quit gram**. Make sure that the icon, `~/Library/Application Support/gram/run/control.sock`, and any `llama-server` that gram started are gone.
   - Reopen gram in Finder. Make sure that Settings opens and the menu bar shows one gram icon.

## Private tester disk image on Apple Silicon

Use a Mac with macOS 14 or later and internet access. Keep the image private and leave Gatekeeper enabled.

For a tagged beta, [check the downloaded DMG, ticket and provenance](updates.md#retain-a-private-macos-beta).
Use the exact downloaded image on a clean test account. Keep its quarantine attribute.
After copying the app to Applications, run these checks before opening it.

```sh
codesign --verify --deep --strict /Applications/gram.app
spctl --assess --type execute /Applications/gram.app
```

Stop if either command fails or macOS blocks launch. Never bypass a warning.
Record the version, run ID, digest and result without personal or certificate details.

For a local development test only, build your own image. You do not need a paid Apple membership.

1. Install the [build tools](development.md#macos-apple-silicon) and [rustup](https://rustup.rs/).
2. [Clone the repository](../README.md#build-from-source) and read the [signing and trust rules](development.md#macos-dev-bundle-and-signing).
3. From the repository root, run `scripts/mac-dev.sh --dmg`. Inspect the [files and notices](correction-assets.md#release-checks) in the app.

The script signs the Local-only app and prints the path to the unsigned
`target/macos-dev/gram-<version>-arm64.dmg`. This is a local development
build. It has no Developer ID signature or notarization for distribution.

For either image, test installation and offline Fix.

1. Quit any running copy of gram. Open the disk image in Finder.
2. Copy `gram.app` from the image to Applications. Eject the image.
3. Open the copy in Applications. After Welcome, select **Download model**. Wait for **Ready**, then disconnect the Mac from the network.
4. In Setup, [give that copy of gram access to TextEdit](#macos-setup-and-reset-checks). If macOS requests a restart, reopen gram.
5. In a plain-text TextEdit document, type `We was waiting.` Press Ctrl+Period.
6. Make sure that Fix produces `We were waiting.` Press Cmd+Z during the Undo cue to restore the original.

Practice uses built-in spelling. The TextEdit grammar change tests Local AI. Rewrite shares the downloaded model.

## macOS Setup and reset checks

On a fresh macOS account, open the signed bundle in Finder before granting Accessibility. Stay offline. After Welcome, choose **Skip** on **Choose your model**. In **Practice**, add a word to the sample. Press the Fix shortcut shown while the field has focus. Make sure that the count and changes match the correction. Press Cmd+Z and check that your added word remains.

Continue to **Set up gram**. Use **Back** to make sure that Practice keeps its text and focus. Continue again. Make sure that System Settings opens only when you activate **Open Accessibility Settings**.

Leave access off in System Settings and return to gram. Make sure that the card still shows **Access off** and gives you a way to try again. Use **Skip** to reach Help & Troubleshooting. In **Try a Fix**, use **Fix** and **Undo**. Try Return on a correct sentence and check for **Nothing to fix**. Repeat without a downloaded model or a registered shortcut. The sample must still work. Quit and reopen the app. Make sure that it opens Help & Troubleshooting and that **Run setup** reopens Welcome.

In Set up gram and Help & Troubleshooting, make sure that the instructions match. Follow the [steps for your macOS version](README.md#first-fix-on-macos) to grant access to TextEdit.

Return to gram and check for **Ready**. If access stays off, quit and reopen gram from Finder. Check the status again in **Help & Troubleshooting**.

Continue to the assistance choice. Make sure that choosing **Quiet hints** shows **2 to fix** beside the sample sentence. Use **Back** and **Continue** to make sure that the choice stays selected. Use **Skip** and make sure that **Writing** still shows the saved setting.

Run setup again and choose **Continue** on **How much help**. Compare the final Fix shortcut and its registration status with **General → Shortcuts**. Repeat with a valid custom chord saved before launch. Use that shortcut in both Practice and Help. Press it again and immediately switch to a TextEdit document with a spelling mistake. Check that the document stays unchanged. Repeat while closing Settings. Press the shortcut in TextEdit and check that only the document changes.

On the last sheet, confirm the saved assistance choice. Make sure that the Local AI offer does not appear again. Choose **Done** while offline. In Help, choose **Download model** and check the retry action. Reconnect, retry and cancel. Start the download in **Models**. Check progress in Help and Models. After installation, check for **Installed** in Help and **Ready** in Models.

Repeat the first launch with a clean account and a running background daemon. Opening ordinary Settings leaves Welcome pending until the first Setup request.

## Offline Fix and Rewrite on macOS

Run the [mounted image and local provider tests](development.md#offline-fix-and-rewrite-on-macos) first.

For the live Fix and Rewrite checks, use a disposable account and a plain-text
TextEdit document.

1. Run `scripts/mac-dev.sh --release`.
2. [Give the signed app access to TextEdit](#macos-setup-and-reset-checks). Grant Input Monitoring if macOS asks.
3. Run `open -n target/macos-dev/gram.app --args daemon`.
4. In Settings → Models, select the local Provider and download the model.
5. Disconnect Wi-Fi and Ethernet. Quit gram and restart the same signed bundle.
6. Type `We was waiting.` in TextEdit. Press Ctrl+Period and check for `We were waiting.`.
7. Type `We are currently in the process of testing the new editor.` and select it.
8. Press Ctrl+Comma. If the preview has multiple pages, click **Next page** until you reach the last page.
9. Click **Accept**. Make sure that TextEdit keeps focus and only the selection changes, with no added newline.
10. Open the preview again and click **Dismiss**. Make sure that the field stays unchanged.
11. Run the [Correction benchmark](correction-benchmark.md#apple-silicon-macos) on AC power and record the results.

For the [physical Mac acceptance check](https://github.com/v3rse/gram/issues/43),
use a fresh test profile with the local Provider and no model. Trigger Rewrite
and click **Cancel** on the offer. Make sure that no download starts. Trigger
Rewrite again and click **Download**. Make sure that progress appears and
**Cancel** stops the transfer. With a completed preview open, change the
selection and click **Accept**. Make sure that gram leaves the text unchanged.

## Live macOS shortcut and undo checks

Use a disposable user account and throwaway editor documents.

1. Build the signed bundle with `scripts/mac-dev.sh`. Start it with `open -n target/macos-dev/gram.app --args daemon`.
2. Before granting privacy permissions, run `target/macos-dev/gram.app/Contents/MacOS/gram settings`. Make sure that the three default chords show as active. If Cmd+Shift+3 is enabled for screenshots, set `fix = "Cmd+Shift+3"` under `[hotkeys]` in `~/.config/gram/config.toml`. Restart gram and make sure that the Fix row stays inactive while Review and Rewrite stay active. Remove the test override and restart again.
3. [Give that copy of gram access to the test editors](#macos-setup-and-reset-checks). Enable Input Monitoring for the same bundle if macOS requires it. Quit and restart gram after changing either permission.
4. With the local model available, focus a throwaway editor document. Press Ctrl+Period, Ctrl+Shift+Period and Ctrl+Comma. Run each action separately. Make sure that Fix, Review and Rewrite keep focus in the editor. Check that Cmd+Period still cancels an editor dialog. Save a custom Fix shortcut with Option and restart gram. Compare the shortcut in onboarding, Help and General. Try the old and new shortcuts.
   - With General open, switch from US to plain Dvorak without restarting gram. Look for `Ctrl+V`, `Ctrl+Shift+V` and `Ctrl+W` with the defaults. Compare Fix in General, Help and onboarding.
   - With key hints visible, click each Rewrite tone and press Tab. Make sure that the editor keeps focus and the selection stays unchanged. Use Shift+Return to turn a page, Return to accept and Esc to dismiss a new preview.
   - In a disposable, offline editor with no send destination, press Tab three times quickly during Rewrite. Press Return while the response streams. Make sure that the editor receives no Return and the draft stays unchanged. After the final preview shows the Return hint, press Return once. Make sure that only the preview replaces the draft.
   - In Review, try Return, Shift+Return and Esc. Move to another field and make sure that it receives the keys.
   - If macOS denies key capture, try the Rewrite tabs and buttons again. With a Review card open, switch between US and plain Dvorak. Check that the three button hints change with the layout without moving to another step. Check the next step too.
   - On US, set `fix = "Cmd+."` under `[hotkeys]` and restart gram. This reserved shortcut makes the file invalid. Run `gram trigger review` with the test document focused. Check that Accept, Skip and Close work by click. With key capture off, make sure that they show no shortcut hints. Remove the invalid entry, restart gram and check the hints again.
   - On US, record `Cmd+E` for Fix and restart gram. Switch to plain Dvorak. Make sure that Fix becomes inactive and Review and Rewrite still work. Press `Cmd+.` in a dialog. It must cancel the dialog without starting Fix.
   - Switch to Dvorak-QWERTY Command, then back to US. Make sure that `Cmd+E` starts Fix once on each layout. Repeat the switches and check that the saved shortcuts stay unchanged.
5. Apply a Correction, then press Cmd+Z while the Undo cue is visible. Make sure that gram restores the original text once. Repeat on a non-US layout, such as German QWERTZ. Cmd+Shift+Z, Cmd+Y, Esc and ordinary typing must still reach the editor while the cue is visible.
6. Open a second document in the same editor and give it an edit to undo. Apply a Correction in the first document, switch to the second, and press Cmd+Z. The second document's own Undo must run. Repeat with a second app, then repeat without moving focus and wait for the cue to disappear before pressing Cmd+Z.
7. Apply a Correction and quit gram with the cue still visible. Make sure that Cmd+Z reaches the editor. Repeat after disabling Input Monitoring, if it was required. If the tap is denied, the Correction can still apply and the capsule omits the Undo cue.

## Login and reset

On a Mac with a disposable user account, install a signed bundle built with `scripts/mac-dev.sh`. Open the app in Finder. Download a model and grant Accessibility in Settings → Help & Troubleshooting. Then make the first Fix in TextEdit using only the app and its shortcut. Confirm permission status changes there. If macOS asks for a restart, reopen gram from Finder. Fix uses Accessibility and registered shortcuts. Setup does not request Input Monitoring.

In the same disposable account, enable **Launch at login** in Settings → General. Log out and back in. Check that gram starts and that Settings opens on **Help & Troubleshooting**. Stage downloaded assets. The tester has no API key controls. Run the following from the installed bundle:

```sh
/Applications/gram.app/Contents/MacOS/gram doctor
/Applications/gram.app/Contents/MacOS/gram report
/Applications/gram.app/Contents/MacOS/gram reset
```

Decline the report. Confirm the reset prompt. Check that the daemon stops and gram disappears from Login Items and the pane where you granted access. The tester leaves credentials in place. Check that the settings file, logs, caches, and data paths listed in [Architecture](architecture.md#macos) are gone. Look for app files named `io.github.v3rse.gram` in `~/Library/Preferences` and `~/Library/Saved Application State`. Run reset again to check that it succeeds twice. Reopen gram in Finder to test setup again. Check key storage separately in a development build.

If you run reset from a script, pass `--yes` after reviewing what it removes. An unfinished reset prints the operations to retry. Reset uses the main app login item through Service Management, so gram does not place a LaunchAgent plist in your Library. Move the app to the Trash for a full uninstall.
