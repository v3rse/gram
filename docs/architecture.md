# Architecture

One Rust daemon runs the writing flows and the [Rune](https://github.com/anomalyco/rune) interface. The compiler selects one desktop adapter. The editor keeps focus while gram shows a card.

Start with the [development guide](development.md#1-read-first-5-minutes) for build and safety rules. Use the [decision index](#architectural-decisions-adrs) for design history. The [illustrated handbook](handbook/README.md) is optional. Agents, skip it and its diagrams at startup.

## Workspace Crates & Components

| Component | Responsibility |
| --- | --- |
| [gram](../crates/gram/src/) | CLI, daemon, host selection, settings, providers, downloads, setup, reports and reset |
| [gram-core](../crates/gram-core/src/) | State machine, commands, placement, Correction pipeline, Protected text, Review, Rewrite, Always-on, setup plans and update verification. No OS or UI toolkit dependencies. |
| [gram-spelling](../crates/gram-spelling/) | Ranks Harper candidates with [bundled word frequencies](../crates/gram-spelling/data/THIRD-PARTY.md). Also supplies spelling clues to Local AI. |
| [gram-shell](../crates/gram-shell/src/) | Rune UI thread, [Settings, Practice and field-edge pop-ups](shell.md) |
| [gram-linux](../crates/gram-linux/src/) | `LinuxPlatform`, [AT-SPI and Hyprland](linux-writes.md), [launcher discovery](chromium-electron.md#setup-finds-app-launchers), `OmarchySetup`, systemd, keyring and input method |
| [gram-macos](../crates/gram-macos/src/) | `MacPlatform`, [Accessibility](macos-writes.md), displays, key capture, Keychain and login items |
| [addon](../addon/) | C++17 `libgramaddon.so` runs inside fcitx5. It reports the focused input context, catches requested keys and commits guarded web edits over [D-Bus](addon-dbus.md). It makes no Correction decisions. |

### Two desktop boundaries

[`PlatformAdapter`](../crates/gram-core/src/platform.rs) gives Core four Text access operations. Read takes a snapshot. Locate measures a field or range. Replace checks the target before writing. Watch reports possible changes without text. Core reads again to find out what changed.

The adapter also supplies app identity, focus, key capture, secrets, setup and `HotkeyPolicy` through `PlatformAdapter::hotkey_policy`. Each desktop owns its defaults and reserved chords. Core parses `Chord` and resolves `HotkeyOverrides` into distinct `Hotkeys`. The daemon passes the same policy to Settings and the file parser. The `testing` feature supplies `FakePlatformAdapter`, `FakeField`, `FakeCorrector` and `FakeClock` for deterministic tests.

[`host`](../crates/gram/src/host/) selects `Platform` and native services with `cfg`. Keep OS branches out of [the executable](../crates/gram/src/bin/gram/). `main.rs` handles process startup and offline commands. `cli.rs` dispatches desktop commands. `daemon.rs` connects Core, the shell and the host.

| Host module | Responsibility |
| --- | --- |
| `desktop.rs` | `Desktop` holds the control connection, current key labels, setup and add-on checks. Hosts implement native launch, `start_daemon`, setup, doctor, report and reset. Only Linux builds `setup`, `setup_ui` and `reset` in the library. Both hosts share the report preview and log filter. |
| `control.rs` | `ControlHandler` handles `trigger`, `settings`, `mute` and tray actions such as [Send Feedback](#feedback). Linux uses `org.gram.Gram` on session D-Bus. macOS uses a [private socket](adr/0006-macos-platform-adapter.md#control-socket) that also accepts Quit for reset. Linux tests exercise the socket transport. |
| `paths.rs`, `watch.rs` | Resolve [runtime paths](#runtime-files-on-disk) and feed folder events to `config::file_events`. |
| `shortcuts.rs`, `tray.rs`, `sounds.rs` | Supply bind labels, the [tray and menu bar](shell.md#tray-and-shutdown) and nonblocking `Output` for [sounds](config.md#sounds-and-gram-mute). |
| `process.rs` | `host::process::spawn_end_with_parent` ties `llama-server` to the daemon. See [server supervision](rewrite.md#local-provider). |

### Build and settings boundaries

The default `gram/local-only` feature propagates to Core, the shell and both adapters. Only [development builds](development.md#tester-builds) compile external clients, connection controls, key caches and credential stores. In the tester, `ConfiguredRewriter::choose` always selects Local, even for caller-supplied settings. The client uses a private Unix socket, ignores proxies and refuses redirects.

Both builds share the bus name, control socket and daemon lock. To avoid dispatch to an older daemon, the tester uses `/org/gram/Gram/Local` on Linux and a `local:` request prefix on macOS. The Mac tester also refuses the `GRAM_DAEMON` development override.

The daemon command loop owns `ConfigWatcher`. File events and Settings saves wake the same reader. It creates and watches the parent directory again after a move or deletion. Both platforms take `lock_parent` in `folder_lock.rs` before swapping files. See [configuration](config.md) for reload timing, invalid files and how tester saves preserve external settings.

Each valid snapshot updates Settings, the tray, the Dictionary and `SharedConfig` for request routing before a key store lookup. The Blocklist notice and effective list come from that snapshot. So do the remote destination and the settings used for Corrections. Changing destination drops pending [Always-on requests](rewrite.md#correction-requests).

The same in-memory spelling engine and Dictionary serve Instant spelling-only Fix, Practice, Try it and Live spelling. See [spelling rules](correction-benchmark.md#spelling-confidence) and [release inputs](correction-assets.md#release-inputs).

## Core Flows

### From shortcut to editor

1. A shortcut or CLI trigger queues a `Command`. The daemon first offers Fix to [Settings practice](shell.md#practice). Only Quiet hints schedules a full check after a typing pause.
2. `focused_app()` identifies the app. Core checks the Blocklist before `focus_for_app()` looks for an editable field in that app. Both [Linux](linux-writes.md#privacy-rule-for-reads) and [macOS](macos-writes.md#guards-and-privacy-invariants) exclude secure fields and ancestors before reading content.
3. After these checks, AI Fix and Review ask about missing files before reading the passage. Settings and the consent card share one [verified download](rewrite.md#local-provider). Fix and Review require a new press after installation. An attached Rewrite can resume. Quiet hints never requests a download.
4. Core watches the original field and polls focus during visible flows, even without events. A lost field cancels pending work, capture and the surface. Moving the same field keeps the flow alive. Fix follows it.

### Corrections

`daemon/correctors.rs` routes a `CorrectionRequest`. `CorrectionEngine` defaults to `LocalLlm`. An old `engine = "fast"` keeps the model tier and selects Local AI. [Instant spelling-only Fix](config.md#labs) takes the offline path before download checks. When first enabled, a worker loads the shared spelling data with the Practice sentence.

`Passage` in `llm_correction/passage.rs` builds requests and interprets replies without calling a model. English sentence rules live in `sentences.rs`. `RoutedCorrector` sends requests and owns the in-memory `SentenceCache`. The request uses a blank line for line breaks between sentences. The cache and first diff use that request before `LocalSpellingInput` adds clues to a copy. The second diff and Undo use the original passage. See [sentence processing](rewrite.md#the-local-llm-checks-one-sentence-at-a-time) and [request limits](rewrite.md#correction-requests).

`Corrector` streams finished parts in order, one per local sentence or one for the entire provider request. Each part keeps linked edits together. Both AI routes use `CORRECTION_INSTRUCTIONS`, `diff_llm_corrections` and [Protected text checks](review.md#selection-and-protected-text). One failed part leaves the others usable. The result reports partial coverage, or an error if nothing succeeded.

- Fix applies each part through the `PlatformAdapter::replace` contract. `correction_run.rs` keeps the original text and the last confirmed text. Each guarded write must match the latter. `ReplaceOutcome::continuation` tells automatic Fix whether to check just the text, require the confirmed caret with no selection, or stop. The caret check uses the adapter's own units and leaves the saved selection for repeat Fix and Undo intact. One Undo covers the confirmed edits.
- [Review](review.md#steps-and-dependent-corrections) queues steps as parts arrive. [Peek](review.md#peek-before-fix) holds the full batch against the original snapshot.
- Always-on waits for the last part to show a count. It hides stale counts on clear, failed recheck, rate limit or cooldown, lost field or `FocusChecked(false)`.

Core builds Review Undo from confirmed replacements in the original snapshot coordinates.
`PlatformAdapter::review_undo_per_step` lets an editor keep those edits separate in one guarded batch.
The default restores one span.

Before using a ready part, Core handles queued commands, field notifications and captured keys. A caught Esc can stop the next write or card. A write in progress finishes. Fix still offers Undo for earlier changes.

### Repeat Fix and Undo

Each press owns its lookup. After the Blocklist check, `focus_for_repeat` identifies the field. A focus event can retire the old Fix while the lookup continues. For a different field, Core verifies that ID before preparation. It drops a press if that field loses focus.

For the original field, `verify_field` preserves the target and compares the latest snapshot, including completed writes. A match shares the running result or the existing Undo deadline. Only a repeat already in progress can reuse a “Nothing to fix” result, even after the notice fades. Changed text or selection starts a new check.

The daemon keeps the caller awaiting comparison separate from result callers. Another trigger can replace that comparison. Keys, events, parts and deadlines still run. Writes refresh the comparison. A failed read affects only that caller.

After retirement, Core checks the Blocklist again. `refresh_fix_field` verifies the saved editor before reading. Linux refreshes Chromium paragraphs only there. Searching for another editor can itself read text. An outstanding Undo keeps its original paragraph list.

After a selection write, a separate read distinguishes a resized selection from a collapsed one. If it fails, either can match until a repeat confirms one. This comparison never authorizes or delays Undo. A ready captured key takes priority over queued triggers and focus events. Undo still requires the original focus and exact written text. See [capture deadlines](addon-dbus.md#order-of-events).

Fix replies after the run. Its 35 seconds include the 30-second Correction deadline and five seconds for the reply. Other commands get five seconds. With Peek, the first reply gives the preview count and the second reports the write.

### Rewrite

Core keeps the exact field snapshot and byte range for guarded replacement.
For Rewrite, the platform can identify single line breaks that represent
[visible blank lines](macos-writes.md#multiline-rewrite-and-undo).
Core includes those blank lines in the plain text for every Tone and for Undo.
The 4,000-byte input limit includes the extra breaks.

`ConfiguredRewriter` streams the [chosen tone](rewrite.md#preview-and-accept) from the original passage. A tone change restarts that stream. Core restores quote style before paginating the completed preview. Button clicks and captured Enter require the current drawn frame and focused field. Only a confirmed replacement arms Undo. A partial write directs the writer to the editor’s Undo.

On Linux, Rewrite and Undo use one guarded batch of changed lines for
[Chromium paragraph blocks](linux-writes.md#chromium-paragraphs) and for
editable compose `div` elements that expose the body as a single text node.
If either passage contains line feeds, gram checks that the line count and
blank lines match. Native textareas can still change line breaks.
Under the write lock, gram checks all planned selection moves against the
original layout before the first edit. It checks each move again as it
writes. Core counts the whole passage as one replacement.

Core requests keys after the first draw. It hides the hints while it renews
capture and when the key stream ends. Core handles any keys the adapter caught
before replying. It shows hints only when the stream waits for more input.
A pending retry leaves the preview, its deadline and its buttons active.

If generation finishes before the first draw report arrives, that report
confirms only that the Tone picker is visible. Enter requires a separate draw
report for the completed page. When generation finishes, Core can replace a
recovery request that is still checking focus. Once the adapter starts arming
capture, Core drains the queued keys before renewing the lease. If the streaming
lease expires first, Core checks focus again and tries once to capture keys
for the remaining preview time. Closing the preview cancels that check.

Keys have no timestamps. Core ignores a queued Enter if capture could already
have intercepted it before the last page appeared. If recovery was still
checking focus when the page appeared, Core knows that the first captured
Enter came later and accepts it even if the capture reply was delayed.

### Reliability stats

[ADR 0016](adr/0016-opt-in-reliability-telemetry.md) defines consent and the v1 JSON fields.
Core records one outcome per attempt, including a separate event for Undo. The daemon monitors shared model downloads.
The config watcher starts a bounded worker only for a valid opt-in. The worker publishes the event preview to Settings and sends batches independently of writing.
The desktop adapters supply existing field metadata. Core reduces it to an editor category before it can enter an event.

### Feedback

[Send Feedback](config.md#send-feedback) runs independently of the telemetry queue.
Core validates the form and filters parsed log entries to fixed codes and timestamps.
The daemon takes one snapshot per sheet, reads the log off the UI thread and supplies a JSON renderer.
Settings keeps the draft in memory and uses the same renderer for preview and submission.
The [shared HTTP client](../crates/gram/src/intake.rs) rejects redirects and proxies. Only an explicit Send starts the request.

### Setup and updates

Setup plans changes before consent and verifies the plan again under the lock. See [Linux discovery and recovery](chromium-electron.md#setup-finds-app-launchers) and [Mac setup](macos-acceptance.md#macos-setup-and-reset-checks). Core verifies the signed manifest before parsing it. [Updates](updates.md) covers installation and rollback.

## Runtime Files on Disk

### Linux

| Path | Purpose |
| --- | --- |
| `~/.config/gram/config.toml` | Source of truth for user settings (hot-reloaded; see `host/watch`) |
| `~/.local/bin/gram` | Symlink to `~/.local/share/gram/versions/current/gram` |
| `~/.local/share/gram/versions/<ver>/` | Installed release bundles (`current` symlink points to active version; previous version kept for rollback) |
| `~/.local/share/gram/versions/<ver>/.restart-pending/` | Saves the installer rollback files until a pending service restart completes. |
| `~/.local/share/gram/hypr-gram.lua.written` | Exact copy of the `hypr/gram.lua` gram last wrote, to tell user edits apart |
| `~/.local/share/gram/rewrite/` | Downloaded local `llama-server` runtime and GGUF models |
| `~/.local/share/fcitx5/addon/gram.conf` | User-level fcitx5 add-on descriptor |
| `~/.local/share/applications/gram.desktop` | User launcher entry (`Icon=gram`, `StartupWMClass=gram`) opening Settings |
| `~/.local/share/icons/hicolor/*/apps/gram*` | Freedesktop hicolor app icons (`scalable/apps/gram.svg`, `16x16`–`512x512` `gram.png`) and [three symbolic tray icons](../assets/icon/README.md) under `symbolic/apps/` |
| `~/.local/share/applications/<app>.desktop` | User launcher override that enables Text access for a detected app |
| `~/.local/share/applications/<app>.desktop.gram-backup` | Original user launcher restored by `gram reset` |
| `~/.local/share/applications/<app>.desktop.gram-source` | System launcher a generated override came from, or the contents behind a saved symlink |
| `~/.local/share/applications/<app>.desktop.gram-written` | Exact copy of the launcher as gram wrote it; reset acts only on a byte-for-byte match |
| `~/.local/share/applications/<app>.desktop.gram-kind` | What the launcher was before gram (`file`, `symlink`, `generated`); reset requires the matching saved copy |

When gram is installed via a system package (such as `packaging/arch/PKGBUILD`), it uses the system paths below. A per-user install under `~/.local/share/gram/versions/current` always takes priority over a system install when both exist.

| Path | Purpose |
| --- | --- |
| `/usr/lib/gram/` | Package-managed payload (`gram`, `lib/libgramaddon.so`, `VERSION`, `TARGET`, and `.package-managed` which disables the in-app self-updater) |
| `/usr/bin/gram` | Symlink to `/usr/lib/gram/gram` |
| `/usr/lib/fcitx5/libgramaddon.so` | Symlink to `/usr/lib/gram/lib/libgramaddon.so` |
| `/usr/share/fcitx5/addon/gram.conf` | System fcitx5 add-on descriptor |
| `/usr/lib/systemd/user/gram.service` | System-installed systemd user unit |

### macOS

The host module resolves these paths for the native daemon. Setup checks the app's Accessibility grant and opens System Settings only after a click. Doctor uses the running daemon for permission status when available. Reset stops the daemon over the private control socket and takes the daemon's data directory lock before removing local state. It unregisters the `SMAppService.mainApp` login item and clears gram's Accessibility grant. The tester removes only `config.toml` in the config folder. Only the development build clears the Keychain service and the rest of that folder. It refuses to delete through redirected parent folders. [Apple Service Management](https://developer.apple.com/documentation/servicemanagement/smappservice) and [macOS permission reset](https://developer.apple.com/documentation/xcode/resetting-access-to-protected-resources-in-macos).

| Path | Purpose |
| --- | --- |
| `~/.config/gram/` | User settings and file-backed Provider keys |
| `~/Library/Application Support/gram/welcome-shown` | Empty marker created on first Setup for a new profile. Reset removes it with the app data. |
| `~/Library/Application Support/gram/rewrite/` | Local Rewrite model and arm64 runtime |
| `gram.app/Contents/Resources/` | App icon, license and notices |
| `~/Library/Logs/gram/` | Daemon and diagnostic logs |
| `~/Library/Application Support/gram/run/` | Mode `0700`; the control socket (`control.sock`, mode `0600`) and its lock |
| `~/Library/Application Support/gram/run/gram-llama-*/` | Private temporary directories for the local Rewrite Unix socket |
| `~/Library/Caches/io.github.v3rse.gram/` | App-specific macOS cache directory, if present |

## Architectural Decisions (ADRs)

Read the decision for the part you plan to change. Later records can replace part of an earlier decision.

- [0001 · Rust daemon with Rune shell behind two seams](adr/0001-rust-daemon-with-rune-shell.md)
- [0002 · Guarded taggers for Corrections](adr/0002-guarded-taggers-for-corrections.md) (superseded)
- [0003 · Apache-2.0 license](adr/0003-apache-2-licence.md)
- [0004 · Seamless, reversible platform setup](adr/0004-seamless-reversible-platform-setup.md)
- [0005 · Optional diff-guarded LLM tiers for Corrections](adr/0005-optional-diff-guarded-llm-corrections.md) (0011 replaces the default)
- [0006 · macOS platform adapter](adr/0006-macos-platform-adapter.md) (0013 to 0015 revise web edits and key capture)
- [0007 · Private desktop sessions for QA](adr/0007-private-desktop-qa.md)
- [0008 · Language-independent Correction pipeline](adr/0008-language-independent-corrections.md)
- [0009 · Licensing review for public distribution of Proofbird](adr/0009-proofbird-distribution.md) (superseded)
- [0010 · Published licenses for Proofbird and Harper](adr/0010-published-correction-licenses.md) (Harper terms remain in force)
- [0011 · Default to Local AI for Corrections](adr/0011-local-ai-default.md)
- [0012 · Remove the bundled Proofbird engine](adr/0012-remove-proofbird.md)
- [0013 · Write across paragraphs in macOS web editors](adr/0013-macos-web-paragraphs.md) (0015 replaces the write method)
- [0014 · Keep Accessibility calls off the macOS key tap](adr/0014-macos-card-key-capture.md)
- [0015 · Paste a web Rewrite in one edit on macOS](adr/0015-macos-atomic-web-paste.md)
- [0016 · Opt-in reliability telemetry](adr/0016-opt-in-reliability-telemetry.md)
