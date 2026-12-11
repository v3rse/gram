# macOS uses a second platform adapter

- Status: accepted (2026-12-06)
- Tracking: [#32](https://github.com/v3rse/gram/issues/32)
- Related decisions: [ADR 0001](0001-rust-daemon-with-rune-shell.md) and [ADR 0004](0004-seamless-reversible-platform-setup.md)

## Decision

Build one `gram` executable per target from the same Rust workspace. Share the product flows in `gram-core` and the Rune surfaces and Settings window in `gram-shell`. Select the host module and the `PlatformAdapter` at compile time. Put the macOS adapter in the offline `gram-macos` crate.

Target macOS 14 and later on Apple Silicon. The first implementation adds an adapter stub and CI on the arm64 `macos-15` runner. The stub returns `Unsupported` for native operations. The developer binary can print the version and license notices and verify signatures. Desktop commands fail before starting the shell or accessing user data.

Shared code stays free of `cfg` forks. Everything that differs per desktop lives in the `host` module, where each file has a portable part and a part selected by `cfg` with the same items on both targets. The daemon reaches the desktop only through `host::desktop` (the control connection, key labels, the Setup page and the add-on check) and the other `host` modules (sounds, child processes, shortcuts, paths and the tray). Linux-only library modules (Omarchy Setup, `gram report` and `gram reset`) are compiled out on macOS and are called only from the Linux host.

The host module resolves the config path under `~/.config/gram`, persistent data under `~/Library/Application Support/gram`, and logs under `~/Library/Logs/gram`. It takes the macOS runtime base from an absolute `$TMPDIR`. The control handler receives typed requests independently of the transport. Linux uses the existing `org.gram.Gram` D-Bus service.

## Planned native work

The macOS daemon will serve control requests over a mode-`0600` Unix socket in a private user directory. The full path must fit the macOS Unix socket address limit. A portable config watcher will handle atomic saves. Native sound playback, `llama-server` supervision, and target-specific asset pins complete the supporting work.

Use the Accessibility API for Text access, a scoped event tap for key capture, and Keychain for secrets. Use Rune's Carbon shortcuts and nonactivating panels. Keep Accessibility activation scoped to the app that needs it.

Keep the password-field, Protected text, and Blocklist guards. Fail closed on secure input. If an editor refuses an Accessibility write, the fallback may send bounded Unicode keystrokes after validating the focus and edit. Skip replacements containing a newline or Return. Keep the clipboard out of every write path.

## Alternatives considered

- A Swift app around the Rust core would duplicate the UI and application lifecycle.
- Intel and universal builds would add a second build and test target before verified runtime assets are available for it.
- Global `AXEnhancedUserInterface` would change accessibility behavior outside the app that needs Text access.
