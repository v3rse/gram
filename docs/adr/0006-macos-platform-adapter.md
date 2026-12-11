# macOS uses a second platform adapter

- Status: accepted (2026-12-06)
- Tracking: [#32](https://github.com/v3rse/gram/issues/32)
- Related decisions: [ADR 0001](0001-rust-daemon-with-rune-shell.md) and [ADR 0004](0004-seamless-reversible-platform-setup.md)

## Decision

Build one `gram` executable per target from the same Rust workspace. Share the product flows in `gram-core` and the Rune surfaces and Settings window in `gram-shell`. Select the host module and the `PlatformAdapter` at compile time. Put the macOS adapter in the offline `gram-macos` crate.

Target macOS 14 and later on Apple Silicon. `gram-macos` builds and tests on the arm64 `macos-15` runner and implements app identity (`NSWorkspace`), focus and secure-field detection (`IsSecureEventInputEnabled`, `AXSecureTextField` role/subrole and `AXParent` ancestry), UTF-16 offset conversion, Accessibility text read (`AXValue`/`AXSelectedTextRange`), guarded text replace (`AXSelectedTextRange`/`AXSelectedText` with `AXValue` fallback; see [`docs/macos-writes.md`](../macos-writes.md)), Keychain/file secrets, and `SMAppService.mainApp` login items. Operations whose native pieces are still pending (geometry, watch, setup) return `Unsupported`. The developer binary can print the version and license notices and verify signatures. A command that needs a missing native piece (`daemon`, `setup`, `doctor`, `report`, `reset`, `install-correction-assets`) fails before starting the shell or accessing user data. `trigger`, `settings` and `mute` talk to the control socket; with no daemon, `mute` edits `config.toml`.

Shared code stays free of `cfg` forks. Everything that differs per desktop lives in the `host` module, where each file has a portable part and a part selected by `cfg` with the same items on both targets. The daemon reaches the desktop only through `host::desktop` (the control connection, key labels, the Setup page and the add-on check) and the other `host` modules (sounds, child processes, shortcuts, paths and the tray). Linux-only library modules (Omarchy Setup, `gram report` and `gram reset`) are compiled out on macOS and are called only from the Linux host.

The host module resolves the config path under `~/.config/gram`, persistent data under `~/Library/Application Support/gram`, and logs under `~/Library/Logs/gram`. It takes the macOS runtime base for the `llama-server` socket from an absolute `$TMPDIR`. The control handler receives typed requests independently of the transport. Linux uses the existing `org.gram.Gram` D-Bus service.

## Control socket

The macOS daemon serves control requests on a Unix socket at `~/Library/Application Support/gram/run/control.sock`.

- The `run` folder has mode `0700` and the socket mode `0600`. The daemon refuses a folder that is a symlink or belongs to another user.
- The folder does not come from `$TMPDIR`, which can differ between the login item and a terminal. The per-user folder from `confstr(_CS_DARWIN_USER_TEMP_DIR)` was the other choice; macOS cleans old files out of it, which could remove the socket of a long-running daemon.
- The full path must be shorter than 104 bytes, the size of a macOS socket address. A longer home folder path makes the daemon fail with a message.
- A lock on `control.lock` in the same folder lets only one daemon listen. The next daemon replaces a socket that a crash left behind.
- A request is one command word and a newline. The reply is the JSON pair `[done, message]`. The socket carries the same commands as the D-Bus interface.
- A missing socket (`ENOENT`) or one with no listener (`ECONNREFUSED`) means no daemon. Any other failure means the daemon might have handled the request.

## Native shortcuts and Undo

Use the pinned Rune revision's Carbon backend for global Fix, Review and Rewrite shortcuts. Rune registers them on the app thread and releases them when that loop exits. Carbon registration needs neither Accessibility nor Input Monitoring.

Use an active `CGEventTap` for the process that owns the edited field. The tap subscribes to key-down events for the Undo lease. It can suppress one fresh `Cmd+Z` when the field still has focus and core can receive the Undo. It passes through other events and ends when focus loss is observed, the deadline arrives, the stream drops or macOS disables the tap. It never logs key events. If access fails, the app keeps its Undo key. See [the manual Mac checks](../onboarding.md#live-macos-shortcut-and-undo-checks).

## Planned native work

Native sound playback and target-specific asset pins complete the supporting work.

Keep Accessibility activation scoped to the app that needs it. Use Rune's nonactivating panels so the edited app keeps focus.

Keep the password-field, Protected text, and Blocklist guards. Fail closed on secure input. If an editor refuses an Accessibility write, the fallback may send bounded Unicode keystrokes after validating the focus and edit. Skip replacements containing a newline or Return. Keep the clipboard out of every write path.

## Alternatives considered

- A Swift app around the Rust core would duplicate the UI and application lifecycle.
- Intel and universal builds would add a second build and test target before verified runtime assets are available for it.
- Global `AXEnhancedUserInterface` would change accessibility behavior outside the app that needs Text access.
