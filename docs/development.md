# Development Guide

## 1. Read First (5 minutes)

For every task, read [`AGENTS.md`](../AGENTS.md) for branch, review, public hygiene and required documentation rules. Use [`GLOSSARY.md`](../GLOSSARY.md) for domain terms. Isolate Linux tests from the desktop D-Bus and runtime directory; use the [test commands](#fast-local-checks-matches-ci-checks-job). Follow the [desktop safety rules](#5-live--headless-desktop-checks): use private sessions for scripted desktop checks, never target other windows, and stop on credential prompts. Agents leave live release acceptance to people.

[Human contributor handbook](handbook/README.md) · [Field guide](handbook/04-where-the-bodies-are-buried.md)

Agents, skip the handbook and its diagrams at startup and open only the relevant section when you need a playbook or a trap lookup.

Choose the row for your task.

| Task | Read |
| --- | --- |
| Build, lint or test | [Prerequisites](#2-prerequisites), [build and test](#4-build-lint-and-test), [invariants](#6-key-gotchas--invariants) |
| Beta homepage | [Build and preview the static site](../site/README.md) |
| Change a subsystem | [Subsystem reading map](#7-subsystem-reading-map), relevant [architecture sections](architecture.md#workspace-crates--components) and linked ADRs |
| macOS | [macOS prerequisites](#macos-apple-silicon), [macOS checks](#macos-checks), [ADR 0006](adr/0006-macos-platform-adapter.md) |
| Install or use the CLI | [Quick Start](../README.md#quick-start), [commands](README.md#command-line) |
| Desktop QA | [Desktop checks and safety](#5-live--headless-desktop-checks), [ADR 0007](adr/0007-private-desktop-qa.md) |
| Domain or architectural decision | [Domain guidance](agents/domain.md), [decision index](architecture.md#architectural-decisions-adrs) |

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

CI builds and tests on the arm64 `macos-15` runner. Intel Macs and universal builds are not supported ([ADR 0006](adr/0006-macos-platform-adapter.md)).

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

| Path | Contents |
| --- | --- |
| `Cargo.toml`, `rust-toolchain.toml`, `deny.toml` | Workspace, pinned Rust version and dependency policy |
| [crates/](architecture.md#workspace-crates--components), [addon/](../addon/) | Six Rust crates and the C++17 fcitx5 module |
| [assets/](../assets/), [data/](../data/) | Icons, systemd user unit, launcher and add-on descriptor |
| [packaging/](../packaging/), [scripts/](../scripts/) | Arch package, Mac bundle metadata, builds, installers, signing and tests |
| [docs/](.) | [Subsystem guides](#7-subsystem-reading-map), [decisions](adr/) and acceptance checks |

## 4. Build, Lint, and Test

### Fast local checks (matches CI `checks` job)

From the repository root, run `cargo build --workspace --locked` to build the Rust crates. On Linux, [build the add-on](#build-the-fcitx5-c-add-on) before testing its integration.

```sh
# 1. Formatting
cargo fmt --all --check

# 2. Disk image retry, with a fake hdiutil (no Mac needed)
scripts/check-hdiutil-retry.sh

# 3. Desktop log, Undo and verification fixtures, without a desktop
bash scripts/qa/test-check-logs.sh
python3 -B scripts/qa/verify/test_verify.py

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

Run `cargo test --locked -p gram-core --test passage --test llm_correction` in the same isolated block for the blank-line regressions.
They compare all eight Corrections in a selected passage with the same passage before a signature.
They also cover protected names and byte ranges after a blank line.

For the Review Undo regression tests, use `cargo test --locked -p gram-core --test review review_undo_` in the isolated block above.
The fake editor refuses replacements across paragraph breaks and embedded objects.
The tests cover skipped steps, length changes, focus changes, newer typing and interrupted batches without a model or desktop.

For Gecko batch Undo and selected Rewrite, run `cargo test --locked -p gram-linux gecko` in the same isolated environment.
The tests cover multiline editor flags, unchanged blank lines, and the caret after a single write.
The Rewrite tests compare the selected text with a fixed preview and check that one Undo restores the draft.
Moving the selection before accepting the preview must block the write.
In the [private shortcut check](acceptance-checklist.md#private-linux-shortcut-checks), compare the field before Fix and after one captured Undo.

Run only the Rewrite evaluation tests with `cargo test -p gram --example rewrite_eval --locked --offline`.
On Linux, replace the test command in the isolated block above. The tests use a fake provider and synthetic passages.
See the [Rewrite evaluation guide](rewrite-evaluation.md) for running and rating a baseline.
Use `run --set paragraphs` with the guide’s provider and output options to compare tone and line breaks.

### CI workflows

On pull requests and pushes to `main`, hygiene always runs. [The classifier](../scripts/ci-changes.sh) skips `checks`, `macos` and `release-bundle` for docs alone. This includes `docs/`, top-level Markdown and GitHub issue and PR templates. Skipped jobs count as passed. If classification fails, CI runs all applicable jobs.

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
python3 -B scripts/fixtures/test-release-macos.py
python3 -B scripts/fixtures/test-release-linux.py
actionlint
```

Use Python 3.11 or later for the offline release fixtures. The Mac fixture also needs OpenSSL 3 or later on `PATH`.
It converts a synthetic PKCS#12 archive and simulates signing, notarization, Gatekeeper and upload failures.
It needs no Apple account or keychain.

New CI runs cancel earlier first attempts for the same pull request. Pushes
to `main`, release workflows, and reruns use separate groups.

On pushes to `main`, the `release-bundle` job still builds the full unsigned
Linux bundle and checks the signature script, archive checksum and installer.
It keeps the bundle on the runner.
The [Linux tag workflow](updates.md#cutting-a-linux-release) writes directly to an existing private draft.

The [capacity retry workflow](../.github/workflows/retry-macos.yml) on the default branch can retry the `macos` job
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

### macOS checks

Run the [isolated AppKit driver](macos-acceptance.md#isolated-appkit-verification) for offline model evidence.
Shortcut checks require separate authorization on a disposable test Mac.
Run the portable reporting and safety tests with `python3 -B -m unittest discover -s scripts/qa/verify/macos -p 'test_*.py'`.
The Welcome tests simulate the 25-second first launch. They cover the marker, window focus, early exit, guard refusal and probe timeout.
The tests simulate the editor pipe and clock. They cover the 20-second launch limit, 60 seconds for initial focus and five seconds per reply.
They also simulate a previous Fix result, delayed writes and conflicting evidence within the 36-second Fix deadline.
See the [desktop instructions](macos-acceptance.md#run-the-desktop-cases) for the title bar cue, focus evidence and Fix counts.

On `macos-15`, CI runs [the driver check](../scripts/qa/verify/macos/ci.py) after `real_download`.
It runs the portable tests and compiles and links the AppKit helper without launching it.
It reuses the temporary Fast installation and local-only app. Both paragraphs must get a raw reply.
All desktop cases must report that the run lacks authorization. CI discards the private results.
This check does not score model accuracy or exercise the desktop.

The portable Review tests compare the same short control before and after the long Review.
In `core_replace`, one Core instance uses a simulated Accessibility backend for all three Reviews.
The test checks the card position, opposite accept and skip sequences, exact edits and one Undo for each passage.
Separate controls cover a missing or misplaced caret, a hidden field and a window too short for the card.
On macOS, `macos_geometry` also asks the adapter to locate two fresh AppKit editors with the same inputs.
The test logs window-relative rectangles for the visible field, caret, final character and proposed card.
See the [Mac checklist](macos-acceptance.md#isolated-appkit-verification) for the limits of this check.

The required `macos` job runs the workspace tests and checks signed bundles on Apple Silicon.
It tests offline Practice in a temporary directory. Both disk images stay on the runner.

The manifest signature test uses the OpenSSL 3 command-line tool. Install it with Homebrew or put an existing OpenSSL 3 installation on `PATH`.

```sh
brew install openssl@3
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
PATH="$(brew --prefix openssl@3)/bin:$PATH" cargo test --workspace --locked
```

Run these commands directly on macOS. The [manual checklist](macos-acceptance.md) covers sound, login, Keychain prompts, live Accessibility, displays and the menu bar.

| Tests | Coverage |
| --- | --- |
| `macos_cli`, `macos_control`, `macos_daemon` | CLI, `MacPlatform::connect`, `Desktop::connect`, `Desktop::serve_control`, Settings startup, the real daemon and shutdown |
| `macos_ax`, `macos_geometry` | App identity, Accessibility reads and writes, geometry and focus events on the main thread. The tests serialize the shared AppKit fixture in `tests/fixture`. |
| Native services | Keychain create, read, update and delete with an unlocked login keychain. Login item status, WAV decoding with `AVAudioPlayer`, target asset pins and `kqueue` supervision in `local_model`. |
| Also on Linux | Socket transport (`host::control::socket`), UTF-16 offsets, roles, privacy, guarded writes and Undo, display conversion, placement, notice anchors, focus watch, Keychain fallback and autostart logic. Shell tests cover coordinates, key labels and Settings. |

The `macos-15` runner can activate the fixture on its single display with `AXIsProcessTrusted()` true. Look for `SKIP:` if your Mac lacks permission or cannot bring the fixture forward. A locked login keychain also skips the store test. Live overlays and Accessibility need an interactive Mac with permission. The add-on and signature fixture script run on Linux.

The portable macOS tests cover web selections, paragraph offsets and
[guarded paste](adr/0015-macos-atomic-web-paste.md) with a fake clipboard.
The `core_replace` tests compare the preview, paste and Undo for all three
Rewrite Tones with a measured gap, an explicit blank line and an ordinary break.

The native key tests inspect local events without posting them.
The portable `keytap` tests simulate a disabled tap without a system notification.
The Core `rewrite` tests cover closed capture replies and slow previews during capture recovery.
For Chrome, Slack and Firefox, see the [manual web editor checks](chromium-electron.md#macos).

The `macos_daemon` smoke test starts the real daemon under Rune in a temporary home directory. It waits for `step=tray result=ok`, which gram logs after AppKit creates the item and its menu. The test also checks that the daemon logs one tray startup before it exits.

The `macos_tray` test drives AppKit directly on the main thread. It checks all three states, template image sizes, menu actions, and the fallback to Settings when a save fails. It delays AppKit past the startup deadline with a paused clock and stops a separate startup before the worker takes the reply. Both cases must leave no item. A fresh start must create one item and send one callback per action.

CI starts the signed dev executable with no arguments in an isolated home and checks that the daemon accepts a Setup request. The CLI smoke tests check doctor output and a declined report. The reset tests check path boundaries and retry behavior. The Keychain test clears an isolated test service when the runner has an unlocked login keychain.

### macOS dev bundle and signing

On Apple Silicon, [`scripts/mac-dev.sh`](../scripts/mac-dev.sh) signs the app bundle (`io.github.v3rse.gram`, `LSUIElement = true`). The script can add a certificate to your login Keychain and change trust for your account. Proceed only if you accept that change. To require an existing identity, pass `--identity "gram Dev"` or the full name of your Apple Development identity.

```sh
# Build target/macos-dev/gram.app (debug binary by default; pass --release for release)
scripts/mac-dev.sh

# Also pack an unsigned disk image at target/macos-dev/gram-<version>-arm64.dmg
scripts/mac-dev.sh --dmg
```

The bundler renders [`packaging/macos/Info.plist`](../packaging/macos/Info.plist) (including `NSAccessibilityUsageDescription` and `LSMinimumSystemVersion` `14.0`), builds `Contents/Resources/gram.icns` with `iconutil` from `assets/icon/hicolor/` and the 1024 px slot in `assets/icon/gram.icns`, strips extended attributes, signs the bundle, and verifies it with `codesign --verify --deep --strict`.

The bundler includes the [license and notices](correction-assets.md#macos-dev-bundle) before signing.

- macOS ties Accessibility grants to the bundle identifier (`io.github.v3rse.gram`) and code-signing designated requirement. An ad-hoc signature (`-`) changes on every compile and invalidates the grant, so dev builds never fall back to ad-hoc signing.
- `scripts/mac-dev.sh` selects a signing identity in this order (override with `--identity <name-or-sha1>` or `GRAM_MACOS_SIGN_IDENTITY`):
  1. An existing valid `gram Dev` identity in the login keychain.
  2. An existing valid `Apple Development:` certificate in the login keychain.
  3. Otherwise, it generates a 10-year self-signed `gram Dev` Code Signing certificate once in a `0700` temporary directory, imports it into the login keychain (`-T /usr/bin/codesign`), and adds user-domain Code Signing trust (`security add-trusted-cert -r trustRoot -p codeSign`, no `sudo`).
- On the first run that creates `gram Dev`, macOS shows one standard GUI authorization prompt for user trust settings. Every later rebuild reuses the same certificate fingerprint without prompting. To remove it later, delete `gram Dev` from **Keychain Access → login → My Certificates**.
- On `macos-15`, CI runs `scripts/mac-dev.sh --ad-hoc --dmg` with a Local-only debug binary. It mounts the unsigned disk image and verifies the `.app` with `codesign --verify --deep --strict`. `hdiutil create`, `verify` and `attach` go through [`scripts/hdiutil-retry.sh`](../scripts/hdiutil-retry.sh), which retries `Resource busy` 3 times, 5 s apart, with a warning on the run for each retry. Any other error fails at once. Do not use `--ad-hoc` for local Accessibility testing.

To test launch and permission after a rebuild, use a disposable Mac account.

1. Run `scripts/mac-dev.sh`.
2. Inspect the signature: `codesign -dvv target/macos-dev/gram.app` (confirm `Identifier=io.github.v3rse.gram` and `Authority=gram Dev` or your `Apple Development:` certificate).
3. Run `target/macos-dev/gram.app/Contents/MacOS/gram version` and `open -W -n target/macos-dev/gram.app --args version`.
4. Open `target/macos-dev/gram.app` in Finder. In **Help & Troubleshooting**, [grant access](README.md#first-fix-on-macos) to that copy of gram.
5. Rebuild after a code change with `scripts/mac-dev.sh`. Make sure that `codesign -dvv target/macos-dev/gram.app` shows the same `Authority=` and `Identifier=`. Check that gram keeps the same permissions in **Privacy & Security**.

### Private tester disk image on Apple Silicon

Follow the [private install and offline TextEdit test](macos-acceptance.md#private-tester-disk-image-on-apple-silicon). For a release, follow [Retain a private macOS beta](updates.md#retain-a-private-macos-beta).
Only the protected tag job uses `mac-dev.sh --stage-release` to prepare an unsigned Local-only app for Developer ID signing.
After notarization, `check-macos-assets.sh --release-image` mounts the stapled DMG without rebuilding it.
Manual runs on `main` retain an ad-hoc build on a separate development draft.

### macOS Setup and reset checks

Use a disposable account for [first launch and permissions](macos-acceptance.md#macos-setup-and-reset-checks) and [login and reset](macos-acceptance.md#login-and-reset). Reset removes local data.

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

Continue with [offline TextEdit and consent checks](macos-acceptance.md#offline-fix-and-rewrite-on-macos).

### Live macOS shortcut and undo checks

Linux and macOS CI both exercise card keys and the Undo lease with a fake clock and focus. macOS CI also compiles and links Rune's Carbon backend and the native event tap. Actual hotkey delivery, privacy grants, and event interception require the maintainer's interactive Mac.

Follow the [manual shortcut and Undo procedure](macos-acceptance.md#live-macos-shortcut-and-undo-checks) with disposable documents.

### Build the fcitx5 C++ add-on

```sh
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
```

This produces `target/addon/libgramaddon.so` and a local `target/addon/gram.conf` descriptor. See [`docs/addon-dbus.md`](addon-dbus.md) for the D-Bus protocol and add-on versioning (`addon/VERSION`).

Run `cargo test --locked -p gram-linux --lib addon::fcitx` with the [isolated test environment](#fast-local-checks-matches-ci-checks-job).
The tests use a private fcitx5 process. They cover the first surrounding text update, guarded commits and cancellation before that update.

### Tester builds

Linux and macOS default to the [`local-only` feature](architecture.md#build-and-settings-boundaries).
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

In the [isolated test environment](#fast-local-checks-matches-ci-checks-job), run
`cargo test --locked -p gram --test install release_build_packs_the_bundle_and_its_sha256`
to check the Linux archive with fixture files.

Before pushing a tag, [prepare the draft and follow the release procedure](updates.md#release-procedure).

## 5. Live & Headless Desktop Checks

Use the [verification guide](agents/gram-verify/SKILL.md) to run `scripts/gram-qa verify` for one build and model.
Use `scripts/gram-qa report` to review all attempts and any signed-in app evidence against the [feature map](verification.md).
Missing drivers block verification. Keep every run outside the checkout.
The Linux CI checks run `python3 -B scripts/qa/verify/test_verify.py` with stub drivers and no desktop.
The runner and these tests need Git and Python 3.11 or later.
When present, CI runs the Linux driver tests with `python3 -B scripts/qa/verify/linux/test_run.py`.
The shared runner never opts in to Mac desktop input in CI.

Scripted desktop checks live in `scripts/check-*.sh` and run inside [`scripts/lib/private-session.sh`](../scripts/lib/private-session.sh) (headless `labwc` + nested Hyprland + private D-Bus/AT-SPI/fcitx5) so they never open windows in your active session. Desktop checks that need corrections copy the Fast model and Linux runtime from a trusted fixture into the private data directory. Use a disposable profile to download Fast in Settings → Models, then set `GRAM_ACCEPTANCE_REWRITE_DIR` to its absolute `gram/rewrite` directory. It must contain `models/6ab461498e20/Qwen3.5-0.8B-Q4_K_M.gguf` and `runtime/llama-b12867-vulkan/` with its manifest. The checks never download a model or edit the source. Keep these paths in `ps_stage_local_model` in sync with the pinned catalog.

The [private Linux shortcut checks](acceptance-checklist.md#private-linux-shortcut-checks) use a separate release build and the same trusted runtime.
For Balanced, include `models/f6d5376be1ed/Qwen3.5-2B-Q4_K_M.gguf` in the fixture.
The driver checks the model against the [pinned catalog](../crates/gram/src/provider/local/assets.rs).
Use Python 3.11 or later with GI and AT-SPI, Chromium, Electron, Zen, grim and the private desktop tools above.
Set `GRAM_CHECK_ELECTRON` to the Electron executable if its name differs from `electron`.
The driver needs `unshare`, unprivileged user and network namespaces and `ip` for loopback.
Run its desktop-free tests with `python3 -B scripts/qa/verify/linux/test_run.py`.

The writes, flow guards, placement, Always-on, add-on, Chromium (except the position suite), privacy, Review and reset/reinstall checks need the Fast fixture. Settings, Setup practice and Rewrite use fresh profiles without a model to check consent. On Linux, run the checks with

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

The compose cases start in a fresh editor without a warm-up keystroke.
They check Fix and Undo with the caret at the end and with the body selected
above a signature. The page reports the visible line breaks and caret position.
The `position` suite uses a fixed Rewrite result in the same editor.
It checks that adding or removing a line break leaves the body untouched,
then applies a matching Rewrite and its inverse through the Linux adapter.
A styled second line that would make the next selection unsafe must stop
the Rewrite before the first commit. A plain textarea accepts a change
to the line breaks and undoes it.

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

The Settings check (`scripts/check-settings.sh`) finds every control through AT-SPI, by role, name and extents, and clicks the middle of what it finds. Colour probes (page selected, switch on or off, error line) take their points from those extents too. So a layout change, such as a new row above the page tabs, cannot move a click off its target. The script opens all eight sections, checks that only Models has the local model controls, selects each finish in Theme and checks that the five switches it changes keep their values when you reopen Labs. It tests arrow navigation and checks that **Open Settings (setup needed)** in the tray brings an open window to Help & Troubleshooting. A page tab counts as selected only when AT-SPI reports it checked and it is drawn with its own fill, and a switch counts as on only when it is drawn in the accent colour. Since at-spi2-core 2.61, `org.a11y.Status.IsEnabled` is true only while some program has event listeners on the accessibility bus. In the private session gram's event watch is the only one, so `IsEnabled` drops to false each time a Fix or an Always-on watch ends. The Settings window (AccessKit) then hides its AT-SPI tree, so the script sets `IsEnabled` again before each lookup. With no model installed, the check verifies that Quiet hints starts and stops reading after a settings change and never offers a download. An explicit Fix must offer Fast by default. With Instant spelling-only Fix on, it must fix a typo without a model. The separate Always-on check exercises positive hint counts with a staged model. The Writing practice check points OpenAI at a loopback listener. The session's Super+. bind (and a custom chord) run the real `gram trigger fix`, and the check verifies that the configured Fix shortcut fixes the practice field locally in both assistance modes — seeded text and newly typed text, with Undo — next to Enter and the in-window controls, while the desktop Fix still refuses the search field. It then turns on **Live spelling**, makes sure that the opt-in is saved, and checks one suggestion, Esc to keep the word, Enter or the Fix shortcut to accept (the shortcut reply names no practice words), Check now beside an open suggestion, Ctrl+Z to undo and the opt-out. It also makes sure that Settings practice, live spelling and search never connect to the listener.

The Settings check samples the sidebar and content colors after each theme change. Set `GRAM_CHECK_SHOTS` to an absolute directory to keep the window captures.

For all three themes in light and dark mode, with and without high contrast, run the Rune screenshot tests below. They need a GPU adapter but open no windows. Inspect the 48 General, Theme, Welcome and Send Feedback screenshots for clipped text and controls. The feedback sheets use a synthetic message and never submit a report. Four more sheets compare the 20 px and 36 px orbs at five timestamps, with and without reduced motion. Each finish has three rows for rest, checks and streaming Rewrite. See the [36 px frames before and after the animation change](images/theme/orb-motion.png).

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" XDG_RUNTIME_DIR="$scratch/run" \
  GRAM_CHECK_SHOTS="$scratch/screens" cargo test --locked -p gram-shell settings::screenshots -- --ignored
```

The Settings check also drives search by keyboard. It opens Shortcuts and Config file in General and Idle unload in Models, clears an empty search with `Esc`, and returns to the section tabs. It checks that the test query stays out of logs and a diagnostic report.

The headless `gram-shell` tests check the Models action rows at 860 × 560 and 980 × 760. They switch tiers and check alignment before and after the download size arrives, during progress and after a failure.

At both sizes, `welcome_stats_fit_above_the_footer` checks the Linux and macOS Welcome layouts at 100% and 125% scale.
The reliability text and switch must fit inside the card above Back, Skip and Continue.

The Setup practice check (`scripts/check-setup-practice.sh`) stages 12 Electron launchers via `GRAM_APPLICATION_DIRS`. It walks **Welcome** → **Choose your model** → **Practice** → **SetupGuide** by keyboard without a downloaded model. It checks that Tab reaches the reliability switch and sharing starts off. It checks the default Fast selection, moves to Balanced with the arrow keys and skips the download. Back must restore Balanced. It checks offline fix, undo, **Back**, and **Skip**. On restart, it checks that returning users bypass Welcome and that **Help & Troubleshooting → Run setup** opens it again. It closes and reopens Settings to make sure that the Linux guide offers the saved assistance choice. It checks that **Continue** saves the choice and that the last sheet shows the Fix shortcut and assistance mode without another download offer. **Done** returns to Help & Troubleshooting. It uses the Fix shortcut in **Try it** even without a downloaded model. After setup, it turns off Quiet hints in the private profile and closes the test listener. If the accessibility service goes idle, it types into the Help practice field and checks both the first shortcut reply and the desktop read trace. The sample uses offline spelling with desktop writes and Undo. This step uses `jq` to confirm that Settings still has focus.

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

- Allow 35 seconds for `gram trigger fix`. [Repeat presses and Undo](architecture.md#repeat-fix-and-undo) share a result. `scripts/check-flow-guards.sh` tests both modes, including Peek.
- **Rune patches in root `Cargo.toml`:** `gram-shell` depends on a pinned revision of `anomalyco/rune`. The `[patch.crates-io]` table in the workspace `Cargo.toml` must stay aligned with that pinned revision.
- **`sha2` dev optimization:** `[profile.dev.package.sha2] opt-level = 3` is intentional — hashing the ~530 MB local GGUF model in debug mode is otherwise unusably slow.
- **Protected text & privacy invariants:** Never bypass `Protected text` filtering, password-field blocking, or `Blocklist` checks. Any LLM Correction path must stay diff-guarded ([ADR 0005](adr/0005-optional-diff-guarded-llm-corrections.md)).
- Keep [launcher detection](chromium-electron.md#setup-finds-app-launchers) narrow. Never match all AppImages. Preserve `PASSWORD_MANAGERS` and the byte-exact `legacy_overrides` in `desktop.rs`. [Reset](chromium-electron.md#what-reset-does-with-a-launcher) must leave changed files alone.
- **Shortcuts are user settings:** The Fix, Review and Rewrite chords are the platform adapter's `HotkeyPolicy` defaults with the user's `[hotkeys]` over them (`HotkeyPolicy::resolve`). Never hardcode `Super+.` or any other chord in a hint, error, notice, or label a user sees. Use the label the platform reports, or the resolved chord. Keep desktop-specific defaults and reserved chords out of `gram-core`. Test fixtures may use the defaults.
- **Stub programs in tests:** Write a stub that a test runs with `write_executable` or `copy_executable` from `crates/test-support/executable.rs`, never with `fs::write` or `fs::copy`. Those let a program started by a parallel test inherit the open file, and Linux then refuses to run the stub ("text file busy"). A rename does not fix this.
- **HTTP stubs in tests:** A stub that answers one request per connection sends `Connection: close`. Without it the client can reuse the connection just as the stub closes it, and the next request fails now and then.
- **Reliability stats:** Use a loopback listener for [telemetry tests](../crates/gram/tests/telemetry.rs). Test builds refuse non-loopback destinations. For isolated daemon runs set `GRAM_TELEMETRY_ENDPOINT` to the listener’s full URL before opting in. Never send test events to the public endpoint.
- **Send Feedback:** Use a numeric loopback listener for [feedback tests](../crates/gram/src/feedback/tests.rs). Test builds reject public destinations. Set `GRAM_FEEDBACK_ENDPOINT` to the full loopback URL before sending any synthetic report in a private session. The Settings check opens the sheet from the tray and cancels it.
- **Tray tests need their own process:** `ksni` finds its bus in the environment. Each D-Bus check in `crates/gram/tests/tray.rs` starts a private `dbus-daemon` and runs in a child process that knows only that bus. The ignored `*_child` tests are those children and do nothing when run by hand.
- Test [FSEvents](config.md) on a Mac or `macos-15`. Keep publication in the daemon watcher.
  In `live_reload` tests, wait for the watch to start before creating an empty `config.toml`. Wait for its creation wake before testing edits, removal, or swap files. FSEvents can report a setup write during a later assertion.
- **Disk hygiene:** Debug + release Rust builds plus seeded targets can exceed 15–20 GB. Run `cargo clean` (or clean `target/`) when wrapping up heavy workstreams.
- **Public repository:** Run `scripts/check-public-hygiene.sh origin/main` before you push. It runs gitleaks on the commits after the base, on the staged changes, and on tracked files plus untracked files that git does not ignore. It skips ignored build output such as `target/`, so it also passes after a build. It also rejects home paths and AI attribution trailers.

## 7. Subsystem Reading Map

| If you are touching… | Read first |
| --- | --- |
| Core flows, state machine, guards | [`docs/architecture.md`](architecture.md), [`GLOSSARY.md`](../GLOSSARY.md), [ADR 0001](adr/0001-rust-daemon-with-rune-shell.md) |
| Correction engines, spelling, LLM diff-guard | [Selection guards](review.md#selection-and-protected-text), [ADR 0011](adr/0011-local-ai-default.md), [ADR 0012](adr/0012-remove-proofbird.md), [ADR 0005](adr/0005-optional-diff-guarded-llm-corrections.md), [`docs/correction-assets.md`](correction-assets.md), [`docs/correction-benchmark.md`](correction-benchmark.md) |
| Review flow & dependent Corrections | [`docs/review.md`](review.md), [`docs/review-dependencies.md`](review-dependencies.md) |
| Rewrite and providers | [Provider guide](rewrite.md), [evaluation](rewrite-evaluation.md) |
| Linux Text access, AT-SPI writes, Chromium/Electron | [`docs/linux-writes.md`](linux-writes.md), [`docs/chromium-electron.md`](chromium-electron.md) |
| macOS platform adapter, native design, guarded AX writes | [ADR 0006](adr/0006-macos-platform-adapter.md), [`docs/macos-writes.md`](macos-writes.md), [`docs/architecture.md`](architecture.md) |
| Dynamic app discovery, first-use Text access, launcher drift | [`docs/chromium-electron.md`](chromium-electron.md), [ADR 0004](adr/0004-seamless-reversible-platform-setup.md), `crates/gram-linux/src/desktop.rs` and `setup.rs` |
| fcitx5 C++ add-on & key catching | [`docs/addon-dbus.md`](addon-dbus.md) |
| Settings, `config.toml`, hotkeys | [`docs/config.md`](config.md), [defaults and timers](defaults-inventory.md), [ADR 0004](adr/0004-seamless-reversible-platform-setup.md) |
| Rune, tray icon and menu bar | [Shell](shell.md), [`docs/config.md`](config.md#tray-icon), `crates/gram/src/host/tray.rs`, `tray/sni.rs`, `tray/macos.rs`, and `crates/gram-macos/src/status_item.rs` |
| Shortcuts (`[hotkeys]`, chord rules, Hyprland binds) | [`docs/config.md`](config.md#shortcuts-hotkeys), `crates/gram-core/src/hotkey.rs`, `crates/gram-linux/src/hotkeys.rs`, `crates/gram-linux/src/setup/shortcuts.rs` |
| Packaging, signing, self-updates | [`docs/updates.md`](updates.md), [ADR 0003](adr/0003-apache-2-licence.md) |
| Release acceptance | [Linux checklist](acceptance-checklist.md), [Mac checklist](macos-acceptance.md) |
