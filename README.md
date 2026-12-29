# gram

gram is a free desktop writing assistant for English on Linux and macOS. Local AI runs on your computer by default. Fix spelling, grammar and punctuation in the field where you type, or rewrite a passage.

## Documentation

| Start here | Guides |
| --- | --- |
| Users and configuration | [Settings and shortcuts](docs/config.md) · [Fix and Review](docs/review.md) · [Rewrite and models](docs/rewrite.md) · [Updates](docs/updates.md) |
| New human contributors | [Contributor handbook](docs/human-onboarding/README.md) with four levels, diagrams and a field guide |
| Developers and coding agents | [Project rules](AGENTS.md) · [Build, test and desktop safety](docs/onboarding.md) · [Architecture](docs/architecture.md) · [Glossary](GLOSSARY.md) · [Decision records](docs/adr/) |

Agents, skip the handbook and its diagrams at startup. Open a section only when you need it.

## What it does

| Action | Hyprland | macOS | Result |
| --- | --- | --- | --- |
| Fix | `Super+.` | `Ctrl+.` | Apply Corrections to the selection or field. One Undo restores the batch. |
| [Review](docs/review.md) | `Super+Shift+.` | `Ctrl+Shift+.` | Accept or skip each step while the editor keeps focus. |
| [Rewrite](docs/rewrite.md) | `Super+Alt+.` | `Ctrl+,` | Preview a passage in a Concise, Friendly or Formal tone before replacing it. |

Change [shortcuts](docs/config.md#shortcuts-hotkeys) in Settings → General. To undo Fix, press `Ctrl+Z` on Linux or `Cmd+Z` on macOS while the cue appears. Keep the original field in focus.

- Quiet hints in Settings → Writing shows a count when you pause. By default, gram waits for your shortcut.
- [Theme](docs/config.md#orb-and-pop-up-theme) changes Settings, the orb and pop-ups together.
- [Labs](docs/config.md#labs) lets you preview a batch, undo one change or use offline spelling without a download.

gram skips password fields and apps on your [Blocklist](docs/config.md#blocklist-upgrades). Corrections leave [Protected text](GLOSSARY.md#protected-text) and your Dictionary words alone. Read a Rewrite before accepting it. It can change any part of the passage.

## Platform support

| Platform | Status |
| --- | --- |
| [Linux](https://github.com/v3rse/gram/milestone/1) | Linux x86-64 on Wayland, targeting Omarchy and Hyprland. Uses [AT-SPI](docs/linux-writes.md), [fcitx5](docs/addon-dbus.md), D-Bus, the tray and PipeWire. [Broader desktop support](https://github.com/v3rse/gram/milestone/2) is planned. |
| [macOS](https://github.com/v3rse/gram/milestone/3) | Development bundle for Apple Silicon on macOS 14 or later. Uses Accessibility and the menu bar. See [guarded edits and clipboard limits](docs/macos-writes.md) and [tested web editors](docs/chromium-electron.md#macos). |

## Quick Start

During setup, choose [Fast, Balanced or Accurate](docs/rewrite.md#local-provider) and select Download model, or skip it to try spelling offline. You can download later in Settings → Models. Only [development builds](docs/onboarding.md#tester-builds) can use other providers.

### Linux x86-64

From the repository root, install a [locally built bundle](docs/onboarding.md#build-a-linux-release-bundle) without root access. Keep the matching `.sha256` file beside it.

```sh
version=$(target/release/gram version)
GRAM_BUNDLE="target/release-bundle/gram-$version-x86_64-unknown-linux-gnu.tar.gz" sh scripts/install.sh
gram setup
```

Setup asks before changing shortcuts, Text access or fcitx5. For [Chromium and Electron](docs/chromium-electron.md#setup-finds-app-launchers), review the app launchers in Help & Troubleshooting. Shared Electron settings can also affect password managers.

To update or finish an interrupted switch, [run the installer again](docs/updates.md#installing-over-a-running-gram). Switching builds restarts gram and can interrupt input.

If you installed [gram-writing-bin](packaging/arch/PKGBUILD) through pacman, start the user service first.

```sh
systemctl --user enable --now gram.service
gram setup
```

After a pacman upgrade, restart `gram.service` and `omarchy-fcitx5.service`. Run `gram reset` before removing the package with `pacman -R`.

### First Fix on macOS

Use the [signed development bundle](docs/onboarding.md#macos-dev-bundle-and-signing). Copy `gram.app` to Applications and open it in Finder. In **Practice**, edit the sample and press the Fix shortcut shown in the box. You can also choose **Fix** or press Return. gram shows the changes it made. Choose **Undo** or press Cmd+Z to restore your text. Practice works offline before you grant access.

To use Fix in other apps, choose **Open Accessibility Settings** in **Set up gram** or **Help & Troubleshooting**. The button opens **System Settings → Privacy & Security**.

- On macOS 14–26, turn on gram in **Accessibility**. If gram is missing, add `gram.app` with **+**.
- On macOS 27 or later, the button can open **System & App Protection Override**. If prompted, click **Choose Apps**. Change **Ask First** to **Always** for each app where you want to use gram. **Override System Protections** gives gram control of all apps.

[Apple's guide](https://support.apple.com/en-us/149699) calls these options **At Any Time** and **Bypass System Protections**. Return to gram. If access stays off, quit and reopen gram.

The last step confirms your Fix shortcut and assistance choice. Choose **Done** or **Skip** to finish offline. You can try the sample again under **Help & Troubleshooting → Try a Fix** and download the [local model](docs/rewrite.md#local-provider) later in **Settings → Models**.

Use Return on a Rewrite or Review card only when the card shows the Return hint. Otherwise, use the buttons. In a chat app, Return can send the draft.

For offline Fix in TextEdit, download a local model before disconnecting.

### Build from source

Install the [prerequisites](docs/onboarding.md#2-prerequisites) for your platform. `rustup` uses the [pinned Rust toolchain](rust-toolchain.toml).

```sh
git clone https://github.com/v3rse/gram.git
cd gram
cargo build --workspace --locked
```

On Linux, also [build the fcitx5 add-on](docs/onboarding.md#build-the-fcitx5-c-add-on). On macOS, [build and sign the app](docs/onboarding.md#macos-dev-bundle-and-signing). See [build, lint and test](docs/onboarding.md#4-build-lint-and-test) for isolated tests and CI.

## Common Commands

| Command | Description |
| --- | --- |
| `gram daemon` | Run the background daemon. Linux uses session D-Bus and macOS uses a private socket. |
| `gram trigger fix` | Run Fix on the focused field and wait up to 35 seconds for the result. With Peek enabled, the first call returns the preview count. |
| `gram trigger review` | Start step-by-step Review in the focused field. |
| `gram trigger rewrite` | Preview a Rewrite of the current selection. |
| `gram settings` | Open [Settings](docs/config.md#the-settings-window) and start gram if needed. |
| `gram mute` | Toggle feedback sounds in `config.toml`. |
| `gram setup [--yes]` | Run Linux setup, or open Settings → Help & Troubleshooting on macOS. Changes that need macOS permission still ask for it. |
| `gram doctor` | Check setup without making changes. On macOS, check Accessibility and the login item. |
| `gram report` | Review setup checks and recent filtered logs, then choose whether to open a pre-filled GitHub issue. |
| `gram reset [--purge] [--yes]` | Undo platform setup after confirmation. Linux uses `--purge` to remove local data. macOS includes local cleanup in every reset. The tester leaves saved credentials alone. |
| `gram build-info` | Print `local-only` (default) or `development` (built with `--no-default-features`). |
| `gram verify-signature <message> <signature>` | Verify a file with the release key in this build. |
| `gram version` / `gram target` / `gram licenses` | Print version, build target triple, or third-party license notices. |

On macOS, run commands from the installed bundle, for example `/Applications/gram.app/Contents/MacOS/gram doctor`. Before moving the app to the Trash, run [reset](docs/architecture.md#macos). It removes local data, the login item and the Accessibility grant. Only a development build also clears provider credentials.

## License

Licensed under the [Apache License, Version 2.0](LICENSE). Third-party attributions live in [`NOTICE`](NOTICE).

Gram relies on the [published Apache-2.0 terms](docs/adr/0010-published-correction-licenses.md) for Harper packages, including embedded assets. See the [release checks](docs/correction-assets.md#release-checks).
