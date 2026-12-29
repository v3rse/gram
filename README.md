# gram

**gram** is a free, Apache-2.0 desktop writing assistant that fixes and rewrites text in the focused field.

Local AI is the default for Fix, Review, Quiet hints and Rewrite. In setup, choose [Fast, Balanced or Accurate](docs/rewrite.md#local-provider), then select **Download model**. You can skip the download and try spelling offline. The next action that needs Local AI offers the selected model. Use **Settings → Models** to change the tier, manage downloads or set the idle timeout. The [tester build](docs/onboarding.md#tester-builds) keeps your saved connections and keys for a later build with all providers.

> **Status:** Linux / Wayland MVP (`v0.1.0`, targeting Omarchy / Hyprland). The Linux tester release is tracked in the [MVP milestone](https://github.com/v3rse/gram/milestone/1), macOS support in the [macOS milestone](https://github.com/v3rse/gram/milestone/3), and broader Wayland desktop support in the [v1.0 milestone](https://github.com/v3rse/gram/milestone/2).

[Human contributor handbook](docs/human-onboarding/README.md) · [Field guide](docs/human-onboarding/04-where-the-bodies-are-buried.md)

Agents, skip the handbook at startup and open only the relevant section when you need a playbook or a trap lookup.

## What it does

- **Correction** — Fixes spelling, grammar, punctuation, and clarity in the focused text field. Local AI uses Qwen3.5-0.8B by default. In development builds, **Bring your own AI** uses your Rewrite **Provider**. The local LLM checks one sentence at a time, gets [spelling clues for some sentences with several errors](docs/rewrite.md#the-local-llm-checks-one-sentence-at-a-time) and reuses unchanged results in memory. [The first fix arrives sooner on long passages, but the full check can take longer.](docs/correction-benchmark.md)
- **Apply-and-undo** (`Super+.` on Hyprland, `Ctrl+.` on macOS) — Applies Corrections in place, including across paragraphs in supported Chromium and Electron editors, briefly shows what changed, and lets one undo revert the batch. On Linux, Fix stops if it cannot locate the selected range in Chromium or Electron or if the move crosses [an inline text boundary](docs/linux-writes.md#chromium-paragraphs). The default 4 s undo window starts when the write finishes. Press the undo shortcut when its cue appears, while the original field still has focus. On Linux, the cue requires a compatible fcitx5 add-on. If gram catches `Esc` while it checks the text, it stops before the next write and still offers Undo for earlier changes. In tall Chromium and Electron editors on Linux, [gram can place the capsule near the caret](docs/chromium-electron.md#caret-placement-in-tall-editors).
- **Review** (`Super+Shift+.` on Hyprland, `Ctrl+Shift+.` on macOS) — Walks through proposed Corrections one step at a time while focus stays in your text field. You accept or skip [linked changes](docs/review.md#steps-and-dependent-corrections) together. Near the left edge, the card can extend to the right of a narrow field or caret. If gram catches `Esc` while it checks the text, it stops before showing the pending suggestion.
- **Rewrite** (`Super+Alt+.` on Hyprland, `Ctrl+,` on macOS) — Rewrites a selected passage in a chosen **Tone** (`Concise`, `Friendly`, or `Formal`) using a local model (`llama-server`) or, in development builds, your configured AI **Provider**.
- **Always-on** *(opt-in, off by default; **Quiet hints** in Settings → Writing)* — Watches the focused field and flags Corrections when you pause typing without changing text until you trigger gram. After a rate-limited Always-on check, gram skips checks for 30 seconds for the source that returned the rate limit (the Correction engine, or its Rewrite provider, model and endpoint). The capsule leaves when the app clears the field, focus moves away, or a re-check cannot confirm the count.
- **Text access for apps** — Finds supported Electron and Chromium app launchers. On Linux, [the first Fix after launch](docs/chromium-electron.md#first-fix-after-launch) can request the active window state when desktop accessibility is enabled. If gram cannot reach one of these apps, it points you to **Settings → Help & Troubleshooting** to enable or restore Text access. Setup skips launcher changes for known password managers, but [shared Electron settings can still apply](docs/chromium-electron.md#setup-finds-app-launchers). `gram reset` restores a launcher only if nothing changed it since gram wrote it; after an app update it [may ask you to remove two settings by hand](docs/chromium-electron.md#what-reset-does-with-a-launcher).
- **First-run onboarding** — Choose a local model or skip the download. Fix and undo a sample sentence before granting permissions. Practice uses built-in spelling and works offline. On Linux, **Try it** shows the shortcut test result in Settings. **Continue** opens the assistance choice, even if you closed Settings before reaching it. Preview **Only when asked** and **Quiet hints**, then see your configured Fix shortcut. Reopen onboarding from **Settings → Help & Troubleshooting → Run setup**.
- **Tray / menu bar icon** — Shows whether gram is active, muted or needs setup. Its menu opens Settings, turns **Quiet hints** on or off, mutes or unmutes sounds, and quits gram. On macOS, gram appears in the Dock and Cmd+Tab while Settings is open.
- **Privacy by default** — Gram skips password fields and apps on your **Blocklist**. Corrections preserve names, numbers, URLs, emails, recognized paths and shell literals, code, Markdown marks, embedded-object placeholders (`U+FFFC`), and words in your **Dictionary**.

If you press Fix again while gram checks the same text, the check continues.
If there’s nothing to fix, both requests get that result. A later press starts a new check.
During the Undo window, another press keeps the result and the original deadline.
You can undo all the changes with one press, even while gram checks whether the text still matches.
If you type, add a paragraph, change the selection or switch fields, press Fix to start a new check.
If that field loses focus, gram drops the request without reading the next field.

On Linux, gram refuses the first correction write if the editor's text, focus,
selection, or caret changed while it prepared the correction. When Fix changes
words on both sides of the caret, gram asks the editor to keep the caret in
the same place in the unchanged text. You can move the caret and still use gram's Undo.
[Linux write limits](docs/linux-writes.md#caret-and-selection-checks)

If you select part of a word, handle, link, email address or code span, Fix and Review leave the cut fragment alone. They can still correct other words in your selection.
Add an intentional spelling to your Personal Dictionary to keep it unchanged.

When focus leaves the active field, gram dismisses the Fix orb or the Review or Rewrite card and stops pending work.

Near the left edge of the screen, gram can hide the orb to make room for a Review or Rewrite card.

All three Rewrite tones ask the model to correct errors and keep your meaning and sentence order. Local Rewrite keeps your line breaks and blank lines.
The completed [Rewrite preview](docs/rewrite.md) keeps your quote style. In macOS web editors, gram tracks smart quotes as it types so one Undo can restore the original passage.

In the [Rewrite card](docs/rewrite.md), click Concise, Friendly or Formal to change the tone. Use Next page, Accept or Dismiss without leaving the editor. On macOS and Linux, the card also shows keyboard hints when gram can capture keys.

The three global shortcuts (Fix, Review and Rewrite) default to the keys shown above. Change or restore them in Settings → General. On macOS, restart gram after saving new shortcuts. When you switch keyboard layouts, gram releases shortcuts that conflict with reserved commands and restores them when available. On Linux, `gram reset` also removes your custom shortcuts after it asks. Custom shortcuts are written to the `[hotkeys]` table of `config.toml`. See [`docs/config.md`](docs/config.md#shortcuts-hotkeys).

The daemon applies Settings saves and hand edits through the same file watcher. If the file changes again before the daemon reads it, the newer valid settings take effect.

On Linux, open **Settings → Help & Troubleshooting** and scroll to **Try it** to test the desktop shortcut. Click the **Practice text box** and press your Fix shortcut. The sample uses offline spelling and the same guarded write and Undo as a desktop editor. With Text access enabled, the first press also works when accessibility is idle.

In **Settings → Writing**, use **Try it here** to check, fix and undo sample text on your computer. Your Fix shortcut works in that field and stays on this computer. Turn on **Live spelling** there to try one spelling suggestion after each word; nothing changes until you accept, and it affects only that field.

On Linux, turn on **Settings → Labs → Spelling in other apps** to see a suggestion such as **teh → the** near the caret. Keep typing or correct the word in your editor. The switch is off by default. It runs locally and leaves the [Quiet hints schedule and manual shortcuts](docs/config.md#spelling-in-other-apps-on-linux) alone.

New Blocklist defaults apply on upgrade. If you remove a built-in entry in **Settings → Privacy & Apps**, gram keeps that choice. [Blocklist upgrades](docs/config.md#blocklist-upgrades)

Choose [Cobalt, Graphite or Ember](docs/config.md#orb-and-pop-up-theme) in **Settings → Theme**. Your choice applies to Settings, onboarding, the orb and writing pop-ups. Cobalt is the default. Graphite shows waves while gram works. Ember has a pulsing crimson lens. Reduced motion keeps the orb still.

By default, Fix, Review and Quiet hints ask the [AI model](docs/rewrite.md#correction-requests) to check commonly confused words such as `their` and `they're`.

For offline typo fixes on Linux and macOS, turn on [Instant spelling-only Fix](docs/config.md#labs) in **Settings → Labs**. Fix uses built-in spelling without a model download. Review and Quiet hints still use the selected Correction engine.

In **Settings → Labs**, turn on [Peek before Fix](docs/review.md#peek-before-fix) to see all proposed changes before applying them. Press Fix again to apply them or keep typing to dismiss the preview.
[Pre-checked checklist](docs/review.md#peek-before-fix) opens that preview with a check box for each change.
[Click to revert](docs/review.md#click-to-revert) gives you seven seconds after Fix to undo individual changes or the whole batch. Both experiments are off by default.

In Labs, you can also [warm up the installed local model at startup or try speculative decoding](docs/config.md#labs). Both switches default to off.

Use **Search settings** in the sidebar to find a setting across all sections. For example, type `hotkey` to find **Shortcuts**. See [Settings keyboard navigation](docs/config.md#the-settings-window).

## Platform support

| Platform | Status | What works |
| --- | --- | --- |
| Linux x86-64, Wayland (Omarchy / Hyprland) | Supported | AT-SPI2 Text access, Chromium/Electron handling, fcitx5 key capture, D-Bus control, tray icon, PipeWire sounds |
| macOS 14+ on Apple Silicon | Build, test, and dev bundle | Finder launch, menu bar item, Accessibility setup, `gram doctor`, `gram report`, `gram reset`, global shortcuts, card keys, and [guarded Accessibility edits](docs/macos-writes.md). Local AI downloads the selected model and arm64 runtime after consent. See the [web editor checks](docs/chromium-electron.md#macos) for the current app matrix. [ADR 0006](docs/adr/0006-macos-platform-adapter.md) |

On macOS, native fields use direct Accessibility writes. In [web editors](docs/macos-writes.md#write-methods), gram sends one plain-text paste for Rewrite, its Undo, long replacements and edits across paragraphs. In multiline fields, an external Rewrite provider can change paragraph breaks. Gram restores the previous clipboard items if it still owns the clipboard. Clipboard managers can ignore the privacy markers. Short single-line Corrections use one key.

Gram can retry an ignored selection twice within 500 ms. At a paragraph start, gram selects backward from inside the paragraph. It checks the selected text before sending a key and confirms the exact text and caret afterward. It never resends a key.

The launcher keeps the blue orb. Settings and writing pop-ups use your chosen theme. The tray and macOS menu bar icon show a filled Pixel Orb when active, a hollow orb when sounds are muted, and an exclamation point beside the orb when gram needs setup.
If macOS menu bar startup times out, gram keeps running. Restart the daemon to try again.

## Quick Start

### Install a release bundle (Linux x86-64, no root)

Linux bundles include the `gram` binary, fcitx5 add-on, systemd user unit, launcher, icons and notices. Built-in spelling works immediately.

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

To use Fix in other apps, choose **Open Accessibility Settings** in **Set up gram** or **Help & Troubleshooting**. The button opens **System Settings → Privacy & Security**.

- On macOS 14–26, turn on gram in **Accessibility**. If gram is missing, add `gram.app` with **+**.
- On macOS 27 or later, the button can open **System & App Protection Override**. If prompted, click **Choose Apps**. Change **Ask First** to **Always** for each app where you want to use gram. **Override System Protections** gives gram control of all apps.

[Apple's guide](https://support.apple.com/en-us/149699) calls these options **At Any Time** and **Bypass System Protections**. Return to gram. If access stays off, quit and reopen gram.

The last step confirms your Fix shortcut and assistance choice. Choose **Done** or **Skip** to finish offline. You can try the sample again under **Help & Troubleshooting → Try a Fix** and download the [local model](docs/rewrite.md#local-provider) later in **Settings → Models**.

Use Return on a Rewrite or Review card only when the card shows the Return hint. Otherwise, use the buttons. In a chat app, Return can send the draft.

CI keeps the dev disk image on the runner. On your Mac, `scripts/mac-dev.sh --dmg` builds it without a model download. Practice can still fix spelling. For offline Fix in TextEdit, download a local model before disconnecting.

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
```

See [`docs/onboarding.md`](docs/onboarding.md) for full prerequisites (Arch/Omarchy and Ubuntu/Debian), model setup, isolated testing, and desktop safety rules.

## Common Commands

### CLI (`gram`)

| Command | Description |
| --- | --- |
| `gram daemon` | Run the background daemon. Linux uses session D-Bus and macOS uses a private socket. |
| `gram trigger fix` | Run Fix on the focused field and wait up to 35 seconds for the result. With Peek enabled, the first call returns the preview count. |
| `gram trigger review` | Trigger step-by-step **Review** on the focused field |
| `gram trigger rewrite` | Trigger **Rewrite** on the current selection |
| `gram settings` | Open the Settings window and start gram when needed. Its sections are General, Writing, Models, Theme, Personal Dictionary, Privacy & Apps, Labs, Help & Troubleshooting and Advanced ([details](docs/config.md#the-settings-window)). |
| `gram mute` | Toggle feedback sounds in `config.toml` |
| `gram setup [--yes]` | Run Linux setup, or open Settings → Help & Troubleshooting on macOS. Changes that need macOS permission still ask for it. |
| `gram doctor` | Check setup without making changes. On macOS, check Accessibility and the login item. |
| `gram report` | Review setup checks and recent filtered logs, then choose whether to open a pre-filled GitHub issue. |
| `gram reset [--purge] [--yes]` | Undo platform setup after confirmation. Linux uses `--purge` to remove local data. macOS includes local cleanup in every reset. The tester leaves saved credentials alone. |
| `gram build-info` | Print `local-only` (default) or `development` (built with `--no-default-features`). |
| `gram version` / `gram target` / `gram licenses` | Print version, build target triple, or third-party license notices |

On macOS, `gram setup` opens Settings → Help & Troubleshooting. Run the commands from the installed bundle, for example `/Applications/gram.app/Contents/MacOS/gram doctor`. Run `reset` before moving the app to the Trash. It stops gram and clears its login item, Accessibility grant, Keychain entries, settings, logs, caches, and downloaded assets.

### Development & CI

| Command | Description |
| --- | --- |
| `cargo fmt --all --check` | Check Rust formatting |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Lint all workspace targets |
| `DBUS_SESSION_BUS_ADDRESS="unix:path=/tmp/gram-nobus" XDG_RUNTIME_DIR="/tmp/gram-run" cargo test --workspace --locked` | Run workspace unit & integration tests isolated from your desktop D-Bus |
| `cargo test --workspace --locked` | Run workspace tests on macOS with OpenSSL 3 on `PATH` |
| `cargo test -p gram --example rewrite_eval --locked --offline` | Test [Rewrite evaluation](docs/rewrite-evaluation.md) with a fake provider and synthetic passages |
| `cargo deny --locked --all-features check` | Audit crate licenses, advisories, and bans |
| `scripts/build-release.sh --out target/release-bundle` | Package the Linux x86-64 release bundle |
| `scripts/mac-dev.sh [--dmg]` | Build and sign the macOS dev bundle. Optionally create an unsigned disk image. |
| `scripts/run-acceptance.sh` | Run scripted acceptance checks inside a headless private session. [Stage a local model](docs/onboarding.md#5-live--headless-desktop-checks) for desktop Corrections. The manual release checks are in [`docs/acceptance-checklist.md`](docs/acceptance-checklist.md). |

CI lints and tests the workspace on Ubuntu 24.04 and Apple Silicon `macos-15`.
Website-only changes run validation on Linux and skip the Mac build.
The `macos` job builds the dev app and unsigned disk image. It checks the
[notices and offline Practice](docs/correction-assets.md#macos-dev-bundle) on a signed app.

## Architecture Overview

`gram` pairs a Rust daemon with a Rune UI shell. Both targets build from one workspace, and the `gram` binary selects its host adapter at compile time. [Rune](https://github.com/anomalyco/rune) · [ADR 0001](docs/adr/0001-rust-daemon-with-rune-shell.md) · [ADR 0006](docs/adr/0006-macos-platform-adapter.md)

```
crates/
├── gram/           # CLI and daemon (src/bin/gram), cfg-selected host seam (src/host), config watcher, providers (local llama-server, OpenAI, Anthropic, OpenCode), setup & report
├── gram-core/      # Platform-free state machine, CorrectionPipeline, Protected text guards, Review/Rewrite/Always-on logic, PlatformAdapter trait
├── gram-linux/     # Linux PlatformAdapter: AT-SPI2 Text access, Chromium/Electron support, dynamic app launcher setup, Hyprland geometry and surface anchors, fcitx5 D-Bus bridge, keyring, setup
├── gram-macos/     # macOS PlatformAdapter: app identity, guarded Accessibility edits, geometry/work areas, AXObserver focus watch, card keys and Undo, secrets, login items
├── gram-shell/     # Rune field-edge surfaces (status orb, Review/Rewrite/change cards), Settings window, and first-run model choice and Practice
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
  - [0002 — Guarded taggers for Corrections](docs/adr/0002-guarded-taggers-for-corrections.md) (superseded)
  - [0003 — Apache-2.0 license](docs/adr/0003-apache-2-licence.md)
  - [0004 — Seamless, reversible platform setup](docs/adr/0004-seamless-reversible-platform-setup.md)
  - [0005 — Optional diff-guarded LLM tiers for Corrections](docs/adr/0005-optional-diff-guarded-llm-corrections.md)
  - [0006 — macOS platform adapter](docs/adr/0006-macos-platform-adapter.md)
  - [0007 — Private desktop sessions for QA](docs/adr/0007-private-desktop-qa.md)
  - [0008 — Language-independent Correction pipeline](docs/adr/0008-language-independent-corrections.md)
  - [0009 — Licensing review for public distribution of Proofbird](docs/adr/0009-proofbird-distribution.md) (superseded)
  - [0010 — Published licenses for Proofbird and Harper](docs/adr/0010-published-correction-licenses.md) (Harper terms remain in force)
  - [0011 — Default to Local AI for Corrections](docs/adr/0011-local-ai-default.md)
  - [0012 — Remove the bundled Proofbird engine](docs/adr/0012-remove-proofbird.md)
  - [0013 — Write across paragraphs in macOS web editors](docs/adr/0013-macos-web-paragraphs.md)
  - [0014 — Keep Accessibility calls off the macOS key tap](docs/adr/0014-macos-card-key-capture.md)
  - [0015 — Paste a web Rewrite in one edit on macOS](docs/adr/0015-macos-atomic-web-paste.md)
- **Subsystem guides:** [`docs/config.md`](docs/config.md) · [`docs/linux-writes.md`](docs/linux-writes.md) · [`docs/macos-writes.md`](docs/macos-writes.md) · [`docs/chromium-electron.md`](docs/chromium-electron.md) · [`docs/addon-dbus.md`](docs/addon-dbus.md) · [`docs/review.md`](docs/review.md) · [`docs/rewrite.md`](docs/rewrite.md) · [`docs/correction-assets.md`](docs/correction-assets.md) · [`docs/updates.md`](docs/updates.md) · [`docs/acceptance-checklist.md`](docs/acceptance-checklist.md)

## License

Licensed under the [Apache License, Version 2.0](LICENSE). Third-party attributions live in [`NOTICE`](NOTICE).

Gram relies on the [published Apache-2.0 terms](docs/adr/0010-published-correction-licenses.md) for Harper packages, including embedded assets. See the [release checks](docs/correction-assets.md#release-checks).
