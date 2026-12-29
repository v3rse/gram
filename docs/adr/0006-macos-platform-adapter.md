# macOS uses a second platform adapter

- Status: accepted (2026-12-06)
- Tracking: [#32](https://github.com/v3rse/gram/issues/32)
- Related decisions: [ADR 0001](0001-rust-daemon-with-rune-shell.md) and [ADR 0004](0004-seamless-reversible-platform-setup.md)

## Decision

Build one `gram` executable per target from the same Rust workspace. Share the product flows in `gram-core` and the Rune surfaces and Settings window in `gram-shell`. Select the host module and the `PlatformAdapter` at compile time. Put the macOS adapter in the offline `gram-macos` crate.

Target macOS 14 and later on Apple Silicon. `gram-macos` builds and tests on the arm64 `macos-15` runner and implements app identity (`NSWorkspace`), focus and secure-field detection (`IsSecureEventInputEnabled`, `AXSecureTextField` role/subrole and `AXParent` ancestry), UTF-16 offset conversion, Accessibility text read (`AXValue`/`AXSelectedTextRange`), guarded text replace (`AXSelectedTextRange`/`AXSelectedText` with a verified keyboard fallback in supported web editors and `AXValue` fallback in other controls. See [`docs/macos-writes.md`](../macos-writes.md)), field geometry and the notice anchor, the focus watch (see [Geometry and focus watch](#geometry-and-focus-watch)), global shortcuts, card keys and the Undo key (see [Native shortcuts and Undo](#native-shortcuts-and-undo)), Keychain/file secrets, and `SMAppService.mainApp` login items. The signed app opens Setup on launch. The adapter checks Accessibility, opens System Settings after a user action, and clears gram's grant during reset. `gram daemon` runs on macOS (verified by the `macos-15` CI smoke test `macos_daemon`), serves control requests over the private Unix socket, and starts on demand from `gram settings`. The daemon shows the menu bar item through `host::tray` and `gram-macos::status_item`. On `SIGTERM`, `SIGINT`, or **Quit gram**, it removes the item, releases its socket, and stops its supervised children before Rune exits. The developer binary can print the version and license notices and verify signatures. The macOS host implements `setup`, `doctor`, `report` and `reset`. The dev bundler installs Correction assets before signing. `trigger`, `settings` and `mute` talk to the control socket; with no daemon, `mute` edits `config.toml` and `settings` launches `gram daemon`.

Shared code stays free of `cfg` forks. Everything that differs per desktop lives in the `host` module, where each file has a portable part and a part selected by `cfg` with the same items on both targets. The daemon reaches the desktop only through `host::desktop` (the control connection, key labels, the Setup page and the add-on check) and the other `host` modules (sounds, child processes, shortcuts, paths and the tray). Omarchy setup and reset compile only on Linux. Both hosts share the report filter and preview.

The host module resolves the config path under `~/.config/gram`, persistent data under `~/Library/Application Support/gram`, and logs under `~/Library/Logs/gram`. It puts the local Rewrite socket under the app's private run directory, so reset can remove it with the rest of the app data. The control handler receives typed requests independently of the transport. Linux uses the existing `org.gram.Gram` D-Bus service.

## Control socket

The macOS daemon serves control requests on a Unix socket at `~/Library/Application Support/gram/run/control.sock`.

- The `run` folder has mode `0700` and the socket mode `0600`. The daemon refuses a folder that is a symlink or belongs to another user.
- The folder does not come from `$TMPDIR`, which can differ between the login item and a terminal. The per-user folder from `confstr(_CS_DARWIN_USER_TEMP_DIR)` was the other choice; macOS cleans old files out of it, which could remove the socket of a long-running daemon.
- The full path must be shorter than 104 bytes, the size of a macOS socket address. A longer home folder path makes the daemon fail with a message.
- A lock on `control.lock` in the same folder lets only one daemon listen. The next daemon replaces a socket that a crash left behind.
- A request is one command word and a newline. The reply is the JSON pair `[done, message]`. The socket also carries Setup, doctor and quit requests for the macOS host.
- A missing socket (`ENOENT`) or one with no listener (`ECONNREFUSED`) means no daemon. Any other failure means the daemon might have handled the request.

## Settings and app activation

The bundle keeps `LSUIElement = true`. Rune starts the daemon with the
`Accessory` policy. When Rune creates the Settings window, `gram-shell`
switches to `Regular` so gram appears in the Dock and Cmd+Tab.

On the main thread, the shell uses Rune's window number to raise only
Settings. Each open request restores the window if needed, requests
activation with `NSApplication.activate()` and makes Settings the key window.
On macOS 14 and later, activation is cooperative. If gram is still inactive,
`orderFrontRegardless()` brings Settings forward while activation is pending.

Switching apps leaves gram in the Dock. Closing Settings restores `Accessory`
and leaves the menu bar item running. The shell ignores ready and close
callbacks from an earlier window. Writing pop-ups remain nonactivating panels.

The Mac adapter excludes gram's process ID before it looks up the focused
field through Accessibility, regardless of activation policy. Practice handles
its Fix shortcut inside Settings.

## Geometry and focus watch

- gram's coordinates are global points with the origin at the top left of the primary screen. Accessibility (`AXPosition`, `AXSize`, `AXBoundsForRange`) and Core Graphics already use them. `NSScreen` frames and `visibleFrame` work areas are bottom-up, so they go through `ScreenRect::from_appkit` in `gram-core`, which `gram-shell` also uses. Points do not depend on a display's backing scale.
- `NSScreen` is AppKit and belongs to the main thread. Off it, the adapter asks the main dispatch queue and waits at most 250 ms, then uses the last screen list it saw, then Core Graphics frames (which lack the menu bar and the Dock). A blocked main thread therefore slows a lookup but never deadlocks it.
- `notice_anchor` reads the front window from the window server (`CGWindowListCopyWindowInfo`, bounds and owner only) instead of Accessibility, so a notice shown for a Blocklisted app makes no Accessibility call to it.
- The watch keeps one `AXObserver`, on the frontmost app, on one thread with its own run loop, shared by every watch stream. The thread finds app switches by asking `NSWorkspace` between short run-loop slices. Registering the observer and seeding the focused element are Accessibility calls to the frontmost app, including a Blocklisted one; they read no text. Each observer has a generation, so notifications from an old app are dropped, and `Text` comes only from the focused element.

## Native shortcuts and Undo

Use the pinned Rune revision's Carbon backend for global Fix, Review and Rewrite shortcuts. Rune registers them on the app thread and releases them when that loop exits. Carbon registration needs neither Accessibility nor Input Monitoring.

Use an active `CGEventTap` for the process that owns the focused field.
While a card is open, catch only the keys Core requests from Tab, Return,
Shift+Return and Esc. During a check, Core can request Esc alone.
After a write, a separate tap can catch one fresh Cmd+Z in the current layout.
Leave other keys, modified shortcuts and repeats with the editor.

[ADR 0014](0014-macos-card-key-capture.md) supersedes the original per-key
Accessibility check and timeout rule. Verify focus before installation and
on a separate worker. Deliver the action to Core before suppressing the key.
Never log key events. Stop on focus loss, stream drop, deadline, user disable
or a failed timeout recovery. If capture fails, keep the card
controls clickable. Review can use registered shortcuts instead. Keep the
editor's Undo key available if the Undo tap fails.
See [the manual Mac checks](../onboarding.md#live-macos-shortcut-and-undo-checks).

## Planned native work

Native sound playback and target-specific asset pins complete the supporting work.

Keep Accessibility activation scoped to the app that needs it. Use Rune's nonactivating panels so the edited app keeps focus.

Keep the password-field, Protected text, and Blocklist guards. Fail closed on secure input. If an editor refuses an Accessibility write, the fallback may send bounded Unicode keystrokes after validating the focus and edit. The original rule to skip replacements containing a newline or Return now has an exception for [multiline web editors](0013-macos-web-paragraphs.md). Keep the clipboard out of every write path.

## Alternatives considered

- A Swift app around the Rust core would duplicate the UI and application lifecycle.
- Intel and universal builds would add a second build and test target before verified runtime assets are available for it.
- Global `AXEnhancedUserInterface` would change accessibility behavior outside the app that needs Text access.
