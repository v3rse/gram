# gram documentation

For installation and your first Fix, start with [Quick Start](../README.md#quick-start).

| Reader | Start here |
| --- | --- |
| Users and configuration | [Settings and shortcuts](config.md) · [Fix and Review](review.md) · [Rewrite and models](rewrite.md) · [Updates](updates.md) · [Command line](#command-line) |
| New human contributors | [Four-level handbook](handbook/README.md) with diagrams, exercises and a field guide |
| Developers and coding agents | [Project rules](../AGENTS.md) · [Build, test and desktop safety](development.md) · [Architecture](architecture.md) · [Glossary](../GLOSSARY.md) · [Decision records](adr/) |

Agents, skip the handbook and its diagrams at startup. Use the [task map](development.md#1-read-first-5-minutes). Open only the relevant handbook section when you need a playbook or a trap lookup.

## Writing in another app

Choose [Fast, Balanced or Accurate](rewrite.md#local-provider) for Local AI. Only [development builds](development.md#tester-builds) can connect to other providers. [Theme](config.md#orb-and-pop-up-theme) changes Settings and writing pop-ups. [Labs](config.md#labs) includes batch previews, individual undo and offline spelling.

| Action | Hyprland | macOS | Result |
| --- | --- | --- | --- |
| Fix | `Super+.` | `Ctrl+.` | Apply Corrections to the selection or field. One Undo restores the batch. |
| [Review](review.md) | `Super+Shift+.` | `Ctrl+Shift+.` | Accept or skip each step while the editor keeps focus. |
| [Rewrite](rewrite.md) | `Super+Alt+.` | `Ctrl+,` | Preview a passage in a Concise, Friendly or Formal tone before replacing it. |

Change [shortcuts](config.md#shortcuts-hotkeys) in Settings → General. To undo Fix, press `Ctrl+Z` on Linux or `Cmd+Z` on macOS while the cue appears. Keep the original field in focus.

gram skips password fields and apps on your [Blocklist](config.md#blocklist-upgrades). Corrections leave [Protected text](../GLOSSARY.md#protected-text) and your Dictionary words alone. Read a Rewrite before accepting it. It can change any part of the passage.

To report a bug, an app compatibility issue or an idea, choose [Send Feedback](config.md#send-feedback) in Help & Troubleshooting or the tray menu.
On macOS, use the menu bar. Preview the report or turn off the diagnostic summary before you send it.

## Platform guides

| Task | Guide |
| --- | --- |
| Set up a Linux editor | [Text access and write limits](linux-writes.md) · [Chromium and Electron launchers](chromium-electron.md#setup-finds-app-launchers) · [fcitx5 add-on](addon-dbus.md) |
| Use gram on a Mac | [Accessibility settings](#first-fix-on-macos) · [Web editors](chromium-electron.md#macos) · [Guarded writes and clipboard limits](macos-writes.md) |
| Verify a desktop build | [Feature map and evidence](verification.md) · [Operator guide](agents/gram-verify/SKILL.md) |
| Change a subsystem | [Subsystem reading map](development.md#7-subsystem-reading-map) · [Decision index](architecture.md#architectural-decisions-adrs) |

Track platform work in the [Linux](https://github.com/v3rse/gram/milestone/1), [macOS](https://github.com/v3rse/gram/milestone/3) and [broader desktop support](https://github.com/v3rse/gram/milestone/2) milestones.

### Linux setup and upgrades

The [Linux bundle](development.md#build-a-linux-release-bundle) includes the executable, fcitx5 add-on, systemd user unit, launcher, icons and notices. No root access is needed. Keep the matching `.sha256` beside the archive.

[Reliability stats](config.md#reliability-stats) are optional on both platforms. Linux `gram setup --yes` skips the sharing question and never opts you in.

Setup asks before changing shortcuts, Text access or fcitx5. For [Chromium and Electron](chromium-electron.md#setup-finds-app-launchers), review the app launchers in Help & Troubleshooting. Shared Electron settings can also affect password managers.

To update or finish an interrupted switch, [run the installer again](updates.md#installing-over-a-running-gram). Switching builds restarts gram and can interrupt input.

If you installed [gram-writing-bin](../packaging/arch/PKGBUILD) through pacman, start the user service first.

```sh
systemctl --user enable --now gram.service
gram setup
```

After a pacman upgrade, restart `gram.service` and `omarchy-fcitx5.service`. Run `gram reset` before removing the package with `pacman -R`.

### First Fix on macOS

In Practice, edit the sample and press the Fix shortcut shown in the box. You can also choose Fix or press Return. Choose Undo or press Cmd+Z to restore your text. Practice works offline before you grant access.

To use Fix in other apps, choose **Open Accessibility Settings** in **Set up gram** or **Help & Troubleshooting**. The button opens **System Settings → Privacy & Security**.

- On macOS 14–26, turn on gram in **Accessibility**. If gram is missing, add `gram.app` with **+**.
- On macOS 27 or later, the button can open **System & App Protection Override**. If prompted, click **Choose Apps**. Change **Ask First** to **Always** for each app where you want to use gram. **Override System Protections** gives gram control of all apps.

[Apple's guide](https://support.apple.com/en-us/149699) calls these options **At Any Time** and **Bypass System Protections**. Return to gram. If access stays off, quit and reopen gram.

The last step shows your Fix shortcut and assistance choice. Choose Done or Skip to finish offline. Try the sample again under Help & Troubleshooting → Try a Fix. You can download the model later in Settings → Models.

Use Return on a Rewrite or Review card only when the card shows the Return hint. Otherwise, use the buttons. In a chat app, Return can send the draft.

For offline Fix in TextEdit, download a local model before disconnecting.

## Command line

| Command | Description |
| --- | --- |
| `gram daemon` | Run the background daemon. Linux uses session D-Bus and macOS uses a private socket. |
| `gram trigger fix` | Run Fix on the focused field and wait up to 35 seconds for the result. With Peek enabled, the first call returns the preview count. |
| `gram trigger review` | Start step-by-step Review in the focused field. |
| `gram trigger rewrite` | Preview a Rewrite of the current selection. |
| `gram settings` | Open [Settings](config.md#the-settings-window) and start gram if needed. |
| `gram mute` | Toggle feedback sounds in `config.toml`. |
| `gram setup [--yes]` | Run Linux setup, or open Settings → Help & Troubleshooting on macOS. Changes that need macOS permission still ask for it. |
| `gram doctor` | Check setup without making changes. On macOS, check Accessibility and the login item. |
| `gram report` | Review setup checks and recent filtered logs, then choose whether to open a pre-filled GitHub issue. |
| `gram reset [--purge] [--yes]` | Undo platform setup after confirmation. Linux uses `--purge` to remove local data. macOS includes local cleanup in every reset. The tester leaves saved credentials alone. |
| `gram build-info` | Print `local-only` (default) or `development` (built with `--no-default-features`). |
| `gram verify-signature <message> <signature>` | Verify a file with the release key in this build. |
| `gram version` / `gram target` / `gram licenses` | Print version, build target triple, or third-party license notices. |

On macOS, run commands from the installed bundle, for example `/Applications/gram.app/Contents/MacOS/gram doctor`. Before moving the app to the Trash, run [reset](architecture.md#macos). It removes local data, the login item and the Accessibility grant. Only a development build also clears provider credentials.

## Third-party software

gram relies on the [published Apache-2.0 terms](adr/0010-published-correction-licenses.md) for Harper packages, including embedded assets. See the [release checks](correction-assets.md#release-checks).
