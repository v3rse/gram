# Developer Onboarding

This guide gets humans and coding agents from a fresh clone of `gram` to green tests, a local build, and safe desktop verification without stepping on known traps.

> **Keep this doc current:** If your change alters prerequisites, build/test commands, workspace layout, scripts, or invariants, update this file in the same PR (see [`AGENTS.md`](../AGENTS.md#documentation-maintenance-required)).

## 1. Read First (5 minutes)

For every task, read [`AGENTS.md`](../AGENTS.md) for branch, review, public hygiene and required documentation rules. Use [`GLOSSARY.md`](../GLOSSARY.md) for domain terms. Isolate Linux tests from the desktop D-Bus and runtime directory; use the [test commands](#fast-local-checks-matches-ci-checks-job). Follow the [desktop safety rules](#5-live--headless-desktop-checks): use private sessions for scripted desktop checks, never target other windows, and stop on credential prompts. Agents leave live release acceptance to people.

[Human contributor handbook](human-onboarding/README.md) · [Field guide](human-onboarding/04-where-the-bodies-are-buried.md)

Agents, skip the handbook at startup and open only the relevant section when you need a playbook or a trap lookup.

Then follow the links that fit your task:

| Task | Read |
| --- | --- |
| Build, lint or test | [Prerequisites](#2-prerequisites), [build and test](#4-build-lint-and-test), [invariants](#6-key-gotchas--invariants) |
| Beta homepage | [Build and preview the static site](../site/README.md) |
| Change a subsystem | [Subsystem reading map](#7-subsystem-reading-map), relevant [architecture sections](architecture.md#workspace-crates--components) and linked ADRs |
| macOS | [macOS prerequisites](#macos-apple-silicon), [macOS checks](#macos-checks), [ADR 0006](adr/0006-macos-platform-adapter.md) |
| Desktop QA | [Desktop checks and safety](#5-live--headless-desktop-checks), [ADR 0007](adr/0007-private-desktop-qa.md) |
| Domain or architectural decision | [Domain guidance](agents/domain.md), [ADRs](adr/) |

Check these entry-point links with `python3 scripts/check-contributor-links.py`.

## 2. Prerequisites

### Rust toolchain
The repo pins Rust **`1.99.1`** with `clippy` and `rustfmt` in [`rust-toolchain.toml`](../rust-toolchain.toml). `rustup` installs it automatically on first `cargo` command, or run:

```sh
rustup toolchain install --no-self-update
```

### System libraries

**Arch Linux / Omarchy:**
```sh
sudo pacman -S --needed libxkbcommon dbus cmake ninja extra-cmake-modules pkgconf fcitx5 curl unzip
```

**Ubuntu 24.04 / Debian (matches [`.github/workflows/ci.yml`](../.github/workflows/ci.yml)):**
```sh
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  ca-certificates cmake ninja-build extra-cmake-modules pkg-config \
  libxkbcommon-dev dbus-daemon libfcitx5core-dev fcitx5-modules-dev curl unzip
```

### macOS (Apple Silicon)
Use Apple Silicon with macOS 14 or later. Install Xcode Command Line Tools and `rustup`.

```sh
xcode-select --install
```

CI builds and tests on the arm64 `macos-15` runner. Intel Macs and universal builds are not supported in this slice ([ADR 0006](adr/0006-macos-platform-adapter.md)).

### Optional tools
- **`cargo-deny`** — Runs the license/advisory check (`cargo deny --locked --all-features check`). CI pins `0.22.2`.
- **`labwc` + `Hyprland` + `wtype` + `grim`** — Needed for scripted private-session checks (`scripts/run-acceptance.sh` and `scripts/check-*.sh`). `check-settings.sh`, `check-keyring.sh`, `check-review.sh`, and `check-placement.sh`'s click-through check also need `wlrctl`, and `check-keyring.sh` needs `gnome-keyring-daemon` and `/usr/lib/gcr-prompter` (`gnome-keyring` + `gcr`).
- **`cc` with Wayland client headers, `magick` (ImageMagick), and Python GI with Atspi 2.0 and GLib** — Needed by `scripts/check-keyring.sh`.
- **`desktop-file-validate` (`desktop-file-utils`)** — Needed by `scripts/check-reset-reinstall.sh`.
- **Python with Pillow** — Needed for the surface screenshot check and its judge. Install `python-pillow` on Arch.
- **`npm` + `firefox`** — Optional. The Lexical composer check stages a pinned Lexical from npm once (`scripts/qa/prepare-lexical.sh`); without npm it skips. The placement check's tall-field cases need Firefox; without it they skip.
- **`7z` (7-Zip)** — Optional. Lets Setup recognize an unknown type-2 Electron AppImage from its SquashFS metadata without running it. Install `7zip` on Arch and Ubuntu 24.04. [Arch package](https://archlinux.org/packages/extra/x86_64/7zip/), [Ubuntu package](https://packages.ubuntu.com/noble/7zip).
- **`rsvg-convert` (`librsvg`) + `python3`** — Optional. Run `scripts/render-icons.sh` to regenerate the favicon, Linux app PNGs, and macOS app and menu bar icons. See the [icon guide](../assets/icon/README.md).

## 3. Repository Layout

```
gram/
├── Cargo.toml                 # Workspace root, Rune [patch.crates-io], dev profile tweaks
├── rust-toolchain.toml        # Pinned Rust channel (1.99.1)
├── deny.toml                  # License, ban, and advisory policy
├── AGENTS.md                  # Agent rules, doc maintenance contract, skill pointers
├── GLOSSARY.md                # Canonical domain vocabulary
├── crates/
│   ├── gram/                  # Main binary: CLI, daemon, config, providers, setup, report, reset
│   ├── gram-core/             # Platform-free state machine, pipelines, guards, traits, test fakes
│   ├── gram-linux/            # Linux PlatformAdapter (AT-SPI2, Hyprland, Chromium/Electron, fcitx5, secrets)
│   ├── gram-macos/            # macOS PlatformAdapter (macOS 14+ arm64; AX focus/read/guarded replace, geometry, focus watch, Keychain/file secrets, SMAppService login item)
│   ├── gram-shell/            # Rune UI: floating field-edge surfaces + Settings window
│   └── gram-spelling/         # Harper spelling + bundled word-frequency data
├── addon/                     # C++17 fcitx5 module (CMake + Ninja)
├── assets/                    # App and tray SVGs, hicolor PNGs, and gram.icns
├── data/                      # systemd user unit, .desktop file, fcitx5 addon descriptor template
├── packaging/                 # Distro and platform packaging (Arch PKGBUILD, macOS Info.plist)
├── scripts/                   # Release and macOS dev bundlers, installer, signing, and check scripts
└── docs/                      # Architecture, ADRs, subsystem specs, diagrams, acceptance checklist
```

## 4. Build, Lint, and Test

### Fast local checks (matches CI `checks` job)

CI runs formatting, the shell fixtures, and the dependency audit before it
installs the Linux build libraries. Failures in those checks stop the job
before Clippy or workspace tests compile code.

Website changes run hygiene and the Linux checks. CI checks the JavaScript
syntax on Linux and runs `site/build.sh` if it is present. If the change only
touches `site/` and paths already allowed for docs-only changes, CI skips
`macos`. Site changes with additions and deletions can include a move and run
the Mac checks. Native changes and unknown diffs also run the Mac checks.

Run the CI fixtures and lint after editing a workflow or its scripts.

```sh
bash scripts/fixtures/test-ci-changes.sh
python3 -B scripts/fixtures/test-ci-retry-macos.py
python3 -B scripts/fixtures/test-ci-uploads.py
python3 -B scripts/fixtures/test-release-linux.py
actionlint
```

New CI runs cancel earlier first attempts for the same pull request. Pushes
to `main`, release workflows, and reruns use separate groups.

On pushes to `main`, the `release-bundle` job still builds the full unsigned
Linux bundle and checks the signature script, archive checksum and installer.
It keeps the bundle on the runner.
The [Linux tag workflow](updates.md#cutting-a-linux-release) writes directly to an existing private draft.

The [capacity retry workflow](../.github/workflows/retry-macos.yml) starts
working after it lands on the default branch. It can retry the `macos` job
once on a current `main` push or a run linked to one current pull request. It checks that
the other jobs reached their expected results. GitHub must report the hosted
runner acquisition failure and show that the job had no runner and no steps.
GitHub provides a general notice about runner capacity even for jobs that
start, so the notice alone is insufficient. Workflows cancelled by a person
or superseded by a newer run are ineligible. Fork pull requests with no
reliable PR association in the Actions API are also ineligible. The retry
workflow checks the branch and attempt just before the request. GitHub does
not offer a rerun request tied atomically to the current branch head.

The Linux `checks` and macOS `macos` jobs cache builds of Cargo dependencies.
Each platform and job has its own key, which includes the runner image, Rust
pin, and Cargo inputs. Successful push runs on `v3rse/gram`'s `main` branch
can save entries. Pull request runs can restore an exact match. On a miss,
Cargo builds from scratch. Both jobs run their full checks on hits and misses.

```sh
# 1. Formatting
cargo fmt --all --check

# 2. Disk image retry, with a fake hdiutil (no Mac needed)
scripts/check-hdiutil-retry.sh

# 3. Desktop log and Undo fixtures, without a desktop
bash scripts/qa/test-check-logs.sh

# 4. Release signature verification fixture
scripts/check-release-signature.sh target/signature-check

# 5. Dependency and license audit (if cargo-deny is installed)
cargo deny --locked --all-features check

# 6. Clippy (all workspace targets, warnings denied)
cargo clippy --workspace --all-targets --locked -- -D warnings

# 7. Workspace tests — ALWAYS isolate D-Bus so tests never talk to your live desktop session
scratch=$(mktemp -d)
mkdir -p "$scratch/run" && chmod 700 "$scratch/run"
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" \
  XDG_RUNTIME_DIR="$scratch/run" \
  cargo test --workspace --locked
rm -rf "$scratch"
```

> **Why isolate D-Bus for `cargo test`?**
> Several tests verify daemon/AT-SPI/keyring failure paths and D-Bus registration. Running without an isolated `DBUS_SESSION_BUS_ADDRESS` and `XDG_RUNTIME_DIR` can collide with a running `gram daemon` or your desktop keyring.

The Linux installer tests cover an interrupted switch, a retry with the same bundle, and service restart failures. They use temporary homes and a fake systemd command. See the [installer restart behavior](updates.md#installing-over-a-running-gram).

Run only the Rewrite evaluation tests with `cargo test -p gram --example rewrite_eval --locked --offline`.
Use the Linux isolation above. The tests use a fake provider and synthetic passages.
See the [Rewrite evaluation guide](rewrite-evaluation.md) for running and rating a baseline.
Use `run --set paragraphs` with the guide’s provider and output options to compare tone and line breaks.

### macOS checks

The required `macos` job runs the workspace tests and checks signed bundles on Apple Silicon.
It tests offline Practice in a temporary directory. Both disk images stay on the runner.

The manifest signature test uses the OpenSSL 3 command-line tool. Install it with Homebrew or put an existing OpenSSL 3 installation on `PATH`.

```sh
brew install openssl@3
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="$(brew --prefix openssl@3)/bin:$PATH" cargo test --workspace --locked
```

Run these commands directly on macOS. On macOS, `gram-shell` enables Rune's `metal-backend` feature. The tests cover the workspace, the CLI (`macos_cli`), the CLI talking to the daemon's control socket including `Desktop::connect` / `Desktop::serve_control` and `gram settings` starting the daemon (`macos_control`), the live `gram daemon` startup/CLI/shutdown smoke test (`macos_daemon`), `gram-macos` workspace identity and Accessibility read/replace checks (`macos_ax`), geometry and focus-watch checks on the main thread (`macos_geometry`, which places the fixture on every display), plus portable UTF-16 offset, role-classification, privacy, guarded-replace/undo, display and work-area conversion across scales and arrangements, notice-anchor, focus-watch state machine, Keychain/file fallback, and autostart tests that also run on Linux, Keychain store/read/update/delete (when the runner has an unlocked login keychain, otherwise skipped), `SMAppService.mainApp` status querying, `AVAudioPlayer` WAV decoding/initialization, per-target asset pins, `kqueue` `llama-server` supervision (`local_model`), and `gram-shell`'s coordinate-conversion, placement, key-label, and Settings UI tests. The fixture tests in `macos_ax` and `macos_geometry` drive the AppKit fixture (`examples/ax_fixture.rs`). The current `macos-15` runner reports `AXIsProcessTrusted()` as true and activates the fixture window, so CI runs them for real on its one display. On a host without the grant, or where the window cannot become frontmost, they skip with an explicit `SKIP:` notice instead of failing. Every fixture window is the same app, so the tests run one fixture at a time (`tests/fixture`). The socket transport's own tests (`host::control::socket`) and `gram-shell`'s portable coordinate/string tests also run on Linux. Live overlay and AppKit Accessibility read/write checks require a real Mac with an interactive desktop session and Accessibility permission granted. The fcitx5 add-on and release signature fixture script are Linux checks.

The portable macOS tests cover web selections, paragraph offsets and
[guarded paste](adr/0015-macos-atomic-web-paste.md) with a fake clipboard.
The native key tests inspect local events without posting them.
For Chrome, Slack and Firefox, see the [manual web editor checks](chromium-electron.md#macos).

The `macos_daemon` smoke test starts the real daemon under Rune in a temporary home directory. It waits for `step=tray result=ok`, which gram logs after AppKit creates the item and its menu. The test also checks that the daemon logs one tray startup before it exits.

The `macos_tray` test drives AppKit directly on the main thread. It checks all three states, template image sizes, menu actions, and the fallback to Settings when a save fails. It delays AppKit past the startup deadline with a paused clock and stops a separate startup before the worker takes the reply. Both cases must leave no item. A fresh start must create one item and send one callback per action.

**Checks that require a real Mac (beyond headless `macos-15` CI):**

1. **Audible sound playback:** Run `cargo test -p gram --test sounds -- --ignored plays_through_coreaudio` on a Mac with speakers/headphones and confirm Start, Done, and Error chimes play cleanly in order.
2. **Bundled `SMAppService` login item register/unregister:** Build `target/macos-dev/gram.app` with `scripts/mac-dev.sh`, check `sfltool dumpbtm`, verify `gram` can register/unregister via `SMAppService.mainApp` inside the signed `.app` bundle, confirm **System Settings → General → Login Items** reflects the toggle without launching `gram` immediately, and remove the test item afterwards.
3. **Locked Keychain / GUI unlock prompt:** With the login keychain locked in **Keychain Access**, verify `read_secret` / `store_secret` prompts or returns `KeyringLocked` without falling back to `~/.config/gram/secrets`, and verify the item created under service `io.github.v3rse.gram` stays readable across rebuilds signed with the `gram Dev` certificate.
4. **Live AppKit Accessibility read and guarded replace:** With Accessibility permission granted, run `cargo test -p gram-macos --test macos_ax -- --nocapture` and confirm both fixture tests run without `SKIP:` notices (plain `NSTextField`, multiline `NSTextView` with CRLF/emoji, stale-snapshot refusal, Undo, read-only field, and `NSSecureTextField` blocking).
5. **Geometry on two displays with different scales:** Connect a 1x external display beside a Retina display, with their tops at different heights, and run `cargo test -p gram-macos --test macos_geometry -- --nocapture`. The test opens the fixture on every display in turn and ends with a `Text` watch event after a replace. Confirm one `macOS geometry check` line per display, each `work_area` below that display's menu bar and above its Dock (in points, top-down from the primary display), and the test passing. Repeat with the menu bar moved to the external display (**System Settings → Displays → Arrange**). Once `gram daemon` runs on macOS, confirm the capsule and cards sit at the field's edge on both displays.
6. **Menu bar item ([#43](https://github.com/v3rse/gram/issues/43)).** Use a disposable macOS account. Open the signed `target/macos-dev/gram.app` in Finder.
   - Switch between Light and Dark in **System Settings → Appearance**. Make sure that the icon stays visible and sharp on Retina and 1× displays.
   - Click the icon. Make sure that the menu lists **Open Settings**, **Quiet hints**, **Mute sounds** or **Unmute sounds**, and **Quit gram**.
   - Click **Mute sounds**. Make sure that the orb becomes hollow when Setup checks pass and `~/.config/gram/config.toml` shows `sounds = false`. Click **Unmute sounds** to restore the filled orb.
   - Click **Quiet hints**. Make sure that the checkmark and `[always_on] enabled` change. With a remote Provider selected for Corrections, make sure that the menu item names the Provider.
   - Click **Open Settings**. Make sure that Settings opens or comes to the front. When setup needs attention, close Settings and click **Open Settings (setup needed)**. Make sure that Settings opens on **Help & Troubleshooting**.
   - Switch to TextEdit. Use **Open Settings** again. Make sure that the same window comes forward and accepts keyboard input. Repeat with Settings minimized and with gram hidden.
   - While Settings is open, find gram in the Dock and switch back with Cmd+Tab. In **Search settings**, make sure that Fix and Rewrite leave the text alone. Try the displayed Fix shortcut in [Practice](#macos-setup-and-reset-checks).
   - Close Settings. Make sure that gram leaves the Dock and Cmd+Tab and the menu bar item stays available. Reopen Settings and close it again.
   - Click **Quit gram**. Make sure that the icon, `~/Library/Application Support/gram/run/control.sock`, and any `llama-server` that gram started are gone.
   - Reopen gram in Finder. Make sure that Settings opens and the menu bar shows one gram icon.

### macOS dev bundle and signing

Build and sign the agent app bundle (`io.github.v3rse.gram`, `LSUIElement = true`) on Apple Silicon macOS with [`scripts/mac-dev.sh`](../scripts/mac-dev.sh):

```sh
# Build target/macos-dev/gram.app (debug binary by default; pass --release for release)
scripts/mac-dev.sh

# Also pack an unsigned disk image at target/macos-dev/gram-<version>-arm64.dmg
scripts/mac-dev.sh --dmg
```

The bundler renders [`packaging/macos/Info.plist`](../packaging/macos/Info.plist) (including `NSAccessibilityUsageDescription` and `LSMinimumSystemVersion` `14.0`), builds `Contents/Resources/gram.icns` with `iconutil` from `assets/icon/hicolor/` and the 1024 px slot in `assets/icon/gram.icns`, strips extended attributes, signs the bundle, and verifies it with `codesign --verify --deep --strict`.

The bundler includes the [license and notices](correction-assets.md#macos-dev-bundle) before signing.

**Stable signing identity (required so Accessibility grants survive rebuilds):**

- macOS ties Accessibility grants to the bundle identifier (`io.github.v3rse.gram`) and code-signing designated requirement. An ad-hoc signature (`-`) changes on every compile and invalidates the grant, so dev builds never fall back to ad-hoc signing.
- `scripts/mac-dev.sh` selects a signing identity in this order (override with `--identity <name-or-sha1>` or `GRAM_MACOS_SIGN_IDENTITY`):
  1. An existing valid `gram Dev` identity in the login keychain.
  2. An existing valid `Apple Development:` certificate in the login keychain.
  3. Otherwise, it generates a 10-year self-signed `gram Dev` Code Signing certificate once in a `0700` temporary directory, imports it into the login keychain (`-T /usr/bin/codesign`), and adds user-domain Code Signing trust (`security add-trusted-cert -r trustRoot -p codeSign`, no `sudo`).
- On the first run that creates `gram Dev`, macOS shows one standard GUI authorization prompt for user trust settings. Every later rebuild reuses the same certificate fingerprint without prompting. To remove it later, delete `gram Dev` from **Keychain Access → login → My Certificates**.
- On `macos-15`, CI runs `scripts/mac-dev.sh --ad-hoc --dmg` with a Local-only debug binary. It mounts the unsigned disk image and verifies the `.app` with `codesign --verify --deep --strict`. `hdiutil create`, `verify` and `attach` go through [`scripts/hdiutil-retry.sh`](../scripts/hdiutil-retry.sh), which retries `Resource busy` 3 times, 5 s apart, with a warning on the run for each retry. Any other error fails at once. Do not use `--ad-hoc` for local Accessibility testing.

**Verify bundle launch and grant survival on a Mac:**

1. Run `scripts/mac-dev.sh`.
2. Inspect the signature: `codesign -dvv target/macos-dev/gram.app` (confirm `Identifier=io.github.v3rse.gram` and `Authority=gram Dev` or your `Apple Development:` certificate).
3. Run `target/macos-dev/gram.app/Contents/MacOS/gram version` and `open -W -n target/macos-dev/gram.app --args version`.
4. Open `target/macos-dev/gram.app` in Finder. In **Help & Troubleshooting**, [grant access](#macos-setup-and-reset-checks) to that copy of gram.
5. Rebuild after a code change with `scripts/mac-dev.sh`. Make sure that `codesign -dvv target/macos-dev/gram.app` shows the same `Authority=` and `Identifier=`. Check that gram keeps the same permissions in **Privacy & Security**.

### Private tester disk image on Apple Silicon

Use a disposable account on an Apple Silicon Mac with macOS 14 or later.
For the build, connect to the internet. Install the [Xcode Command Line
Tools](#macos-apple-silicon) and [rustup](https://rustup.rs/). Keep the image private.
Inspect the [files and notices](correction-assets.md#release-checks) in the app, including Harper assets embedded in the executable.

The app needs a stable signing identity so that Accessibility access survives
rebuilds. You do not need a paid Apple membership. By default, the script
reuses a valid `gram Dev` or `Apple Development` identity. If neither exists,
it creates a self-signed `gram Dev` certificate and imports it into your login
Keychain. macOS asks you to trust it for code signing in your account.
Only proceed if you accept that change. To require an existing identity
without creating one or changing trust, add `--identity "gram Dev"` or pass
the full name of your existing Apple Development identity.

In Terminal, open your copy of the `gram` repository and run the build.
If you need a copy, run `git clone https://github.com/v3rse/gram.git` and then `cd gram` first.

```sh
scripts/mac-dev.sh --dmg
```

The script signs the Local-only app and prints the path to the unsigned
`target/macos-dev/gram-<version>-arm64.dmg`. This is a local development
build. It has no Developer ID signature or notarization for distribution.

1. Quit any running copy of gram. Open the disk image in Finder.
2. Copy `gram.app` from the image to Applications. Eject the image.
3. Open the copy in Applications. After Welcome, select **Download model**. Wait for **Ready**, then disconnect the Mac from the network.
4. In Setup, [give that copy of gram access to TextEdit](#macos-setup-and-reset-checks). If macOS requests a restart, reopen gram.
5. In a plain-text TextEdit document, type `We was waiting.` Press Ctrl+Period.
6. Make sure that Fix produces `We were waiting.` Press Cmd+Z during the Undo cue to restore the original.

Practice uses built-in spelling. The TextEdit grammar change tests Local AI. Rewrite shares the downloaded model.

### macOS Setup and reset checks

CI starts the signed dev executable with no arguments in an isolated home and checks that the daemon accepts a Setup request. The CLI smoke tests check doctor output and a declined report. The reset tests check path boundaries and retry behavior. The Keychain test clears an isolated test service when the runner has an unlocked login keychain.

On a fresh macOS account, open the signed bundle in Finder before granting Accessibility. Stay offline. After Welcome, choose **Skip** on **Choose your model**. In **Practice**, add a word to the sample. Press the Fix shortcut shown while the field has focus. Make sure that the count and changes match the correction. Press Cmd+Z and check that your added word remains.

Continue to **Set up gram**. Use **Back** to make sure that Practice keeps its text and focus. Continue again. Make sure that System Settings opens only when you activate **Open Accessibility Settings**.

Leave access off in System Settings and return to gram. Make sure that the card still shows **Access off** and gives you a way to try again. Use **Skip** to reach Help & Troubleshooting. In **Try a Fix**, use **Fix** and **Undo**. Try Return on a correct sentence and check for **Nothing to fix**. Repeat without a downloaded model or a registered shortcut. The sample must still work. Quit and reopen the app. Make sure that it opens Help & Troubleshooting and that **Run setup** reopens Welcome.

In **Set up gram** and **Help & Troubleshooting**, check that the instructions match. Click **Open Accessibility Settings**. Under **System Settings → Privacy & Security**, follow the instructions for the pane that opens.

- On macOS 14–26, turn on gram in **Accessibility**. If gram is missing, add `gram.app` with **+**.
- On macOS 27 or later, look for **System & App Protection Override**. If prompted, click **Choose Apps**. Change **Ask First** to **Always** for TextEdit. **Override System Protections** gives gram control of all apps. [Apple's guide](https://support.apple.com/en-us/149699) uses **At Any Time** and **Bypass System Protections** for these options.

Return to gram and check for **Ready**. If access stays off, quit and reopen gram from Finder. Check the status again in **Help & Troubleshooting**.

Continue to the assistance choice. Make sure that choosing **Quiet hints** shows **2 to fix** beside the sample sentence. Use **Back** and **Continue** to make sure that the choice stays selected. Use **Skip** and make sure that **Writing** still shows the saved setting.

Run setup again and choose **Continue** on **How much help**. Compare the final Fix shortcut and its registration status with **General → Shortcuts**. Repeat with a valid custom chord saved before launch. Use that shortcut in both Practice and Help. Press it again and immediately switch to a TextEdit document with a spelling mistake. Check that the document stays unchanged. Repeat while closing Settings. Press the shortcut in TextEdit and check that only the document changes.

On the last sheet, confirm the saved assistance choice. Make sure that the Local AI offer does not appear again. Choose **Done** while offline. In Help, choose **Download model** and check the retry action. Reconnect, retry and cancel. Start the download in **Models**. Check progress in Help and Models. After installation, check for **Installed** in Help and **Ready** in Models.

Repeat the first launch with a clean account and a running background daemon. Opening ordinary Settings leaves Welcome pending until the first Setup request.

On a Mac with a disposable user account, install a signed bundle built with `scripts/mac-dev.sh`. Open the app in Finder. Download a model and grant Accessibility in Settings → Help & Troubleshooting. Then make the first Fix in TextEdit using only the app and its shortcut. Confirm permission status changes there. If macOS asks for a restart, reopen gram from Finder. Fix uses Accessibility and registered shortcuts. Setup does not request Input Monitoring.

In the same disposable account, enable **Launch at login** in Settings → General. Log out and back in. Check that gram starts and that Settings opens on **Help & Troubleshooting**. Stage downloaded assets. The tester has no API key controls. Run the following from the installed bundle:

```sh
/Applications/gram.app/Contents/MacOS/gram doctor
/Applications/gram.app/Contents/MacOS/gram report
/Applications/gram.app/Contents/MacOS/gram reset
```

Decline the report. Confirm the reset prompt. Check that the daemon stops and gram disappears from Login Items and the pane where you granted access. The tester leaves credentials in place. Check that the settings file, logs, caches, and data paths listed in [Architecture](architecture.md#macos) are gone. Look for app files named `io.github.v3rse.gram` in `~/Library/Preferences` and `~/Library/Saved Application State`. Run reset again to check that it succeeds twice. Reopen gram in Finder to test setup again. Check key storage separately in a development build.

If you run reset from a script, pass `--yes` after reviewing what it removes. An unfinished reset prints the operations to retry. Reset uses the main app login item through Service Management, so gram does not place a LaunchAgent plist in your Library. Move the app to the Trash for a full uninstall.

### Retain a private macOS beta

Routine CI discards the test image. [Retain macOS beta](../.github/workflows/release-macos.yml)
keeps the release DMG that passes the mounted checks and offline Practice below.
The app has an ad-hoc signature. The DMG is unsigned and unnotarized.
Keep macOS protections enabled. A maintainer still needs to test the app on a Mac.

Use an existing GitHub draft marked as a prerelease. It must target `main`
and have the exact title `Gram X.Y.Z beta for Linux and macOS`. GitHub can
show a temporary `untagged-*` name or the matching `vX.Y.Z` tag.
With write access, find the draft ID in the authenticated release list.

```sh
gh api --paginate repos/v3rse/gram/releases --jq '.[] | select(.draft and .prerelease) | [.id, .name, .target_commitish, .tag_name]'
```

In Actions, select **Retain macOS beta** and run it on `main`. Enter
`version` without `v`, the full reviewed `source_sha` at the tip of `main`,
and the numeric `draft_id`. If `main` advances during the build, review the
new commit before trying again. A push of `vX.Y.Z` starts the Mac workflow
independently of Linux. The tag must point to a commit on `main`, and exactly
one draft must match. Neither trigger creates a tag or publishes the draft.

Keep the draft unpublished throughout the upload. The workflow checks the draft
before each file and compares GitHub's SHA-256 digest with the local digest.
It uploads the DMG last. If any file already exists or an upload fails,
inspect the draft for partial files before retrying. The workflow never
replaces files. It does not store the image in Actions artifacts.

After a successful run, use the authenticated GitHub Releases page to download
the DMG, its `.sha256` file and its `.provenance.json` file from the draft
to an empty directory. Replace `X.Y.Z` with the reviewed version.

```sh
image=gram-X.Y.Z-arm64.dmg
cat "$image.provenance.json"
shasum -a 256 -c "$image.sha256"
hdiutil verify "$image"
```

Compare the repository, commit, run ID and attempt with the successful Actions run.
Make sure that the checksum matches the digest in the provenance file.
Run `python3 -B scripts/fixtures/test-release-macos.py` to test the upload
checks offline.

### Offline Fix and Rewrite on macOS

On Apple Silicon, run `scripts/check-macos-assets.sh --dmg` to repeat the mounted image test.
The script uses the [dev signing rules](#macos-dev-bundle-and-signing). CI uses `--ad-hoc`.
The script mounts the image read-only and checks the signature, arm64 target, Local-only build and [notices](correction-assets.md#release-checks).
Under `sandbox-exec`, the test runs the mounted executable's `doctor` and uses built-in spelling on a fixture field.
It needs no downloaded model. The script detaches the image on exit. CI verifies the Local AI model and runtime download separately in a temporary directory.

On the hosted runner, `llama-server` started but the Rewrite request hit its
30-second deadline. The maintainer's Mac is needed for the offline Rewrite
smoke, Accessibility with a local dev certificate, and the
[Correction benchmark](correction-benchmark.md#apple-silicon-macos).
Run `scripts/check-macos-assets.sh --rewrite` on that Mac. It downloads the
assets first, then calls the local Provider without IP access. Its signed
bundle supervises the real `llama-server`. The test expects a shorter reply
about testing the new editor. You can place `--rewrite` before or after the
bundle options.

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
11. Run the linked Correction benchmark on AC power and record the results.

For the [physical Mac acceptance check](https://github.com/v3rse/gram/issues/43),
use a fresh test profile with the local Provider and no model. Trigger Rewrite
and click **Cancel** on the offer. Make sure that no download starts. Trigger
Rewrite again and click **Download**. Make sure that progress appears and
**Cancel** stops the transfer. With a completed preview open, change the
selection and click **Accept**. Make sure that gram leaves the text unchanged.

### Live macOS shortcut and undo checks

Linux and macOS CI both exercise card keys and the Undo lease with a fake clock and focus. macOS CI also compiles and links Rune's Carbon backend and the native event tap. Actual hotkey delivery, privacy grants, and event interception require the maintainer's interactive Mac.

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

### Build the fcitx5 C++ add-on

```sh
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
```

This produces `target/addon/libgramaddon.so` and a local `target/addon/gram.conf` descriptor. See [`docs/addon-dbus.md`](addon-dbus.md) for the D-Bus protocol and add-on versioning (`addon/VERSION`).

### First-run model choice

After Welcome, Local AI defaults to Fast (Qwen3.5-0.8B, about 533 MB).
Balanced uses Qwen3.5-2B (about 1.28 GB). Accurate uses Qwen3.5-4B (about 2.74 GB).
The download total includes any missing runtime files.
Use the arrow keys to select a tier. Selection saves the choice without downloading.
Select **Download model** to start. Check progress, **Cancel** and **Retry download** after a failure.
If the model is **Ready**, select **Continue**.
**Skip** opens Practice with the built-in spelling engine. Live spelling also works offline.
In development builds, choose a provider in Settings → Models. Select **Bring your own AI** in Settings → Advanced to use it for Corrections.

Without the selected model, trigger Fix, Review or Rewrite in a supported field.
Each local action must ask before downloading. After installation, run Fix or Review again.
Rewrite resumes its preview while the card stays open.

### Tester builds

Use the Cargo feature `local-only` for the v0.2.0 tester on Linux and macOS.
It is on by default. Cargo compiles out external clients, dispatch and credential handling.
Only for development, use `cargo build --locked -p gram --no-default-features` to include them.
Run the same isolated workspace tests with `--no-default-features` to exercise those clients against stubs.
Rebuild with the defaults before packaging.
Run `gram build-info` on the binary that you plan to package.
It must print `local-only`. Quit the old daemon before switching builds.

- On Linux, follow the bundle steps below. Both CI and tag builds pass the feature.
- On Apple Silicon, follow the [private tester disk image steps](#private-tester-disk-image-on-apple-silicon).
  Add `--release` for an optimized build.
  Either `--release` or `--dmg` selects the feature and checks any supplied `--binary`.
  The default debug app also runs locally.
- On either platform, run `cargo test --workspace --locked --features gram/local-only` with the isolation described above.
  The Linux private Settings and Rewrite checks also accept a tester binary.
  The Rewrite check dismisses the download offer and checks the loopback stub for unexpected requests.
  Run the keyring check only with the explicit development build. After building it, use
  `scripts/run-acceptance.sh --no-build --only '^check-keyring$'` to keep that binary.

### Build a Linux release bundle

```sh
# Build release binary + add-on
cargo build --locked --release -p gram --features local-only
target/release/gram build-info
cmake -S addon -B target/addon -G Ninja && cmake --build target/addon

# Pack the tarball without downloading a model
scripts/build-release.sh --out target/release-bundle
```

See the [release checks](correction-assets.md#release-checks) and [Local AI benchmarks](correction-benchmark.md).

### Cut a Linux release

Before tagging, follow the [release procedure](updates.md#release-procedure). Save the matching draft prerelease before pushing the tag.
In the [isolated test environment](#fast-local-checks-matches-ci-checks-job), run
`cargo test --locked -p gram --test install release_build_packs_the_bundle_and_its_sha256`
to check the Linux archive with fixture files.

The [Linux tag workflow](../.github/workflows/release.yml) uses Docker on the hosted Ubuntu runner for the build and packaged key test.
The protected `release` environment signs the verified digest in a `gram-release-v2` manifest.
The workflow keeps all six Linux files on the draft. It never publishes or replaces an asset.
Run `python3 -B scripts/fixtures/test-release-linux.py` from the repository root with Python 3.11 or later to simulate transfers offline.

Maintainer manual steps (full guide in [`docs/updates.md`](updates.md#cutting-a-linux-release)):
1. Use the existing signing key that matches `data/update-public-key`. Follow the [release environment setup](updates.md#one-time-repository-setup-maintainer) if needed.
2. Push tag `v<version>` on `main` matching `gram version`, approve the `release` environment jobs, and smoke-test the draft release (install, upgrade over a running gram, which the installer restarts, and `gram reset` on a clean Linux machine) before publishing.
3. For Arch / AUR (`packaging/arch/PKGBUILD`, `pkgname=gram-writing-bin` because Arch's `extra/gram` is an unrelated code editor; confirm the final AUR name before upload), run `updpkgsums`, `makepkg --printsrcinfo > .SRCINFO`, verify `makepkg -si`, and push to AUR. Pacman manages updates (`.package-managed` disables the in-app self-updater; source distro builds can set `GRAM_DISABLE_SELF_UPDATE=1`), and `gram-writing-bin.install` prints the post-install (`systemctl --user enable --now gram.service` and `gram setup`), post-upgrade, and pre-remove (`gram reset`) steps.

AppImage and Nix packaging remain deferred because the host must load the fcitx5 add-on.

## 5. Live & Headless Desktop Checks

Scripted desktop checks live in `scripts/check-*.sh` and run inside [`scripts/lib/private-session.sh`](../scripts/lib/private-session.sh) (headless `labwc` + nested Hyprland + private D-Bus/AT-SPI/fcitx5) so they never open windows in your active session. Desktop checks that need corrections copy the Fast model and Linux runtime from a trusted fixture into the private data directory. Use a disposable profile to download Fast in Settings → Models, then set `GRAM_ACCEPTANCE_REWRITE_DIR` to its absolute `gram/rewrite` directory. It must contain `models/6ab461498e20/Qwen3.5-0.8B-Q4_K_M.gguf` and `runtime/llama-b12867-vulkan/` with its manifest. The checks never download a model or edit the source. Keep these paths in `ps_stage_local_model` in sync with the pinned catalog.

The writes, flow guards, placement, Always-on, add-on, Chromium (except the position suite), privacy, Review and reset/reinstall checks need that fixture. Settings, Setup practice and Rewrite use fresh profiles without a model to check consent. On Linux, run the checks with

```sh
# Run the full scripted acceptance suite
GRAM_ACCEPTANCE_REWRITE_DIR=/path/to/fixture/gram/rewrite scripts/run-acceptance.sh

# Run a single check without rebuilding
scripts/run-acceptance.sh --no-build --only check-settings
```

The private session's virtual keyboard (`wtype`, started by `ps_start_keyboard`) must stay for the whole run. Without it no window is active and no field has focus, so a late case fails with `no focused field`, and a slow or loaded machine fails more cases. Do not give it a time that a run can reach. A check that starts its own `wtype` follows the same rule. [#125](https://github.com/v3rse/gram/issues/125)

`check-privacy.sh` and `check-always-on.sh` share one privacy rule for password
fields and Blocklisted apps, in `scripts/lib/atspi-calls.sh`. gram may make no
`Text`, `EditableText` or `Value` call. The only property it may read is
`Get("org.a11y.atspi.Accessible", "Parent")`. Both checks fail if their call
monitor stops or misses a marker call. See
[linux-writes.md](linux-writes.md#privacy-rule-for-reads).

The Always-on, privacy, flow guard, add-on, Review, and Chromium checks set `GRAM_LOG=trace`.
The privacy checks scan both captured daemon output and `$XDG_STATE_HOME/gram/gram.log`.
Failure output shows known log metadata and add-on method names.
Raw replies, field text, window titles, and D-Bus bodies stay in the private session.

See the header of [`scripts/check-chromium.sh`](../scripts/check-chromium.sh) for the private Chromium check cases.

For a first Fix with Quiet hints off, run `scripts/check-chromium.sh target/debug/gram target/addon cold`.
Set `GRAM_CHECK_ELECTRON` to an Electron executable for a separate run in Electron.
The private session uses a disposable GSettings keyfile so gram can read the launcher's saved choice.
The check uses the page title and input context before Fix. An AT-SPI probe can hide a cold start failure.
It checks the corrected text and one Gram Undo.

The cases that use gram's Undo wait for its key capture and fail early if the Undo window already closed.
They wait for a successful Undo in the state log before they check the page for the restored text.
A long Undo can take over 20 seconds under load.
If the Correction engine hits its 30-second limit, the long-field check makes sure that the field stayed unchanged before retrying.
It tries up to five times. [#19](https://github.com/v3rse/gram/issues/19)

The surfaces check captures idle, busy, streaming (the Rewrite card and its tones), ready, error, applied (the 2-row change list), many (8 changes with `+3 more`) and review across white, black, and busy backdrops in `animated`, `reduced-motion`, and `high-contrast` modes after the first frames settle. It samples the busy orb in every mode. The log names the screenshots under `target/acceptance-logs/surfaces-*/`. Run just this check after building with `scripts/run-acceptance.sh --no-build --only '^check-surfaces'`.

The fixture uses Cobalt by default. To check Graphite or Ember, set `GRAM_FIXTURE_THEME=graphite` or `GRAM_FIXTURE_THEME=ember` before the same command. This variable affects only the example. The fixture uses the same Settings publication path as the daemon.

The surfaces judge (`check-surfaces-judge`, `scripts/qa/judge-surfaces.py`) reads those screenshots. It runs pixel checks across all three backdrops: no surface on the typed line, `<= 2%` shadow alpha at the field-facing cut, every surface and shadow inside the backdrop (and zero outer shadow in `high-contrast`), no dark seam in the 4 px gap above the change card, WCAG `>= 4.5:1` text contrast across every pop-up text region in light, dark and high contrast, and no dark disc behind the orb on white. It writes `contact-sheet.png` next to the screenshots. Set `GRAM_QA_JUDGE` to a command that judges one screenshot against [`scripts/qa/surfaces-rubric.md`](../scripts/qa/surfaces-rubric.md); the rubric gives the protocol. Without a judge the case reports `NEEDS REVIEW`, not `PASS`. The rubric's **Known failures** section lists expected failures: the case reports `EXPECTED FAILURE` while one happens and fails once it no longer does, so the line gets removed. The pixel check flagged the dark orb disc on white until #137 lightened it and [#101](https://github.com/v3rse/gram/issues/101) replaced it with a luminous pixel orb and soft halo. `python3 scripts/qa/test-judge-surfaces.py` tests the judge's verdicts on drawn screenshots, with no desktop.

`run-acceptance.sh` reports `NEEDS REVIEW` (exit 78) and `EXPECTED FAILURE` (exit 79) apart from passes. Neither counts as passed, and neither fails the run.

The typing-feel check (`check-typing-feel`, `scripts/check-chromium.sh … typing`) types for about 60 s with Always-on on and 60 s with it off, in alternating blocks, in Chromium. It fails on any dropped key, a p95 key delay over 40 ms above the Always-on-off run, or a worst delay over 250 ms above it. It also fails unless Always-on read the field in every on block and never while off, and showed a `to fix` capsule at least once. The limits are in [`scripts/qa/typing-feel.py`](../scripts/qa/typing-feel.py).

The Lexical check (`check-lexical`, `scripts/check-chromium.sh … lexical`) types S1, `Shift+Enter` and S2 into a Lexical composer set up like T3 Code's. It needs `4 fixed`, both paragraphs corrected with the break kept, and one `Ctrl+Z` that restores both. T3 Code itself is not started: it would need a signed-in profile.

The Linux position fixtures check a stale caret, a fresh correction, and
Undo after another caret move. The GTK 4 case runs in `scripts/check-writes.sh`.
For Chromium, build `cargo build --locked -p gram-linux --example write_check`
and run `scripts/check-chromium.sh target/debug/gram target/addon position`.
The unit tests move the caret during a write check to exercise the gap between
initial validation and the first native edit.

The placement check (`scripts/check-placement.sh`) verifies exact 0 px visible pop-up geometry and shadow-expanded layer bounds clamped to `work_area` (with 0 px added on the field-facing side), checks pointer pass-through inside the expanded transparent margin (`gtk3-scale-1.25`), and opens the checklist page's `#tall` field in Firefox with a throwaway profile. The caret sits on line 40, first in the middle of the window and then near its bottom. The surfaces must sit next to the caret line, not over it, and inside the window. If a run of `ONLY=<regex>` matches no case, the check exits 77 (skip) instead of passing.

The placement check also opens tall plain and rich text editors in Chromium at 125% scale.
With the toolbar visible, it compares the capsule and caret to the page's coordinates before and after scrolling.
A short input, an empty editor and a caret scrolled out of sight exercise field placement.
Set `ONLY=chromium-viewport` to select these cases.

The Settings check (`scripts/check-settings.sh`) finds every control through AT-SPI, by role, name and extents, and clicks the middle of what it finds. Colour probes (page selected, switch on or off, error line) take their points from those extents too. So a layout change, such as a new row above the page tabs, cannot move a click off its target. The script opens all nine sections, checks that only Models has the local model controls, selects each finish in Theme and checks that the five switches it changes keep their values when you reopen Labs. It tests arrow navigation and checks that **Open Settings (setup needed)** in the tray brings an open window to Help & Troubleshooting. A page tab counts as selected only when AT-SPI reports it checked and it is drawn with its own fill, and a switch counts as on only when it is drawn in the accent colour. Since at-spi2-core 2.61, `org.a11y.Status.IsEnabled` is true only while some program has event listeners on the accessibility bus. In the private session gram's event watch is the only one, so `IsEnabled` drops to false each time a Fix or an Always-on watch ends. The Settings window (AccessKit) then hides its AT-SPI tree, so the script sets `IsEnabled` again before each lookup. With no model installed, the check verifies that Quiet hints starts and stops reading after a settings change and never offers a download. An explicit Fix must offer Fast by default. With Instant spelling-only Fix on, it must fix a typo without a model. The separate Always-on check exercises positive hint counts with a staged model. The Writing practice check points OpenAI at a loopback listener. The session's Super+. bind (and a custom chord) run the real `gram trigger fix`, and the check verifies that the configured Fix shortcut fixes the practice field locally in both assistance modes — seeded text and newly typed text, with Undo — next to Enter and the in-window controls, while the desktop Fix still refuses the search field. It then turns on **Live spelling**, makes sure that the opt-in is saved, and checks one suggestion, Esc to keep the word, Enter or the Fix shortcut to accept (the shortcut reply names no practice words), Check now beside an open suggestion, Ctrl+Z to undo and the opt-out. It also makes sure that Settings practice, live spelling and search never connect to the listener.

The Settings check samples the sidebar and content colors after each theme change. Set `GRAM_CHECK_SHOTS` to an absolute directory to keep the window captures.

For all three themes in light and dark mode, with and without high contrast, run the Rune screenshot test below. It draws Settings and Welcome offscreen with sample data. It needs a GPU adapter but opens no windows. The test compares the background colors and orb pixels. Inspect the 24 PNGs for clipped text and controls.

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" XDG_RUNTIME_DIR="$scratch/run" \
  GRAM_CHECK_SHOTS="$scratch/screens" cargo test --locked -p gram-shell theme_screenshots -- --ignored
```

The Settings check also drives search by keyboard. It opens Shortcuts in General and Idle unload in Models, clears an empty search with `Esc`, and returns to the section tabs. It checks that the test query stays out of logs and a diagnostic report.

The Setup practice check (`scripts/check-setup-practice.sh`) stages 12 Electron launchers via `GRAM_APPLICATION_DIRS`. It walks **Welcome** → **Choose your model** → **Practice** → **SetupGuide** by keyboard without a downloaded model. It checks the default Fast selection, moves to Balanced with the arrow keys and skips the download. Back must restore Balanced. It checks offline fix, undo, **Back**, and **Skip**. On restart, it checks that returning users bypass Welcome and that **Help & Troubleshooting → Run setup** opens it again. It closes and reopens Settings to make sure that the Linux guide offers the saved assistance choice. It checks that **Continue** saves the choice and that the last sheet shows the Fix shortcut and assistance mode without another download offer. **Done** returns to Help & Troubleshooting. It uses the Fix shortcut in **Try it** even without a downloaded model. After setup, it turns off Quiet hints in the private profile and closes the test listener. If the accessibility service goes idle, it types into the Help practice field and checks both the first shortcut reply and the desktop read trace. The sample uses offline spelling with desktop writes and Undo. This step uses `jq` to confirm that Settings still has focus.

The practice check expects **Sample fixed** inside **Try it** after the Fix shortcut. Set `GRAM_CHECK_SHOTS` to an absolute directory to save `choose-your-model.png` and `try-it-fixed.png` from the private session. A Rune test delivers the setup checks after the window opens and verifies that an unfinished guide still offers **Continue**.

The Keyring check (`scripts/check-keyring.sh`) starts a private `gnome-keyring-daemon` and `gcr-prompter` on the private session bus with a throwaway login collection, drives **Settings → Models** via AT-SPI, and verifies unlock-answered, unlock-cancelled, and no-keyring file-consent flows without touching the host keyring or `~/.config/gram/secrets`.

The Reset and Reinstall check (`scripts/check-reset-reinstall.sh`) packs a release bundle from the freshly built `gram` binary and add-on, installs it into a throwaway `$HOME` with `scripts/install.sh` and a private `systemctl` stand-in, runs `gram setup --yes`, simulates a unit-restart re-login, verifies `gram reset --yes` removes installed/setup artifacts while keeping user settings and models, and checks the reinstall round trip with Fix and Undo.
The check verifies that installation leaves the legacy model directory absent and reset keeps the staged Local AI model.

Before releasing, a person runs the manual steps on a live Omarchy desktop. Agents run only the private suite for release acceptance. The release checklist lists what the scripts cover. The QA ADR describes the plan for CI. [Acceptance checklist](acceptance-checklist.md#automated-coverage) · [ADR 0007](adr/0007-private-desktop-qa.md)

**Desktop safety rules (especially for agents):**
- Never screenshot, query over AT-SPI, or send synthetic input to windows you did not launch.
- Never edit the user's dotfiles, `~/.config/hypr`, or restart `omarchy-fcitx5.service` / user apps during tests.
- If a live desktop check is required outside a private session, hold `flock /run/user/$UID/gram-desktop.lock` for the whole run, so only one agent uses the desktop at a time.
- Work on a fresh, empty workspace, only in windows you launched (fixture apps, throwaway browser profiles with `--password-store=basic`). Close them and return to the original workspace afterwards.
- Never send keys (`wtype`, Hyprland `send_shortcut`) without an explicit window address that belongs to your fixture. Load gram's fcitx5 add-on only in a private nested session.
- If something asks for a password or a keyring unlock, stop that step and note it on the issue. Leave issues labelled `ready-for-human` to a person.

## 6. Key Gotchas & Invariants

- **Slow Fix replies:** With [Peek before Fix](review.md#peek-before-fix), the first request returns the preview count. By default, `gram trigger fix` waits for the final write, even when the first Correction appears immediately. Repeated requests for the same text in the same field share one result through the Undo window. The private `check-flow-guards.sh` fixture tests both cases. Allow up to 35 seconds for the reply on Linux and macOS. Other commands keep their five-second reply timeout.

- **Rune patches in root `Cargo.toml`:** `gram-shell` depends on a pinned revision of `anomalyco/rune`. The `[patch.crates-io]` table in the workspace `Cargo.toml` must stay aligned with that pinned revision.
- **`sha2` dev optimization:** `[profile.dev.package.sha2] opt-level = 3` is intentional — hashing the ~530 MB local GGUF model in debug mode is otherwise unusably slow.
- **Protected text & privacy invariants:** Never bypass `Protected text` filtering, password-field blocking, or `Blocklist` checks. Any LLM Correction path must stay diff-guarded ([ADR 0005](adr/0005-optional-diff-guarded-llm-corrections.md)).
- **Dynamic app discovery:** Setup reads the XDG user application directory first, then `$XDG_DATA_DIRS` (or `GRAM_APPLICATION_DIRS` in tests), and lets a user entry mask the system entry. It skips `Hidden=true` entries and Omarchy web apps, keeps `NoDisplay` aliases, and groups entries that launch the same executable (except apps that share a system `electron` runtime). Do not replace this with a blanket `.AppImage` match: that would edit unrelated launchers. Unknown AppImages need the optional `7z` read-only check. Keep password managers out of discovery (`PASSWORD_MANAGERS` in `desktop.rs`). Tests stand in for `7z` with the scripts in `crates/gram-linux/tests/fixtures/`.
- **Launcher reset is exact or hands-off:** `gram reset` acts on a launcher only when it is a regular file that matches `<app>.desktop.gram-written` byte for byte and the saved copy named by `.gram-kind` is there. The one exception is a launcher from a released version that kept no record: reset acts on it only when it is byte-identical to that release's output for that app. Otherwise reset keeps everything and prints a notice ([ADR 0004](adr/0004-seamless-reversible-platform-setup.md)). After an app update, you may have to remove `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility` by hand. Do not add logic that unpicks a changed file, and do not change `legacy_overrides` in `desktop.rs`: it repeats released writers byte for byte.
- **Shortcuts are user settings:** The Fix, Review and Rewrite chords are the platform adapter's `HotkeyPolicy` defaults with the user's `[hotkeys]` over them (`HotkeyPolicy::resolve`). Never hardcode `Super+.` or any other chord in a hint, error, notice, or label a user sees. Use the label the platform reports, or the resolved chord. Keep desktop-specific defaults and reserved chords out of `gram-core`. Test fixtures may use the defaults.
- **Stub programs in tests:** Write a stub that a test runs with `write_executable` or `copy_executable` from `crates/test-support/executable.rs`, never with `fs::write` or `fs::copy`. Those let a program started by a parallel test inherit the open file, and Linux then refuses to run the stub ("text file busy"). A rename does not fix this.
- **HTTP stubs in tests:** A stub that answers one request per connection sends `Connection: close`. Without it the client can reuse the connection just as the stub closes it, and the next request fails now and then.
- **Tray tests need their own process:** `ksni` finds its bus in the environment. Each D-Bus check in `crates/gram/tests/tray.rs` starts a private `dbus-daemon` and runs in a child process that knows only that bus. The ignored `*_child` tests are those children and do nothing when run by hand.
- **Live config reload:** The daemon watches `~/.config/gram/config.toml` and applies edits without a restart ([`docs/config.md`](config.md)). Keep publication in the daemon's watcher. A Settings save wakes it to reread the file, so a delayed save cannot supersede a newer edit. The file events are inotify on Linux and FSEvents on macOS (`crates/gram/src/host/watch.rs`). The macOS watcher can only be run on a Mac or on the `macos-15` CI job.
  In `live_reload` tests, wait for the watch to start before creating an empty `config.toml`. Wait for its creation wake before testing edits, removal, or swap files. FSEvents can report a setup write during a later assertion.
- **macOS adapter:** `gram-macos` implements Focus, app identity, secure-field detection, UTF-16 offsets, Accessibility text access, guarded replace, field geometry and work areas, the notice anchor, the `AXObserver` focus watch, card keys and Undo capture, Keychain/file secrets and login items. Rune registers the global shortcuts. `gram daemon` starts on macOS, serves `trigger`/`settings`/`mute` over the control socket, and shuts down on `SIGTERM`, `SIGINT`, or **Quit gram**. Finder opens Settings on Help & Troubleshooting and starts the menu bar item. The macOS host handles `setup`, `doctor`, `report`, and `reset`. See the [macOS design](adr/0006-macos-platform-adapter.md) for the native services and privacy rules.
- **Disk hygiene:** Debug + release Rust builds plus seeded targets can exceed 15–20 GB. Run `cargo clean` (or clean `target/`) when wrapping up heavy workstreams.
- **Git workflow:** One issue, one short-lived branch, one small PR to `main` that says `Closes #N`. Never push directly to `main`, never force-push. CI (`fmt`, `clippy`, `test` on Ubuntu and macOS, `signature`, `cargo-deny`, `hygiene`) must be green before merging. CI runs on pull requests and on pushes to `main`. When a change touches only `docs/`, top-level `*.md` files or the GitHub issue and PR templates, [`scripts/ci-changes.sh`](../scripts/ci-changes.sh) tells CI to skip `checks`, `macos`, and `release-bundle`. The `hygiene` job always runs. Skipped jobs count as passed. If the `changes` job fails, every applicable build job runs. Agent-written PRs open as drafts and are marked ready, with auto-merge, only after a review from a different model family approves the latest commit (see `AGENTS.md`).
- **Public repository:** Run `scripts/check-public-hygiene.sh origin/main` before you push. It runs gitleaks on the commits after the base, on the staged changes, and on tracked files plus untracked files that git does not ignore. It skips ignored build output such as `target/`, so it also passes after a build. It also rejects home paths and AI attribution trailers.

## 7. Subsystem Reading Map

| If you are touching… | Read first |
| --- | --- |
| Core flows, state machine, guards | [`docs/architecture.md`](architecture.md), [`GLOSSARY.md`](../GLOSSARY.md), [ADR 0001](adr/0001-rust-daemon-with-rune-shell.md) |
| Correction engines, spelling, LLM diff-guard | [ADR 0011](adr/0011-local-ai-default.md), [ADR 0012](adr/0012-remove-proofbird.md), [ADR 0005](adr/0005-optional-diff-guarded-llm-corrections.md), [`docs/correction-assets.md`](correction-assets.md), [`docs/correction-benchmark.md`](correction-benchmark.md) |
| Review flow & dependent Corrections | [`docs/review.md`](review.md), [`docs/review-dependencies.md`](review-dependencies.md) |
| Rewrite & Providers (local `llama-server`, OpenAI, Anthropic, OpenCode) | [`docs/rewrite.md`](rewrite.md) |
| Linux Text access, AT-SPI writes, Chromium/Electron | [`docs/linux-writes.md`](linux-writes.md), [`docs/chromium-electron.md`](chromium-electron.md) |
| macOS platform adapter, native design, guarded AX writes | [ADR 0006](adr/0006-macos-platform-adapter.md), [`docs/macos-writes.md`](macos-writes.md), [`docs/architecture.md`](architecture.md) |
| Dynamic app discovery, first-use Text access, launcher drift | [`docs/chromium-electron.md`](chromium-electron.md), [ADR 0004](adr/0004-seamless-reversible-platform-setup.md), `crates/gram-linux/src/desktop.rs` and `setup.rs` |
| fcitx5 C++ add-on & key catching | [`docs/addon-dbus.md`](addon-dbus.md) |
| Settings, `config.toml`, hotkeys | [`docs/config.md`](config.md), [ADR 0004](adr/0004-seamless-reversible-platform-setup.md) |
| Tray icon and menu bar | [`docs/architecture.md`](architecture.md), [`docs/config.md`](config.md#tray-icon), `crates/gram/src/host/tray.rs`, `tray/sni.rs`, `tray/macos.rs`, and `crates/gram-macos/src/status_item.rs` |
| Shortcuts (`[hotkeys]`, chord rules, Hyprland binds) | [`docs/config.md`](config.md#shortcuts-hotkeys), `crates/gram-core/src/hotkey.rs`, `crates/gram-linux/src/hotkeys.rs`, `crates/gram-linux/src/setup/shortcuts.rs` |
| Packaging, signing, self-updates | [`docs/updates.md`](updates.md), [ADR 0003](adr/0003-apache-2-licence.md) |
