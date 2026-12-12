# Platform setup is seamless, automated, consent-gated, and reversible

- Status: accepted (2026-12-04)
- Related tickets: GRAM-41, GRAM-60, GRAM-63, GRAM-66
- Related ADRs: ADR 0001 (`PlatformAdapter` seam)

## Decision

Every platform backend (`gram-linux`, and future `gram-macos` and `gram-windows`) owns its own setup and teardown through the `PlatformAdapter` setup seam (`setup_steps`, `check_setup`, `fix_setup`, `reset_setup`), and must meet four invariants:

1. **Automated, not manual checklists.** Anything gram needs for Text access (accessibility buses, browser/Electron flags, desktop entry overrides, input-method add-ons, global shortcuts, login startup) is detected and applied by `gram setup` and the guided Setup UI. Manual paste instructions are reserved only for configurations gram explicitly refuses to edit (for example, an unmanaged `hyprland.conf`).
2. **Plain-English UX, technical details on demand.** Setup steps explain *why* a permission or helper is needed in plain language. Exact file paths, flags, and launcher edits live behind an expandable details view and in explicit consent prompts — never as wall-of-text jargon.
3. **Consent before touching user files or session state.** No file owned by the user or another app is edited without showing the planned change and getting approval. Every edited user file is backed up atomically with its original permissions preserved (and refreshed when an app's own updater rewrites a clean file).
4. **Clean, exact rollback (`gram reset`).** Everything setup adds or edits must be removable by `gram reset`, restoring prior user files and keeping later user edits intact.

### Launcher reset is exact or hands-off (added 2026-12-05, GRAM-66)

For app launchers (`.desktop` files), invariant 4 means this: gram keeps the original and an exact copy of what it wrote. `gram reset` restores the original only when the launcher still matches that copy byte for byte. Otherwise it changes nothing, keeps its saved files, and tells the user what to remove by hand. Other apps rewrite their own launchers, and guessing which parts of a changed file are gram's kept producing wrong results (deleted files, lost settings, settings left behind with a success report). Same-user tampering with gram's own recovery files is outside the threat model: whoever can write both a launcher and gram's copy of it already controls the session, so gram does not verify its record against anything else. The cost: after an app update, the user may have to remove `ACCESSIBILITY_ENABLED=1` and `--force-renderer-accessibility` themselves. Details: [launcher setup](../chromium-electron.md#what-reset-does-with-a-launcher).

## Why

- **System-wide Text access always has OS-specific plumbing.** Even on macOS and Windows, Chromium and Electron keep their renderer accessibility trees off by default for performance. On macOS, writing assistants send a runtime `AXManualAccessibility = true` attribute and still fall back to paste/keystroke helpers in rich web editors; on Windows, Chromium enables UI Automation lazily when queried; on Linux/Wayland, Chromium/Electron has no per-app runtime AT-SPI toggle, so `*-flags.conf` and `.desktop` overrides (plus the fcitx5 add-on for `text-input-v3` writes) are the clean alternative to enabling global `ScreenReaderEnabled=true` everywhere.
- **Users should never feel that plumbing.** If a user has to hand-edit `chrome-flags.conf` or `t3code.desktop` to make Discord or T3 Code work, gram feels brittle. Automating discovery, patching, restart detection, and exact rollback makes platform quirks invisible while keeping the user in control.

## Platform expectations

- **Linux (`gram-linux`):** Enables AT-SPI, writes browser and Electron flags files, and discovers installed app launchers. Settings offers to update one app's launchers when a trigger cannot reach its accessibility tree. Setup backs up the changes for reset and tells the user to quit and reopen the app. It also installs and verifies the fcitx5 add-on and configures compositor binds. See [Linux launcher setup](../chromium-electron.md#setup-finds-app-launchers).
- **macOS (`gram-macos`):** Checks Accessibility permission and opens System Settings with the user's approval. Reset unregisters gram's main app login item and clears its Accessibility grant and local data. Runtime Chromium/Electron activation belongs to the platform adapter.
- **Windows (future `gram-windows`):** Verifies UI Automation Text access readiness, manages startup registration, and removes all gram state cleanly on reset.

The Linux add-on uses surrounding text to verify edits planned through AT-SPI. The [fallback investigation](../chromium-electron.md#limits) found that surrounding text alone cannot provide the same field and privacy checks.

## Consequences

- Every new platform backend must implement guided setup checks, one-click fixes, and exact `reset` tests before shipping — never a README list of manual commands.
- On Linux, when a newly installed app lacks Text access, the product bug is "Setup didn't detect or offer to enable it," not "the user forgot to pass a flag."
