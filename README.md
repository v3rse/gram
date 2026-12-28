# gram

**gram** is a free, Apache-2.0 desktop writing assistant that fixes and rewrites text in the focused field.

The v0.2.0 tester build runs Fix, Review, Quiet hints and Rewrite on your computer. Fast is the default for Corrections. For Rewrite or local AI Corrections, open Settings → Advanced → Local model. Choose [Fast, Balanced or Accurate](docs/rewrite.md#local-provider), then choose Download model. The [tester build](docs/onboarding.md#tester-builds) keeps your saved connections and keys for a later build with all providers.

> **Status:** Linux / Wayland MVP (`v0.1.0`, targeting Omarchy / Hyprland). The Linux tester release is tracked in the [MVP milestone](https://github.com/v3rse/gram/milestone/1), macOS support in the [macOS milestone](https://github.com/v3rse/gram/milestone/3), and broader Wayland desktop support in the [v1.0 milestone](https://github.com/v3rse/gram/milestone/2).

## What it does

- **Correction** — Fixes spelling, grammar, punctuation, and clarity in the focused text field. Defaults to Proofbird and Harper spelling, with optional diff-guarded local LLM (Qwen3.5, 0.8B by default) or, in development builds, the Rewrite **Provider** tier. The local LLM checks one sentence at a time, gets [spelling clues for some sentences with several errors](docs/rewrite.md#the-local-llm-checks-one-sentence-at-a-time) and reuses unchanged results in memory. [The first fix arrives sooner on long passages, but the full check can take longer.](docs/correction-benchmark.md)
- **Apply-and-undo** (`Super+.` on Hyprland, `Ctrl+.` on macOS) — Applies Corrections in place, including across paragraphs in supported Chromium and Electron editors, briefly shows what changed, and lets one undo revert the batch. On Linux, Fix stops if it cannot locate the selected range in Chromium or Electron or if the move crosses [an inline text boundary](docs/linux-writes.md#chromium-paragraphs). The 4 s undo window starts when the write finishes. Press the undo shortcut when its cue appears, while the original field still has focus. On Linux, the cue requires a compatible fcitx5 add-on. If gram catches `Esc` while it checks the text, it stops before the next write and still offers Undo for earlier changes. In tall Chromium and Electron editors on Linux, [gram can place the capsule near the caret](docs/chromium-electron.md#caret-placement-in-tall-editors).
- **Review** (`Super+Shift+.` on Hyprland, `Ctrl+Shift+.` on macOS) — Walks through proposed Corrections one step at a time while focus stays in your text field. You accept or skip [linked changes](docs/review.md#steps-and-dependent-corrections) together. Near the left edge, the card can extend to the right of a narrow field or caret. If gram catches `Esc` while it checks the text, it stops before showing the pending suggestion.
- **Rewrite** (`Super+Alt+.` on Hyprland, `Ctrl+,` on macOS) — Rewrites a selected passage in a chosen **Tone** (`Concise`, `Friendly`, or `Formal`) using a local model (`llama-server`) or, in development builds, your configured AI **Provider**.
- **Always-on** *(opt-in, off by default; **Quiet hints** in Settings → Writing)* — Watches the focused field and flags Corrections when you pause typing without changing text until you trigger gram. After a rate-limited Always-on check, gram skips checks for 30 seconds for the source that returned the rate limit (the Correction engine, or its Rewrite provider, model and endpoint). The capsule leaves when the app clears the field, focus moves away, or a re-check cannot confirm the count.
- **Text access for apps** — Finds supported Electron and Chromium app launchers. On Linux, [the first Fix after launch](docs/chromium-electron.md#first-fix-after-launch) can request the active window state when desktop accessibility is enabled. If gram cannot reach one of these apps, it points you to **Settings → Help & Troubleshooting** to enable or restore Text access. Setup skips launcher changes for known password managers, but [shared Electron settings can still apply](docs/chromium-electron.md#setup-finds-app-launchers). `gram reset` restores a launcher only if nothing changed it since gram wrote it; after an app update it [may ask you to remove two settings by hand](docs/chromium-electron.md#what-reset-does-with-a-launcher).
- **First-run onboarding** — Fix and undo a sample sentence before granting permissions. Practice uses built-in spelling and works offline. On Linux, **Try it** shows the shortcut test result in Settings. **Continue** opens the assistance choice, even if you closed Settings before reaching it. Preview **Only when asked** and **Quiet hints**, then see your configured Fix shortcut. Reopen onboarding from **Settings → Help & Troubleshooting → Run setup**.
- **Tray / menu bar icon** — Shows whether gram is active, muted or needs setup. Its menu opens Settings, turns **Quiet hints** on or off, mutes or unmutes sounds, and quits gram. On macOS, gram appears in the Dock and Cmd+Tab while Settings is open.
- **Privacy by default** — Gram skips password fields and apps on your **Blocklist**. Corrections preserve names, numbers, URLs, emails, recognized paths and shell literals, code, Markdown marks, embedded-object placeholders (`U+FFFC`), and words in your **Dictionary**. Gram disables ONNX Runtime telemetry at startup.

If you press Fix again while gram checks the same text, the check continues.
If there’s nothing to fix, both requests get that result. A later press starts a new check.
During the four-second Undo window, another press keeps the result and the original deadline.
You can undo all the changes with one press, even while gram checks whether the text still matches.
If you type, add a paragraph, change the selection or switch fields, press Fix to start a new check.
If that field loses focus, gram drops the request without reading the next field.

On Linux, gram refuses the first correction write if the editor's text, focus,
selection, or caret changed while it prepared the correction. When Fix changes
words on both sides of the caret, gram asks the editor to keep the caret in
the same place in the unchanged text. You can move the caret and still use gram's Undo.
[Linux write limits](docs/linux-writes.md#caret-and-selection-checks)

If you select part of a word, handle, link, email address or code span, Fix and Review leave the cut fragment alone. They can still correct other words in your selection.
Fast uses the visible sentence boundary when it checks a selection or a clipped field. It can fix spelling in a sentence fragment and add a missing capital at a known sentence start.
Fast keeps recognized titles and initials with the words around them when it checks English grammar. This gives it the whole question in “Does Dr. Wren know?”
Fast leaves sentence-final “too” as written when Proofbird suggests “to”, including beside attached numbered citations such as “too[1].” or “too.[1]”. It can still correct “I want too leave.”
Fast preserves shell assignments such as `PATH=/opt/teh/bin`, nested variables such as `${name:-${fallback}}`, paths such as `./teh/file` and code such as `item->render()`. It can still fix a typo in the prose around them.
Fast can also separate joined words when one contains a typo. To avoid changing names, it needs stronger evidence for capitalized words and may skip a correction when a comma is missing. Add an intentional spelling to your Personal Dictionary to keep it unchanged.

When focus leaves the active field, gram dismisses the Fix orb or the Review or Rewrite card and stops pending work.

Near the left edge of the screen, gram can hide the orb to make room for a Review or Rewrite card.

In the [Rewrite card](docs/rewrite.md), click Concise, Friendly or Formal to change the tone. Use Next page, Accept or Dismiss without leaving the editor. On macOS and Linux, the card also shows keyboard hints when gram can capture keys.

The three global shortcuts (Fix, Review and Rewrite) default to the keys shown above. Change or restore them in Settings → General. On macOS, restart gram after saving new shortcuts. When you switch keyboard layouts, gram releases shortcuts that conflict with reserved commands and restores them when available. On Linux, `gram reset` also removes your custom shortcuts after it asks. Custom shortcuts are written to the `[hotkeys]` table of `config.toml`. See [`docs/config.md`](docs/config.md#shortcuts-hotkeys).

The daemon applies Settings saves and hand edits through the same file watcher. If the file changes again before the daemon reads it, the newer valid settings take effect.

On Linux, open **Settings → Help & Troubleshooting** and scroll to **Try it** to test the desktop shortcut. Click the **Practice text box** and press your Fix shortcut. With Text access enabled, the first press also works when accessibility is idle.

In **Settings → Writing**, use **Try it here** to check, fix and undo sample text on your computer. Your Fix shortcut works in that field and stays on this computer. Turn on **Live spelling** there to try one spelling suggestion after each word; nothing changes until you accept, and it affects only that field.

On Linux, turn on **Settings → Writing → Spelling in other apps** to see a suggestion such as **teh → the** near the caret. Keep typing or correct the word in your editor. The switch is off by default. It runs locally and leaves the [Quiet hints schedule and manual shortcuts](docs/config.md#spelling-in-other-apps-on-linux) alone.

New Blocklist defaults apply on upgrade. If you remove a built-in entry in **Settings → Privacy & Apps**, gram keeps that choice. [Blocklist upgrades](docs/config.md#blocklist-upgrades)

Use **Search settings** in the sidebar to find a setting across all seven sections. For example, type `hotkey` to find **Shortcuts**. See [Settings keyboard navigation](docs/config.md#the-settings-window).

## Platform support

| Platform | Status | What works |
| --- | --- | --- |
| Linux x86-64, Wayland (Omarchy / Hyprland) | Supported | AT-SPI2 Text access, Chromium/Electron handling, fcitx5 key capture, D-Bus control, tray icon, PipeWire sounds |
| macOS 14+ on Apple Silicon | Build, test, and dev bundle | Finder launch, menu bar item, Accessibility setup, `gram doctor`, `gram report`, `gram reset`, global shortcuts, card keys, and [guarded Accessibility edits](docs/macos-writes.md). Build the signed dev bundle with the offline Correction assets for Fix. The local Rewrite provider downloads the arm64 runtime after consent. See the [web editor checks](docs/chromium-electron.md#macos) for the current app matrix. [ADR 0006](docs/adr/0006-macos-platform-adapter.md) |

On macOS, gram uses [guarded keyboard input](docs/macos-writes.md#write-methods) in recognized Chromium, Electron and Gecko web editors. Gram checks the selected text before typing. After each key it confirms the exact text and caret, even across paragraphs.

The launcher and Settings use the same luminous blue orb as the writing pop-ups. The tray and macOS menu bar icon show a filled Pixel Orb when active, a hollow orb when sounds are muted, and an exclamation point beside the orb when gram needs setup.
If macOS menu bar startup times out, gram keeps running. Restart the daemon to try again.

## Quick Start

### Install a release bundle (Linux x86-64, no root)

Release bundles contain the `gram` binary, the fcitx5 add-on, int8 Proofbird weights, ONNX Runtime, systemd user unit, launcher entry, and hicolor icons:

```sh
# From a local release bundle built with scripts/build-release.sh.
# install.sh reads the checksum from the .sha256 file next to the bundle.
GRAM_BUNDLE=target/release-bundle/gram-0.1.0-x86_64-unknown-linux-gnu.tar.gz \
  sh scripts/install.sh

# Configure hotkeys, Text access, and fcitx5 integration interactively:
gram setup
```

Run the same command to update. When a running gram switches builds, the installer restarts `gram.service` and any running `omarchy-fcitx5.service`. If the switch is interrupted, rerun the same bundle to finish it. A repeat install after a completed switch skips the restarts. The installer keeps old files while running processes use them. See [`docs/updates.md`](docs/updates.md#installing-over-a-running-gram).

For Arch Linux packaging (installs the Linux x86-64 release bundle as `gram-writing-bin`; pacman handles updates), see [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) and [`docs/updates.md`](docs/updates.md#cutting-a-linux-release). After installing via pacman, enable and start the user daemon, then run Setup:

```sh
systemctl --user enable --now gram.service
gram setup
```

After a pacman upgrade, restart `gram.service` and `omarchy-fcitx5.service`. Run `gram reset` before removing the package with `pacman -R`.

### First Fix on macOS

Copy `gram.app` to Applications and open it in Finder. In **Practice**, edit the sample and press the Fix shortcut shown in the box. You can also choose **Fix** or press Return. gram shows the changes it made. Choose **Undo** or press Cmd+Z to restore your text. Practice works offline before you grant access.

To use Fix in other apps, continue to **Set up gram**. Choose **Open Accessibility Settings** and turn on gram. If gram is missing, add `gram.app` with **+**. If access stays off, quit and reopen gram.

After the assistance choice, setup offers [local Rewrite](docs/rewrite.md#local-provider). **Download model** starts the optional download (about 550 MB on a new Mac profile). Choose **Done** or **Skip** to finish offline. You can try the sample again under **Help & Troubleshooting → Try a Fix**, grant access or download Rewrite later.

CI keeps the dev disk image on the runner. On your Mac, `scripts/mac-dev.sh --dmg` builds it without Correction assets. Practice can still fix spelling. For offline Fix in TextEdit, [build a private tester disk image on your Mac](docs/onboarding.md#private-tester-disk-image-on-apple-silicon).

### Build from source

**Linux x86-64.** Requires `rustup` (uses pinned toolchain `1.99.1` from [`rust-toolchain.toml`](rust-toolchain.toml)), `libxkbcommon`, `dbus-daemon`, and for the fcitx5 add-on: `cmake`, `ninja`, `extra-cmake-modules`, `pkg-config`, and `fcitx5` development headers.

```sh
git clone https://github.com/v3rse/gram.git
cd gram

# Build the Rust workspace
cargo build --workspace --locked

# Build the C++ fcitx5 add-on
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
```

**macOS 14+ on Apple Silicon.** Install Xcode Command Line Tools and `rustup`, then build and test from the repository root.

```sh
xcode-select --install
cargo build --workspace --locked
brew install openssl@3
PATH="$(brew --prefix openssl@3)/bin:$PATH" cargo test --workspace --locked

# Build and sign the dev gram.app bundle (creates a local "gram Dev" signing identity once if needed)
scripts/mac-dev.sh

# Include Correction assets (requires uv)
scripts/mac-dev.sh --correction-assets
```

See [`docs/onboarding.md`](docs/onboarding.md) for full prerequisites (Arch/Omarchy and Ubuntu/Debian), Correction asset setup, isolated testing, and desktop safety rules.

## Common Commands

### CLI (`gram`)

| Command | Description |
| --- | --- |
| `gram daemon` | Run the background daemon. Linux uses session D-Bus and macOS uses a private socket. |
| `gram trigger fix` | Trigger **Apply-and-undo** Corrections on the focused field and wait up to 35 seconds for the final reply |
| `gram trigger review` | Trigger step-by-step **Review** on the focused field |
| `gram trigger rewrite` | Trigger **Rewrite** on the current selection |
| `gram settings` | Open the Settings window and start gram when needed. Its sections are General, Writing, Rewrite, Personal Dictionary, Privacy & Apps, Help & Troubleshooting and Advanced ([details](docs/config.md#the-settings-window)). |
| `gram mute` | Toggle feedback sounds in `config.toml` |
| `gram setup [--yes]` | Run Linux setup, or open Settings → Help & Troubleshooting on macOS. Changes that need macOS permission still ask for it. |
| `gram doctor` | Check setup without making changes. On macOS, check Accessibility, Correction assets, and the login item. |
| `gram report` | Review setup checks and recent filtered logs, then choose whether to open a pre-filled GitHub issue. |
| `gram reset [--purge] [--yes]` | Undo platform setup after confirmation. Linux uses `--purge` to remove local data. macOS includes local cleanup in every reset. The tester leaves saved credentials alone. |
| `gram build-info` | Print `local-only` (default) or `development` (built with `--no-default-features`). |
| `gram version` / `gram target` / `gram licenses` | Print version, build target triple, or third-party license notices |

On macOS, `gram setup` opens Settings → Help & Troubleshooting. Run the commands from the installed bundle, for example `/Applications/gram.app/Contents/MacOS/gram doctor`. Run `reset` before moving the app to the Trash. It stops gram and clears its login item, Accessibility grant, Keychain entries, settings, logs, caches, and downloaded assets. The signed bundle contains its own Correction assets and goes to the Trash with the app.

### Development & CI

| Command | Description |
| --- | --- |
| `cargo fmt --all --check` | Check Rust formatting |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Lint all workspace targets |
| `DBUS_SESSION_BUS_ADDRESS="unix:path=/tmp/gram-nobus" XDG_RUNTIME_DIR="/tmp/gram-run" cargo test --workspace --locked` | Run workspace unit & integration tests isolated from your desktop D-Bus |
| `cargo test --workspace --locked` | Run workspace tests on macOS with OpenSSL 3 on `PATH` |
| `cargo test -p gram --example rewrite_eval --locked --offline` | Test [Rewrite evaluation](docs/rewrite-evaluation.md) with a fake provider and synthetic passages |
| `cargo deny --locked --all-features check` | Audit crate licenses, advisories, and bans |
| `scripts/build-release.sh --fetch --out target/release-bundle` | Package the Linux x86-64 release bundle |
| `scripts/mac-dev.sh [--correction-assets] [--dmg]` | Build and sign the macOS dev bundle. Optionally add Correction assets or create an unsigned disk image. |
| `scripts/run-acceptance.sh` | Run scripted acceptance checks inside a headless private session. The manual release checks are in [`docs/acceptance-checklist.md`](docs/acceptance-checklist.md). |

CI lints and tests the workspace on Ubuntu 24.04 and Apple Silicon `macos-15`.
Website-only changes run validation on Linux and skip the Mac build.
The `macos` job builds the dev app and unsigned disk image. It also verifies
the local Rewrite downloads and tests offline Fix with the
[Correction assets inside a signed test bundle](docs/correction-assets.md#macos-dev-bundle).

## Architecture Overview

`gram` pairs a Rust daemon with a Rune UI shell. Both targets build from one workspace, and the `gram` binary selects its host adapter at compile time. [Rune](https://github.com/anomalyco/rune) · [ADR 0001](docs/adr/0001-rust-daemon-with-rune-shell.md) · [ADR 0006](docs/adr/0006-macos-platform-adapter.md)

```
crates/
├── gram/           # CLI and daemon (src/bin/gram), cfg-selected host seam (src/host), config watcher, providers (local llama-server, OpenAI, Anthropic, OpenCode), setup & report
├── gram-core/      # Platform-free state machine, CorrectionPipeline, Protected text guards, Review/Rewrite/Always-on logic, PlatformAdapter trait
├── gram-linux/     # Linux PlatformAdapter: AT-SPI2 Text access, Chromium/Electron support, dynamic app launcher setup, Hyprland geometry and surface anchors, fcitx5 D-Bus bridge, keyring, setup
├── gram-macos/     # macOS PlatformAdapter: app identity, guarded Accessibility edits, geometry/work areas, AXObserver focus watch, card keys and Undo, secrets, login items
├── gram-shell/     # Rune field-edge surfaces (status orb, Review/Rewrite/change cards), Settings window, and first-run Welcome/Practice flow
└── gram-spelling/  # Harper spelling and bundled word-frequency data
addon/              # Thin C++17 fcitx5 module that reports focused input context and catches requested keys over D-Bus
```

See [`docs/architecture.md`](docs/architecture.md) for module boundaries, data flows, runtime paths, and interactive diagrams in [`docs/diagrams/`](docs/diagrams/).

## Documentation

- **Start here (contributors & agents):** [`docs/onboarding.md`](docs/onboarding.md) · [`docs/architecture.md`](docs/architecture.md) · [`AGENTS.md`](AGENTS.md)
- **Domain language:** [`GLOSSARY.md`](GLOSSARY.md)
- **Correction benchmarks:** [Corpus, latency, and model spikes](docs/correction-benchmark.md)
- **Architecture Decision Records:** [`docs/adr/`](docs/adr/)
  - [0001 — Rust daemon with Rune shell behind two seams](docs/adr/0001-rust-daemon-with-rune-shell.md)
  - [0002 — Guarded taggers for Corrections](docs/adr/0002-guarded-taggers-for-corrections.md)
  - [0003 — Apache-2.0 license](docs/adr/0003-apache-2-licence.md)
  - [0004 — Seamless, reversible platform setup](docs/adr/0004-seamless-reversible-platform-setup.md)
  - [0005 — Optional diff-guarded LLM tiers for Corrections](docs/adr/0005-optional-diff-guarded-llm-corrections.md)
  - [0006 — macOS platform adapter](docs/adr/0006-macos-platform-adapter.md)
  - [0007 — Private desktop sessions for QA](docs/adr/0007-private-desktop-qa.md)
  - [0008 — Language-independent Correction pipeline](docs/adr/0008-language-independent-corrections.md)
  - [0009 — Licensing review for public distribution of Proofbird](docs/adr/0009-proofbird-distribution.md) (superseded)
  - [0010 — Published licenses for Proofbird and Harper](docs/adr/0010-published-correction-licenses.md)
- **Subsystem guides:** [`docs/config.md`](docs/config.md) · [`docs/linux-writes.md`](docs/linux-writes.md) · [`docs/macos-writes.md`](docs/macos-writes.md) · [`docs/chromium-electron.md`](docs/chromium-electron.md) · [`docs/addon-dbus.md`](docs/addon-dbus.md) · [`docs/review.md`](docs/review.md) · [`docs/rewrite.md`](docs/rewrite.md) · [`docs/correction-assets.md`](docs/correction-assets.md) · [`docs/updates.md`](docs/updates.md) · [`docs/acceptance-checklist.md`](docs/acceptance-checklist.md)

## License

Licensed under the [Apache License, Version 2.0](LICENSE). Third-party attributions live in [`NOTICE`](NOTICE).

Gram relies on the [published Apache-2.0 terms](docs/adr/0010-published-correction-licenses.md) for the pinned Proofbird files and Harper packages, including embedded assets. See the [release checks](docs/correction-assets.md#release-checks).
