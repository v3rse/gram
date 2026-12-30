# gram

gram is a free desktop writing assistant for English. It works in the field where you type and runs AI on your computer by default.

- Fix corrects spelling, grammar and punctuation. One Undo restores the batch.
- Review lets you accept or skip each change.
- Rewrite previews a selection in a concise, friendly or formal tone.
- Quiet hints can show a count when you pause. Your text stays unchanged until you act.

gram skips password fields and apps on your Blocklist. Use Settings to choose a model, change the theme or try offline spelling in Labs.

gram supports Linux x86-64 on Wayland with Omarchy and Hyprland. The macOS development bundle runs on Apple Silicon with macOS 14 or later.

## Quick Start

Setup offers [anonymous reliability stats](docs/config.md#reliability-stats) for beta testers. Sharing starts off. You can change it in Settings → Privacy & Apps.

### Linux

From the repository root, install a [locally built bundle](docs/development.md#build-a-linux-release-bundle) and run setup.

```sh
version=$(target/release/gram version)
GRAM_BUNDLE="target/release-bundle/gram-$version-x86_64-unknown-linux-gnu.tar.gz" sh scripts/install.sh
gram setup
```

### macOS

Copy the signed `gram.app` to Applications and open it in Finder. Try Fix and Undo in Practice before [granting access to other apps](docs/README.md#first-fix-on-macos).

### First Fix

1. Choose Download model during setup. You can skip the download to practice spelling offline.
2. With the model installed, type `We was waiting.` in a supported editor.
3. Press `Super+.` on Hyprland or `Ctrl+.` on macOS. Look for `We were waiting.`
4. While the Undo cue appears, press `Ctrl+Z` on Linux or `Cmd+Z` on macOS.

### Build from source

Install the [prerequisites](docs/development.md#2-prerequisites), then build the Rust workspace.

```sh
git clone https://github.com/v3rse/gram.git
cd gram
cargo build --workspace --locked
```

Finish with the [Linux add-on](docs/development.md#build-the-fcitx5-c-add-on) or the [signed Mac app](docs/development.md#macos-dev-bundle-and-signing).

## Documentation

[User guides and commands](docs/README.md) · [Contributor handbook](docs/handbook/README.md) · [Development guide](docs/development.md)

## License

[Apache License 2.0](LICENSE) · [Third-party notices](NOTICE)
