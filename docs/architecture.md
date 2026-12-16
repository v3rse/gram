# Architecture

`gram` is a Rust daemon paired with a [Rune](https://github.com/anomalyco/rune) UI shell behind two narrow seams ([ADR 0001](adr/0001-rust-daemon-with-rune-shell.md)). All product logic stays platform-independent so new OS backends plug into the same core without duplicating flows or UI. Linux is the shipping target. The workspace also builds the macOS adapter stub on Apple Silicon. [ADR 0006](adr/0006-macos-platform-adapter.md)

> **Interactive diagrams:** Open [`docs/diagrams/app-stack-processes.html`](diagrams/app-stack-processes.html), [`docs/diagrams/port-seam.html`](diagrams/port-seam.html), [`docs/diagrams/text-access-routes.html`](diagrams/text-access-routes.html), and [`docs/diagrams/map-frontier.html`](diagrams/map-frontier.html) in a browser.

## Workspace Crates & Components

```
┌─────────────────────────────────────────────────────────────────────────┐
│                           crates/gram (binary)                          │
│  CLI · cfg-selected host · D-Bus (Linux) · ConfigWatcher · Providers    │
│  DownloadHub · Setup / Doctor / Report / Reset · sounds · tray          │
├───────────────────────────────────┬─────────────────────────────────────┤
│         crates/gram-core          │          crates/gram-shell          │
│  Core state machine · Always-on   │  Rune UI thread:                    │
│  Review · Rewrite · Protected     │  • Pixelated status orb             │
│  text · CorrectionPipeline ·      │  • Change / Review / Rewrite cards  │
│  diff_llm_corrections ·           │  • Settings window                  │
│  PlatformAdapter trait · fakes    │                                     │
├─────────────────┬─────────────────┴─────────────────────────────────────┤
│ gram-spelling   │  Platform adapters (one per OS, selected by cfg)      │
│ Harper spelling │  gram-linux: AT-SPI2 Text access, Chromium/Electron   │
│ + word/freq data│  blocks, Hyprland geometry, keyring, OmarchySetup,    │
│                 │  fcitx5 bridge                                        │
│                 │  gram-macos: macOS PlatformAdapter (NSWorkspace app   │
│                 │  identity, AXUIElement focus/read/guarded replace,    │
│                 │  secure-field guard, UTF-16 offsets, Keychain/file    │
│                 │  secrets, SMAppService)                               │
└─────────────────┴──────────────────────────┬────────────────────────────┘
                                             │ Session D-Bus (Linux)
                                             ▼
                                   addon/ (C++17 fcitx5)
                           Reports focused IC & catches keys
```

### 1. `crates/gram-core` — Domain & State Machine
- Zero OS or UI toolkit dependencies.
- Owns `Core`, `Command`, `SurfaceState`, `SurfacePlacement` (platform-neutral placement math keeping half-outside attached orbs and their soft halo within field/`work_area` bounds and clear of the field while leaving orb-less capsules unchanged), `CorrectionPipeline`, `Protected text` filtering (including hard-protected `U+FFFC` embedded-object placeholders), `diff_llm_corrections`, `Review` step grouping (including `a`/`an` dependent steps), `Rewrite` streaming, `Always-on` pause detection with a 30-second rate-limit cooldown per Corrector source, `Setup` planning, and `Update` manifest/signature verification. Always-on hide rules also live here so macOS shares them: the capsule hides when the focused field clears, when `follow` sees a lost or changed field, or when a re-check fails, hits a rate limit, or is held on cooldown.
- Owns **`Chord`**, **`Hotkeys`** and **`HotkeyOverrides`** (`crates/gram-core/src/hotkey.rs`): parsing chords, the user's choices, and the check that no two actions share one. It holds no desktop's rules: each adapter supplies a **`HotkeyPolicy`** (defaults and reserved chords) through `PlatformAdapter::hotkey_policy`, and the daemon passes it to config parsing and Settings.
- Owns `lock_parent` (`folder_lock.rs`), the `flock` on a folder that Linux and macOS processes take before they swap a file in it.
- Defines the **`PlatformAdapter`** seam (`crates/gram-core/src/platform/`) covering the four **Text access** jobs (read, locate, guarded replace, watch) plus focus/app identity, key catching, secrets, and setup.
- Ships deterministic test doubles under the `testing` feature (`FakePlatformAdapter`, `FakeField`, `FakeCorrector`, `FakeClock`) so flow logic is exhaustively unit-tested without a desktop.

### 2. `crates/gram-linux` — Linux Platform Adapter
- Implements `PlatformAdapter` via `LinuxPlatform`.
- **Text access:** Reads and writes focused text fields over AT-SPI2 (`atspi` / `write`), with dedicated handling for Chromium/Electron rich editors (`chromium`): supported paragraph child blocks are joined for one bounded read with a projected selection, and each Correction is selected in its owning block. See [`docs/linux-writes.md`](linux-writes.md) and [`docs/chromium-electron.md`](chromium-electron.md).
- **Always-on watch (`events`):** The AT-SPI watch scopes window-deactivation focus clearing by bus sender so another window closing does not wipe the newly focused field, and verified non-password `focus()` lookups heal stale watch focus state across transient events.
- **Geometry:** Resolves field, caret, window, and display work-area bounds (`geometry`, `hyprland`) so surfaces attach cleanly to the focused field edge. A field whose visible height is more than half the usable window height (the window clipped to the work area) anchors the surfaces to the caret instead. The Linux adapter asks for the caret when a field is at least a third of the window high, and gives up after 300 ms. It does not ask for a Chromium or Electron field that has bounds, because their character extents use another origin than field bounds; #20 tracks normalising them, and until then those editors use the field bounds. A field with no room beside it and no usable caret gets the window's bottom centre. Both fallbacks may cover some of the field's own lines.
- **Key catching & input context:** Talks to the fcitx5 add-on over session D-Bus (`addon`).
- **Setup & secrets:** Implements consent-gated, reversible Omarchy/Hyprland setup (`OmarchySetup`), dynamic Electron/Chromium app launcher discovery (`desktop`), systemd user unit control (`autostart`), and host keyring storage (`secrets`).
- **Shortcuts:** `hotkeys.rs` holds the Hyprland (and future XDG portal) `HotkeyPolicy`. `setup/shortcuts.rs` writes gram's own `hypr/gram.lua` from the configured `Hotkeys`, compares them with Hyprland's live binds, and applies a change by rewriting that file and reloading Hyprland. It records the bytes it wrote and never rewrites or deletes a `gram.lua` that differs from them. It never edits the user's own files.

### 3. `crates/gram-macos` — macOS Platform Adapter
- Implements `PlatformAdapter` via `MacPlatform` for macOS 14+ on Apple Silicon. [`packaging/macos/Info.plist`](../packaging/macos/Info.plist) and [`scripts/mac-dev.sh`](../scripts/mac-dev.sh) package the `io.github.v3rse.gram` agent `.app` bundle (`LSUIElement`), and CI lints, tests, and builds the `.app` and an unsigned `.dmg` artifact on `macos-15`. [ADR 0006](adr/0006-macos-platform-adapter.md)
- **App identity (`focused_app`, `open_apps`, `field_identity`):** Reads frontmost and regular running applications from `NSWorkspace` / `NSRunningApplication` (bundle ID with executable-name fallback for unbundled binaries; fails closed with `AccessDenied` when no stable ID is available) without making Accessibility calls.
- **Focus & secure fields (`focus`):** Checks `IsSecureEventInputEnabled()` before touching Accessibility, verifies `AXIsProcessTrusted()`, queries process-scoped `AXFocusedUIElement`, and inspects only metadata (`AXRole`, `AXSubrole`, `AXParent` ancestry up to `AXApplication`, `AXEnabled`, and `AXValue` settability). Any `AXSecureTextField` or `AXPasswordField` role/subrole on the element or an ancestor — or active Secure Event Input — marks the field as a password field; errors, cycles, and cross-PID elements fail closed.
- **Text read & UTF-16 offsets (`read`, `offsets`):** Reads `AXValue` and `AXSelectedTextRange` only after proving focus, editability, and non-secure ancestry, projects UTF-16 `CFRange` offsets to UTF-8 byte ranges (rejecting split surrogate pairs and out-of-bounds ranges), and re-verifies focus and secure-input state after reading.
- **Guarded text replace (`write`):** Writes Corrections via `AXSelectedTextRange` + `AXSelectedText` in ascending UTF-16 offset order (with a verified Unicode keyboard fallback in Chromium and Electron web editors, or whole-value `AXValue` in other controls before the first edit and without `U+FFFC`), behind the same focus, secure-field, snapshot-comparison, partial-apply, and Undo guarantees as Linux. See [`docs/macos-writes.md`](macos-writes.md).
- **Web editor access (`editor_access`):** The core checks the Blocklist before it asks the Mac adapter to find a field. For a known app with an unavailable editor, the adapter can enable renderer Accessibility and track the original setting. A background check restores it when focus leaves the app. Shutdown also restores it. See [Chromium and Electron on macOS](chromium-electron.md#macos).
- **Geometry & notice anchor (`locate`, `notice_anchor`, `geometry`):** `locate` checks focus, editability and non-secure ancestry first, then measures the field with `AXPosition`/`AXSize`, its window with `AXWindow` (falling back to the window server), and the caret with `AXBoundsForRange` (UTF-16 ranges from `offsets`), and checks focus again after measuring. `notice_anchor` takes the frontmost app's front window from `CGWindowListCopyWindowInfo` and makes no Accessibility call, so a notice for a Blocklisted app never contacts it. Accessibility and Core Graphics already report top-down global points; `NSScreen` frames and work areas (`visibleFrame`, without the menu bar and the Dock) go through `ScreenRect::from_appkit` in `gram-core`, the same conversion `gram-shell` uses, so field geometry and surface placement agree on every display and scale. AppKit's screen list is read on the main thread: off it, the adapter asks the main queue and waits at most 250 ms, then uses the last list it saw or Core Graphics frames.
- **Focus watch (`watch`, `observe`):** One `gram-ax-watch` thread runs its own `CFRunLoop` with an `AXObserver` on the frontmost app (`AXFocusedUIElementChanged`, `AXFocusedWindowChanged`, `AXValueChanged`) and serves every open watch stream; it stops when the last stream closes. Every observer object is created, used and released on that thread. The rules live in the portable `WatchHub`: each observer has a generation, so a late notification from the app the user left cannot clear the new app's focus; `Text` comes only from the element holding focus, so background value changes (a streaming chat transcript) wake nothing; and `focus()` heals the tracked element with the field it verified only when no focus notification arrived meanwhile. These are the macOS forms of the two Linux watch fixes from [#132](https://github.com/v3rse/gram/issues/132).
- **Secrets & login item (`secrets`, `autostart`):** Stores provider keys as generic passwords in the login Keychain under service `io.github.v3rse.gram` with a host-configured `0600` `secrets` file fallback (`host::paths::secrets_path`), and registers/unregisters the login item via `SMAppService.mainApp`.
- **Portable core & fixture:** Focus/classification/read/replace state-machine logic (`adapter.rs`, `write.rs`), UTF-16 ↔ byte/char conversions (`offsets.rs`), geometry and display math (`geometry.rs`), the watch rules (`watch.rs`), and Keychain/autostart state logic build and test on both Linux and macOS; `examples/ax_fixture.rs` provides a native AppKit test fixture (`NSTextField`, `NSSecureTextField`, `NSTextView`, read-only `NSTextField`).
- **Shortcuts:** `shortcuts.rs` supplies the macOS defaults and reserved chords. At startup, `host::shortcuts` registers the configured chords through Rune's Carbon backend. The daemon queues the same triggers as the CLI. Settings shows the chords that registered successfully.
- **Undo capture:** `keytap.rs` owns the Undo lease and tests it on both targets. Its macOS backend attaches a process-scoped `CGEventTap` only after a guarded edit creates an Undo. The tap passes through other keys. It stops on delivery, stream drop, deadline, or observed focus loss. A focus check reads Accessibility metadata only.
- **Setup:** The adapter checks Accessibility, opens the privacy pane on request, and clears gram's saved grant during reset. The host checks Correction assets and the login item.

### 4. `crates/gram-shell` — Rune UI Surfaces & Settings
- Runs the Rune UI thread (`crates/gram-shell/src/lib.rs`, `platform.rs`, `settings.rs`, `rewrite_card.rs`).
- Renders non-focus-stealing field-edge overlays (the pixelated status orb, Apply-and-undo change card, Review step card, Rewrite streaming/tone card, notices) via Wayland layer-shell on Linux and Rune's non-activating `NSPanel` (over all Spaces and full-screen apps, using Rune's `metal-backend` feature) on macOS.
  - **Shared glass surface & shadow margin (`lib.rs`, `rewrite_card.rs`):** All four pop-ups share `glass_surface` / `glass_plate`: an opaque-center to frosted-edge dark gradient, thin gradient border, top highlight sheen and 1 px inset rim, faint procedural grain, and a single soft directional shadow cast away from the field. Both Linux and macOS share this drawn baseline with no compositor blur (Rune's Wayland layer-shell has no background-blur protocol yet, and `system_material` is left off on macOS to match). Visible pop-up rectangles and `ORB_RESERVE` stay frozen; only the transparent overlay canvas grows on the three sides away from the field (`SHADOW_MARGIN_SIDE`, `SHADOW_MARGIN_AWAY`, clamped to `work_area`) with 0 px added on the field-facing side (`<= 2%` shadow alpha at the cut) and no shadow on an `Applied` capsule above a change card so the 4 px gap has no dark seam. Non-interactive pop-ups use `OverlayInput::None` (empty `wl_region` on Wayland, click-through non-activating `NSPanel` on macOS); the Review card switches to `OverlayInput::Regions` so only its **Accept**, **Skip**, and **Close** button rectangles take pointer input (`KeyPolicy::None`, clearing back to `OverlayInput::None` on close or fold) and routes clicks through `Command::ReviewAction` into `gram-core`.
  - **Display & work-area positioning (`platform.rs`):** On Linux, `OverlayPlacement::Rect` offsets from `placement.work_area` (matching Wayland layer-shell's exclusive-zone origin) and notices without a window use `Display::native_bounds`. On macOS, `platform.rs` snapshots each `NSScreen`'s `frame` and `visibleFrame` converted from AppKit's bottom-up coordinates to global top-down points (`primary_height - y - height`), selects the screen holding the field's work area, offsets `OverlayPlacement::Rect` from that screen's full `frame` origin (matching Rune's `overlay_rect_on` so surfaces sit below the menu bar and inside the Dock), and places windowless notices inside the primary screen's `visibleFrame`.
  - **Reduced motion, high contrast & key labels (`platform.rs`):** With `GRAM_REDUCED_MOTION=1`, GTK animations off on Linux, or `NSWorkspace.accessibilityDisplayShouldReduceMotion` on macOS, the orb holds still without pulsing and capsules/cards open at full size and close at once without growing, folding, or fading. With `GRAM_HIGH_CONTRAST=1` (`RUNE_INCREASE_CONTRAST=1`), a GTK `HighContrast` theme on Linux, or `NSWorkspace.accessibilityDisplayShouldIncreaseContrast` on macOS, glass cards switch to a solid `#11151d` surface with a double black/white border, higher-contrast inks, and zero shadow or grain. Key labels and platform terms follow the host OS (`Super`/`Ctrl`/`Alt`/`Enter`/keyring/app class on Linux; `Cmd`/`Ctrl`/`Option`/`Return`/Keychain/Bundle ID on macOS).
  - **Apply-and-undo timing:** After an Apply or a Rewrite, the capsule appears as soon as the text is written and its 4 s undo window starts. gram captures the undo key beside the command loop; the capsule shows the undo cue only while gram holds that key. A `Ctrl+Z` the add-on keeps from the app is always owed an Undo: Linux does its focus checks before arming, the add-on lets go of the key shortly before the window closes, and gram waits for a capture reply that is still in flight (see [`docs/addon-dbus.md`](addon-dbus.md)).
- Renders the Settings window (`crates/gram-shell/src/settings.rs`). `settings/sections.rs` is the one table of the seven sidebar sections and their entries: the sidebar and the content panel draw from it. `SettingsInfo::corrections_notice` and `rewrite_notice` are the one wording of the remote Provider notice. `Palette` holds light, dark and both high-contrast colour sets. gram's Pixel Orb brand mark is in the sidebar and in Help & Troubleshooting (`crates/gram-shell/src/icon.rs`), and exposes `publish_settings` for live daemon updates (API key state, download progress, setup status, update availability). On startup it sets `APP_ID` (`gram`, matching `gram.desktop` and the installed hicolor icon theme on Wayland) and registers the embedded icon via `rune::set_app_icon` (Dock/app-switcher on macOS, window/taskbar on Windows).
- Settings search reads public names, descriptions and keywords from the section table in `settings/sections.rs`. It uses the same visibility rules as the section panel. Results open the existing settings through their stable entry keys. The query stays in the window model. Search does not pass queries or setting values to the daemon.
- The shortcut recorder and Linux Apply button in Settings → General live in `settings/hotkeys.rs`. macOS registers saved changes at the next start.
- First-run onboarding lives in `settings/onboarding.rs` and uses `gram_core::onboarding::OnboardingFlow`. **Welcome** and **Practice** hide the sidebar. Practice uses `Shell::on_practice` and `gram::correction_assets::fix_practice_text` for offline spelling fixes and `TextUndo` to restore the text. On Linux, continuing past Practice or choosing **Skip** enters the guided setup in `settings/setup.rs`.
- On macOS, **Set up gram** shows the same live Accessibility card as Help & Troubleshooting. The daemon publishes the existing permission check while Settings is open. The card opens System Settings only on request. **Back** restores the practice text and focus.
- **How much help** follows the macOS Accessibility sheet or the last step of the Linux guide. Its local sample shows how the two choices behave. **Continue** saves a changed choice through the same Settings handler as **Writing** and opens the shortcut sheet. **Skip** discards the pending choice and returns to Help & Troubleshooting.
- The final sheet shows the configured Fix shortcut from `SettingsInfo::hotkeys()` and uses the same label and binding status as **General**. **Done** and **Skip** return to Help & Troubleshooting. Both finish the guided setup on Linux, as does **Skip** on the assistance sheet. If the window closes before that, Linux keeps its last setup step and offers the assistance choice again from the saved setting.
- The Linux installer leaves a first-run marker. On macOS, a Setup request, including a Finder launch, opens Welcome once on a profile with no saved settings or Welcome marker. The daemon handles cold launches and requests over the control socket. Starting it in the background or opening ordinary Settings leaves Welcome pending. **Help & Troubleshooting → Run setup** reopens Welcome.

### 5. `crates/gram-spelling` — Local Spelling Engine
- Ranks Harper's spelling candidates with bundled frequency data inside `CorrectionPipeline`. See [third-party notices](../crates/gram-spelling/data/THIRD-PARTY.md).

### 6. `crates/gram` — CLI & Daemon Orchestrator
- The daemon accepts `trigger`, `settings`, and `mute` over `org.gram.Gram` on session D-Bus on Linux, and over a private Unix socket on macOS. Commands such as `setup` and `report` run directly.
- **The executable** is `src/bin/gram/`. None of its files has a `cfg` fork:
  - `main.rs`: process entry, and the commands that need no desktop (`version`, `target`, `licenses`, `verify-signature`).
  - `cli.rs`: the desktop commands (`trigger`, `settings`, `mute`, ...) and their dispatch.
  - `daemon.rs`: `gram daemon`. It connects the core, the shell and the host, and serves control requests.
  - `daemon/correctors.rs`: the Fast pipeline that Setup can reload, and the router that picks Fast or an LLM tier from the live config.
- **The host seam** is `src/host/`. It holds everything that differs per desktop. Each module has a portable part and a part selected by `cfg`, with the same items on Linux and macOS:
  - `mod.rs` selects the `PlatformAdapter` (`Platform`).
  - `desktop.rs` (`desktop/linux.rs`, `desktop/macos.rs`): `Desktop` holds the control connection, the live key labels, the setup checks Settings shows and the add-on check. Beside it are `start_daemon`, the setup commands (`setup`, `doctor`, `report`, `reset`), and the native launch path. The CLI delegates these commands to the host.
  - `control.rs` defines the request handler. `control/dbus.rs` serves and sends requests on Linux. `control/socket.rs` does both over a private Unix socket on macOS, and `control/macos.rs` places it in `~/Library/Application Support/gram/run`. The socket module also builds into the Linux tests. [ADR 0006](adr/0006-macos-platform-adapter.md#control-socket)
  - `sounds.rs` picks the sound output (`pw-play` on Linux; `AVAudioPlayer` via `host/sounds/macos.rs` on macOS), `process.rs` (`process/linux.rs`, `process/macos.rs`) ties a child process's life to gram's (`PR_SET_PDEATHSIG` on Linux, `kqueue` `NOTE_EXIT` + control-pipe supervisor via `gram __supervise-llama` on macOS), `shortcuts.rs` makes the bind line Settings shows, and `paths.rs` resolves the runtime paths (including `secrets_path`).
  - `watch.rs` is the file-event seam under `config::file_events`. `watch/inotify.rs` wakes the reader after a finished write or rename on Linux. `watch/fsevents.rs` uses the `notify` crate on macOS, and waits for a short quiet spell instead, because FSEvents does not say when a writer is done. Both watch the folder, make it if it is missing, and watch again if it is deleted or moved.
- **Linux-only library modules:** `setup`, `setup_ui` and `reset` drive Omarchy, AT-SPI2 and D-Bus. The hosts share the report preview and log filter in `report.rs`. Every other module, the daemon and the CLI included, builds and runs its tests on both targets.
- `src/host/tray.rs` decides what the **Tray** shows: the icon, the tooltip and the menu for a `TrayState`. Both hosts use that state and route clicks through `ControlHandler`. `src/host/tray/sni.rs` serves it on Linux as a StatusNotifierItem with `ksni`. `src/host/tray/macos.rs` passes the shared menu to `gram-macos::status_item`. The latter creates, updates, and removes the AppKit status item on the main thread.
  - **State in.** The daemon derives `TrayState` from the same `SettingsInfo` that Settings draws, each time it is published (`Shell::on_publish`). It holds settings and setup status only, never text or app names.
  - **Clicks out.** A click calls the same request handler as the CLI (`ControlHandler`). The sounds and Always-on items flip `config.toml` under the lock Settings saves take, and the config watcher applies the edit. If the save fails, Settings opens and shows the error. The tray sends these requests directly to the handler. The macOS control socket also accepts Quit for reset.
  - **Always-on warning.** When Always-on would send text to a remote Provider, the menu item names it, as the note in Settings does (`SettingsInfo::always_on_sends_to`). Both read the engine and Provider that `rewrite_page::put_in_force` copies from the `SharedConfig` that Corrections read. It is the daemon's only write to that config, so the name does not wait for the key store. An Always-on request is dropped, not polled again, once that config names another engine, Provider, model or endpoint.
  - **Startup.** The tray runs in its own task. On Linux it waits for a panel on its own D-Bus connection and registers again when the panel restarts. If the tray cannot start, the daemon logs `step=tray result=failed` and keeps running.
  - **Quit** ends the command loop. The daemon stops the tray, stops any local `llama-server`, and drops the control server before leaving the event loop. On macOS, the tray queues removal of the status item and the daemon gives the AppKit main queue time to finish. Open gram in Finder or use `gram settings` to restart it. On Linux, `gram.service` uses `Restart=on-failure`, so gram stays stopped until the next login, `gram settings` (including the launcher entry), or `systemctl --user start gram`.
  - **Icons.** `TrayIcon::name` picks the active, muted or needs-setup Pixel Orb (`gram.tray-symbolic`, `gram.tray-muted-symbolic`, `gram.tray-needs-setup-symbolic`). Waybar loads the symbolic SVG and paints it in the bar's foreground colour. Omarchy's Quickshell bar paints its foreground through the icon's alpha. The tray also advertises the release bundle's icon directory so panels that use it can find new icons after an in-app update. No name starts with `gram-`, because Qt falls back from a missed name to `gram`, the app icon; the bundle keeps extensionless copies for Quickshell's file fallback. On macOS, AppKit draws the 1× and 2× template PNGs in the menu bar’s foreground color. See [the icon notes](../assets/icon/README.md#tray-icon-names-and-qt-panels).
- The macOS build compiles `gram-macos`, the shared crates and every portable module of `crates/gram`, including the daemon and the CLI. `MacPlatform::connect` and `Desktop::connect` work on macOS, `gram daemon` starts and answers `trigger`, `settings` and `mute` over the control socket (`macos_daemon` smoke test), and `SIGTERM`, `SIGINT`, or **Quit gram** shut it down. The signed app opens Settings on Help & Troubleshooting on launch. The macOS host handles its setup commands. [ADR 0006](adr/0006-macos-platform-adapter.md)
- Owns runtime integrations:
  - `config.rs`: Portable. Parses, validates and saves `config.toml`, and reloads it when `host/watch` reports a change, including changes to `[hotkeys]`.
  - `reset.rs`: `gram reset`, which removes `[hotkeys]` after consent.
  - `provider/`: `ConfiguredRewriter` supporting **local** (`llama-server` over a Unix socket), **OpenAI-compatible**, **Anthropic**, and installed **OpenCode**. The local provider downloads the pinned GGUF and the matching Linux x86-64 or macOS arm64 runtime.
  - `correction_assets.rs`: Checks and loads int8 Proofbird weights and pinned ONNX Runtime 1.32.0 with telemetry disabled, and falls back to built-in `CorrectionPipeline::spelling_only` in `fix_practice_text` when grammar assets are absent. The signed macOS dev app can carry both assets inside the bundle. [Correction assets](correction-assets.md)
  - `daemon_log.rs` & `report.rs`: Structured, privacy-safe diagnostics (never logs user text).
  - `sounds.rs`: The non-blocking sound queue and the `Output` trait. `host::sounds` plays through PipeWire's `pw-play` on Linux and natively from the in-memory WAV via `AVAudioPlayer` (`AVFAudio`) on macOS (`host/sounds/macos.rs`).
  - `provider/local/server.rs`: Supervises `llama-server` through `host::process::spawn_end_with_parent` (`PR_SET_PDEATHSIG` on Linux, `kqueue` `NOTE_EXIT` + control-pipe supervisor on macOS).

### 7. `addon/` — Thin C++17 fcitx5 Add-on
- Loaded inside `fcitx5` (`libgramaddon.so`). Holds **no** gram domain logic.
- Reports focused input-context changes and catches only the specific keys the daemon asks for (e.g., Review accept/skip, undo, Rewrite tone/accept) while focus stays in the app. See [`docs/addon-dbus.md`](addon-dbus.md).

## Core Flows

1. **Correction (`On-request` or `Always-on`)**
   - `gram trigger fix` (or an `Always-on` pause event) sends a `Command` to `Core`.
   - `Core` checks `Blocklist` and password-field state before reading text.
   - Order of reads on Linux (`focus.rs` in `gram-core`, `atspi.rs` in `gram-linux`). First `focused_app()` runs, and a **Blocklist**ed app stops there, before `focus()` runs, so no node of that app is read. Then `focus()` finds the focused node and walks from it up to its window (`window_ancestry`) to see whether it is, or sits inside, a password field. `window_ancestry` calls `GetRole` and reads the `Accessible.Parent` property on each node; the `GetState` calls come from `find_field` and `find_field_via_collection`. That is tree structure, not content. When `is_password` is true, `field_nodes` skips descent, so a password field never gets a `Text`, `EditableText` or `Value` call or any other property read. Only for a non-password editable field do `field_nodes`, `chromium_blocks` and `descend_active_block` read `character_count`, `caret_offset`, text and the selection. `scripts/check-privacy.sh` and `scripts/check-always-on.sh` enforce the password and Blocklist cases with one shared rule (`scripts/lib/atspi-calls.sh`): with each focused, gram may read no text, and the only property it may read is `Accessible.Parent`. A Blocklisted app is stricter: gram may make no call to it at all (see [linux-writes.md](linux-writes.md#privacy-rule-for-reads)).
   - Order of reads on macOS (`focus.rs` in `gram-core`, `adapter.rs` / `sys.rs` in `gram-macos`). `focused_app()` reads `NSWorkspace::frontmostApplication` only, so the core skips the field lookup for a **Blocklist**ed app. `focus_for_app()` checks the approved app identity and `IsSecureEventInputEnabled()` before any Accessibility IPC, then queries process-scoped `AXFocusedUIElement` and walks `AXParent` using metadata only (`AXRole`, `AXSubrole`, `AXEnabled`, and whether `AXValue` or the supported web editor selection is settable). A password field or secure ancestor never gets an `AXValue` or `AXSelectedTextRange` read. `read()` re-verifies focus, editability, and non-secure status both before and after reading `AXValue` and `AXSelectedTextRange`.
   - Depending on the configured `CorrectionEngine`:
     - **Fast (default):** Runs `CorrectionPipeline` (Proofbird ONNX tagger, Harper spelling, and the Protected text filter).
     - **Local LLM (optional):** Checks [one sentence at a time](rewrite.md#the-local-llm-checks-one-sentence-at-a-time). `Passage` (`llm_correction/passage.rs` in `gram-core`) splits the text, builds each request and turns each answer into Corrections. It calls no model. The English sentence rules are in `llm_correction/sentences.rs`, on the language side of [ADR 0008](adr/0008-language-independent-corrections.md). `RoutedCorrector` sends the requests and keeps the answers in a small in-memory `SentenceCache`, which every settings change empties.
     - **Rewrite provider (optional):** Sends the whole text in one request.
     - **Both LLM tiers ([ADR 0005](adr/0005-optional-diff-guarded-llm-corrections.md)):** Send bounded text with the plain Correction prompt (`CORRECTION_INSTRUCTIONS`, [benchmark](correction-benchmark.md#local-llm-correction-prompt-109)) and an output-token cap proportional to the input (`64 + ceil((input UTF-8 bytes + ASCII digits) / 2)`; Anthropic and OpenAI-compatible requests, but not local `llama-server`, get 8,192 more for thinking), then diff the output through `diff_llm_corrections`, which [keeps the writer's own forms](rewrite.md#what-llm-corrections-leave-as-written), and the same `Protected text` guard so only small, local edits survive. Providers that expose a request limit receive it as `max_completion_tokens` (OpenAI proper) or `max_tokens` (other compatible APIs, Anthropic, and local `llama-server`). OpenCode's stateless API has no request cap.
     - **Hex experiment (`hex-spike` feature, Linux):** Runs Fast and lets the local typing model veto whole-word replacements after the Protected text filter. See the [Hex benchmark](hex-correction-spike.md).
   - A `Corrector` answers a `CorrectionRequest` with a stream of finished parts, in order. A part holds every linked Correction whole, so `Core` can use it before the next one arrives. Fast and a Rewrite provider give one part for the whole text, and the local LLM gives one for each sentence.
   - `Core` applies each part via `PlatformAdapter::replace` (**Apply-and-undo**) or adds it to **Review**, which asks one step at a time. Both are one run to the user. `correction_run.rs` keeps the text as gram read it and as gram last wrote it. Each write is a guarded replace against the second, so a changed field or lost focus stops the run before anything stale is written. One undo restores every part. `Esc` stops a Fix, says what it changed and still offers the undo. A new trigger also stops it, but then the undo covers only the new run. Always-on waits for the last part, because its capsule shows one count.
   - The CLI waits for the final Fix result over D-Bus or the macOS control socket. Its reply timeout includes the 30-second Correction deadline plus the usual five seconds for the daemon to respond. Other commands keep the five-second timeout.
   - A part that fails does not stop the others. The result then says that only part of the field was checked. An error shows only if nothing could be checked.
2. **Rewrite**
   - `gram trigger rewrite` reads the active selection, checks `Blocklist` / password guards, streams a rewrite in the remembered **Tone** (`Concise`, `Friendly`, `Formal`) from `ConfiguredRewriter`, and previews it in the Rewrite card until the user accepts, changes tone, or cancels.

## Text Access Setup on Linux

`gram setup`, `gram doctor`, and **Settings → Help & Troubleshooting** use the same discovery in `crates/gram-linux/src/setup.rs` and `crates/gram-linux/src/desktop.rs`.

- **Where it looks.** It reads `$XDG_DATA_HOME/applications` (usually `~/.local/share/applications`) first, then each `applications` directory under `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`); `GRAM_APPLICATION_DIRS` replaces the `$XDG_DATA_DIRS` search in tests and acceptance checks. A user entry with the same desktop ID masks the system entry, even when the user entry is hidden.
- **What it skips.** It skips `Hidden=true` entries and Omarchy web apps (`omarchy-launch-webapp`), Flatpak/Snap wrappers, and `sh`/`bash` wrappers. `NoDisplay=true` entries stay in the list, so URI aliases for the same app receive the same change. Entries that resolve to the same executable are handled as one app, except apps that share a system `electron` runtime. Password managers (1Password, Bitwarden, KeePassXC, Proton Pass, Enpass, Dashlane) are skipped too; see [launcher setup](chromium-electron.md#setup-finds-app-launchers).
- **What it recognizes.** It keeps the legacy launcher IDs that gram supported before, and adds `X-Electron=true`, an `electron` or `electron<N>` runtime executable name, or installed Electron resources next to the executable (`resources/app.asar`, `app.asar`, or `resources/app/package.json` with `chrome_crashpad_handler`). It does not match every `.AppImage`.
- **AppImage check.** For an unknown type-2 AppImage, `7z` lists file names from the embedded SquashFS archive. Setup checks for Electron app resources or Chromium runtime files. Known launcher IDs and `X-Electron` metadata work without `7z`. `OmarchySetup::with_appimage_inspector` replaces the inspector in tests.
- **What it writes.** Each launcher becomes a user override in `$XDG_DATA_HOME/applications`. For a user entry, the original goes to a `.gram-backup` file. For a system entry, a `.gram-source` copy keeps the original. The override adds `ACCESSIBILITY_ENABLED=1`, `--force-renderer-accessibility`, and `DBusActivatable=false` when needed. Writes are atomic and keep the original permissions. Symlinked launchers are written before anything they point through, longest chain first. After a batch, optional `update-desktop-database` refreshes MIME and `x-scheme-handler` aliases for the user application directory. A missing command is not an error.
- **First trigger.** When a trigger finds no field and `LinuxPlatform` sees a recognized focused app with no AT-SPI application root, `text_access_app` maps the window class to the app. Core shows `Enable Text access for <app> in Settings → Help & Troubleshooting`. If the launcher is already ready, it shows `Restart <app> so gram can reach it` instead. This happens only after a failed on-request trigger and does not inspect the field.
- **Apply and restore.** Settings shows the app and only its pending launcher changes. Approval applies those changes alone, then shows `Quit <app> completely, then open it again from its launcher.` A launcher that gram changed and that lacks the settings shows `Restore Text access`. The Restarts step also covers the window classes of discovered launchers. `gram setup` and `gram doctor` report the same discovery, and `gram reset` restores backups or removes gram-generated overrides, including for apps that are no longer installed. Reset is exact or hands-off: it restores the saved original only when the launcher is a regular file that matches `.gram-written` byte for byte and the copy its `.gram-kind` needs is there (or, for older versions, it matches a released writer's output); otherwise it keeps the launcher and the saved files and prints what to inspect. Setup plans each write before it asks, rechecks the plan under the lock, and never writes through a symlink. See [ADR 0004](adr/0004-seamless-reversible-platform-setup.md).

**Accessibility bus check.** The Accessibility step reads `org.a11y.Status.IsEnabled` up to three times (at once, after 100 ms and after 250 ms more) and gives one of three answers:

- **On:** a read says true, or a read says false while the saved `org.gnome.desktop.interface toolkit-accessibility` switch (read with `gsettings`) is true.
- **Off:** at least one read says false and the saved switch is false or cannot be read. Only this shows **Turn on the accessibility bus**, and only this makes Fix offer to set `IsEnabled`.
- **Unknown:** no read gets an answer. The step shows "Cannot tell whether the accessibility bus is on" with the error, as a warning, and Fix changes nothing.

Why the saved switch: since at-spi2-core 2.61, `at-spi-bus-launcher` no longer reads `toolkit-accessibility`. `IsEnabled` starts false at login and is true only while some program has event listeners on the accessibility bus. gram registers listeners only while a Fix or Always-on watch runs, so `IsEnabled` drops to false each time a watch ends, and the launcher turns it on again at the next watch. When `IsEnabled` is turned on, the launcher also saves `toolkit-accessibility = true`, and it keeps that value when `IsEnabled` drops. Before 2.61, `IsEnabled` reads that same switch.

gram does not keep `IsEnabled` on between watches. Everything works while it is off: the private-session acceptance checks pass every Fix flow with `IsEnabled` false before each one. The launcher flags and environment that Setup writes keep Chromium, Electron, Firefox and Qt trees on without it. A permanent listener would only make apps send events that nobody reads. Toolkits that follow `IsEnabled` live, such as AccessKit, hide their tree while it is off. That is why `scripts/check-settings.sh` sets it before reading the Settings window.

The fcitx5 add-on uses surrounding text to verify AT-SPI edits. See [the missing-tree limits](chromium-electron.md#limits) for the fallback investigation.

## Runtime Files on Disk

### Linux

| Path | Purpose |
| --- | --- |
| `~/.config/gram/config.toml` | Source of truth for user settings (hot-reloaded; see `host/watch`) |
| `~/.local/bin/gram` | Symlink to `~/.local/share/gram/versions/current/gram` |
| `~/.local/share/gram/versions/<ver>/` | Installed release bundles (`current` symlink points to active version; previous version kept for rollback) |
| `~/.local/share/gram/hypr-gram.lua.written` | Exact copy of the `hypr/gram.lua` gram last wrote, to tell user edits apart |
| `~/.local/share/gram/corrections/` | Installed Proofbird int8 weights and ONNX Runtime library |
| `~/.local/share/gram/rewrite/` | Downloaded local `llama-server` runtime and GGUF models |
| `~/.local/share/fcitx5/addon/gram.conf` | User-level fcitx5 add-on descriptor |
| `~/.local/share/applications/gram.desktop` | User launcher entry (`Icon=gram`, `StartupWMClass=gram`) opening Settings |
| `~/.local/share/icons/hicolor/*/apps/gram*` | Freedesktop hicolor app icons (`scalable/apps/gram.svg`, `16x16`–`512x512` `gram.png`) and [three symbolic tray icons](../assets/icon/README.md) under `symbolic/apps/` |
| `~/.local/share/applications/<app>.desktop` | User launcher override that enables Text access for a detected app |
| `~/.local/share/applications/<app>.desktop.gram-backup` | Original user launcher restored by `gram reset` |
| `~/.local/share/applications/<app>.desktop.gram-source` | System launcher a generated override came from, or the contents behind a saved symlink |
| `~/.local/share/applications/<app>.desktop.gram-written` | Exact copy of the launcher as gram wrote it; reset acts only on a byte-for-byte match |
| `~/.local/share/applications/<app>.desktop.gram-kind` | What the launcher was before gram (`file`, `symlink`, `generated`); reset requires the matching saved copy |
| `~/.cache/gram/proofbird/` | Build-time cache populated by `scripts/prepare-proofbird.py` |

When gram is installed via a system package (such as `packaging/arch/PKGBUILD`), it uses the system paths below. A per-user install under `~/.local/share/gram/versions/current` always takes priority over a system install when both exist.

| Path | Purpose |
| --- | --- |
| `/usr/lib/gram/` | Package-managed payload (`gram`, `lib/libonnxruntime.so.1.32.0`, `lib/libgramaddon.so`, `model.per-tensor.onnx`, `VERSION`, `TARGET`, and `.package-managed` which disables the in-app self-updater) |
| `/usr/bin/gram` | Symlink to `/usr/lib/gram/gram` |
| `/usr/lib/fcitx5/libgramaddon.so` | Symlink to `/usr/lib/gram/lib/libgramaddon.so` |
| `/usr/share/fcitx5/addon/gram.conf` | System fcitx5 add-on descriptor |
| `/usr/lib/systemd/user/gram.service` | System-installed systemd user unit |

### macOS

The host module resolves these paths for the native daemon. Setup checks the app's Accessibility grant and opens System Settings only after a click. Doctor uses the running daemon for permission status when available. Reset stops the daemon over the private control socket and takes the daemon's data directory lock before removing local state. It unregisters the `SMAppService.mainApp` login item and clears gram's Accessibility grant and its Keychain service. It refuses to delete through redirected parent folders. [Apple Service Management](https://developer.apple.com/documentation/servicemanagement/smappservice) and [macOS permission reset](https://developer.apple.com/documentation/xcode/resetting-access-to-protected-resources-in-macos).

| Path | Purpose |
| --- | --- |
| `~/.config/gram/` | User settings and file-backed Provider keys |
| `~/Library/Application Support/gram/welcome-shown` | Empty marker created on first Setup for a new profile. Reset removes it with the app data. |
| `~/Library/Application Support/gram/rewrite/` | Local Rewrite model and arm64 runtime |
| `gram.app/Contents/Resources/proofbird/` | Proofbird files in an asset-enabled dev bundle |
| `gram.app/Contents/Frameworks/` | Pinned ONNX Runtime dylib in an asset-enabled dev bundle |
| `~/Library/Logs/gram/` | Daemon and diagnostic logs |
| `~/Library/Application Support/gram/run/` | Mode `0700`; the control socket (`control.sock`, mode `0600`) and its lock |
| `~/Library/Application Support/gram/run/gram-llama-*/` | Private temporary directories for the local Rewrite Unix socket |
| `~/Library/Caches/io.github.v3rse.gram/` | App-specific macOS cache directory, if present |

## Architectural Decisions (ADRs)

All major, hard-to-reverse decisions live in [`docs/adr/`](adr/):
- [0001 — Rust daemon with Rune shell behind two seams](adr/0001-rust-daemon-with-rune-shell.md)
- [0002 — Guarded taggers for Corrections (no LLM by default; Mindtype excluded)](adr/0002-guarded-taggers-for-corrections.md)
- [0003 — Apache-2.0 license](adr/0003-apache-2-licence.md)
- [0004 — Seamless, reversible platform setup](adr/0004-seamless-reversible-platform-setup.md)
- [0005 — Optional diff-guarded LLM tiers for Corrections](adr/0005-optional-diff-guarded-llm-corrections.md)
- [0006 — macOS platform adapter](adr/0006-macos-platform-adapter.md)
- [0007 — Private desktop sessions for QA](adr/0007-private-desktop-qa.md)
- [0008 — Language-independent Correction pipeline](adr/0008-language-independent-corrections.md)
