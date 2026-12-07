# Live acceptance checklist (GRAM-48)

Repeatable pre-release acceptance check on a live Omarchy desktop. Run the scripted checks first, then walk through the manual desktop matrix on a staged or installed build of `gram`. Record the run in [Recorded runs](#recorded-runs) below and file a Linear ticket (`GRAM`) for every failure.

---

## 1. Prerequisites

For the scripted headless checks (private nested Hyprland inside headless `labwc`, never touching your real desktop):

```bash
yay -S labwc wlrctl
```

Optional apps for the manual matrix: Chromium, Firefox (or Zen if testing Gecko), Slack, Discord, KeePassXC.

---

## 2. Scripted live checks (one command)

Runs all 12 private-session live scripts against a local build and writes per-script logs to `target/acceptance-logs/`:

```bash
scripts/run-acceptance.sh
```

Useful options:
- `scripts/run-acceptance.sh --only <regex>` — run only matching checks (e.g. `--only 'writes|chromium'`).
- `scripts/run-acceptance.sh --no-build` — reuse existing `target/debug` and `target/addon` builds.
- `scripts/run-acceptance.sh --no-stage-assets` — skip staging ONNX Runtime and Proofbird via `uv` if they are already staged.

| Script | What it verifies | Pass | Notes |
|---|---|---|---|
| `check-private-session.sh` | Private Hyprland isolation, no session/fd-9 leaks | [x] | |
| `check-writes.sh` | GTK3, GTK4, Qt6 widget, Qt Quick writes, selection, caret, rich-text formatting & native undo | [x] | |
| `check-addon.sh` | fcitx5 add-on, Apply-and-undo, change-list card | [x] | |
| `check-chromium.sh` | Chromium & Chromium app window Fix, 4 s undo, rich editor formatting, 4000-byte window truncation | [x] | Set `GRAM_CHECK_ELECTRON=<bin>` to include Electron |
| `check-flow-guards.sh` | Rendered notices, repeat-Fix cancel, typing during slow Fix | [x] | |
| `check-placement.sh` | Two displays (`1.25×`, `1.5×` rotated), top bar, caret-fallback bounds, Apply layer placement | [x] | |
| `check-always-on.sh` | Always-on events, indicator lifetime, zero writes, privacy refusals (`functional` mode; CPU budget checked separately via `scripts/check-always-on.sh target/debug/gram cpu`) | [x] | |
| `check-rewrite.sh` | Streaming Rewrite flow against stub OpenAI server, accept/cancel | [x] | |
| `check-settings.sh` | Settings window controls, live config reload, layout & visual checks, tray menu and Quit (requires `wlrctl`) | [x] | |
| `check-privacy.sh` | Full Correction pipeline (grammar + spelling), missing-model handling, privacy refusals | [x] | Needs staged Correction assets |
| `check-review.sh` | Review accept/skip/stop with focus kept + Qt5 no-key-catch fallback | [x] | Needs staged Correction assets |
| `check-setup-practice.sh` | First-run Setup practice field with real `Super+.` fix | [x] | Needs staged Correction assets |

---

## 3. Must-work app matrix (live Omarchy desktop)

Install a local release bundle (`scripts/build-release.sh --fetch --out target/release-bundle`) or run `gram setup` on the release build, then test each app below on your real desktop.

For every app, verify:
1. **Read & locate:** the Fix shortcut (`Super+.` by default) reads the focused field and places the capsule cleanly outside the field.
2. **Replace + one undo:** Fix applies cleanly. The 4 s undo window starts when the write finishes; wait until the capsule says `Ctrl+Z undo`, then press `Ctrl+Z` inside that window. It restores the original text in one step (known v1 limit on Chromium/Electron after 4 s: native multi-step undo, documented in [linux-writes.md](linux-writes.md)).
3. **Review with focus kept:** the Review shortcut (`Super+Shift+.` by default) steps through Corrections with `Enter` / `Tab` / `Esc` while the cursor stays in the app.
4. **Always-on events:** pausing after typing a mistake shows the indicator without writing, and clears when fixed or unfocused.

| App / toolkit | Read & locate | Replace + 1 undo | Review (focus kept) | Always-on | Pass | Notes |
|---|---|---|---|---|---|---|
| Chromium | [x] | [x] | [x] | [x] | [x] | Verified live (plus WhatsApp web app) |
| Firefox | [x] | [x] | [x] | [x] | [x] | Verified live in Zen (Gecko) |
| Slack (Electron) | [x] | [x] | [x] | [x] | [x] | Verified live after setup + restart |
| Discord (Electron / Chromium app) | [x] | [x] | [x] | [x] | [x] | Verified live via `chrome-flags.conf`; other Electron apps verified live: T3 Code, Cursor, OpenCode (Signal tracked in GRAM-66; multi-paragraph Lexical writes tracked in GRAM-71) |
| GTK 3 | [ ] | [ ] | [ ] | [ ] | [ ] | Covered by Section 2 (`check-writes.sh`, `check-review.sh`); deferred for manual desktop check |
| GTK 4 | [ ] | [ ] | [ ] | [ ] | [ ] | Covered by Section 2 (`check-writes.sh`, `check-review.sh`); deferred for manual desktop check |
| Qt 6 widget | [ ] | [ ] | [ ] | [ ] | [ ] | Covered by Section 2 (`check-writes.sh`, `check-review.sh`); deferred for manual desktop check |
| Qt Quick | [x] | [x] | [ ] | [ ] | [x] | Verified live in Omarchy Write (`omawrite`); field-edge orb bounds omitted on Wayland Qt Quick, Fix works |
| Qt 5 (no input context — Review fallback keys) | [ ] | [ ] | [ ] | N/A | [ ] | Covered by Section 2 (`check-review.sh`); deferred for manual desktop check |

---

## 4. Desktop & release leftovers

- [ ] **Two displays & fractional scaling (`1.25×` and `1.5×`):** Fix, Review, Rewrite, and Always-on capsules land on the focused field's display, stay inside the work area, and do not clip at display edges. *(Covered by Section 2 `check-placement.sh`; not tested manually on two displays.)*
- [x] **Re-check after typing and re-focus:** Always-on re-checks cleanly after editing text and after switching away and back to the window.
- [x] **Discord Always-on:** typing in Discord triggers Always-on reliably without spurious clears or missed events.
- [x] **Bundled Electron `.desktop` overrides:** `gram setup` writes user `.desktop` overrides (Slack/Electron); after **one** app restart, the app becomes readable via AT-SPI. *(Dynamic Electron detection for Signal & single-pass setup tracked in GRAM-66.)*
- [ ] **Chromium accessibility CPU while typing:** sustained typing in Chromium with Always-on enabled stays within acceptable CPU overhead and never stutters input. *(No stutter observed in live use; formal CPU profile deferred to `scripts/check-always-on.sh ... cpu`.)*
- [ ] **fcitx5 add-on absolute `Library=` across restart & fresh login:** `gram doctor` reports the add-on loaded after `systemctl --user restart omarchy-fcitx5.service` **and** after logging out and back in. *(Verified across service restarts; fresh-login check deferred.)*
- [x] **Full Correction pipeline in live daemon (GRAM-50):** both Proofbird grammar and Harper spelling run in the live daemon; `$XDG_CACHE_HOME/Microsoft/DeveloperTools/.onnxruntime` was not created or modified by today's runs (existing file timestamp stayed at `2026-12-02` pre-fix).
- [x] **Spelling suggestion confidence (GRAM-51):** Apply-and-undo does not silently replace low-confidence / unknown proper nouns or technical terms with wrong guesses. *(Harder homophone benchmark & stronger local models tracked in GRAM-70 (now #17).)*
- [x] **Daemon log & `gram report` (GRAM-52):** daemon log file uses the fixed line format, contains zero typed text or secrets, Always-on stays quiet on blocked/password/`NoField`/`Changed`, and `gram report` includes the recent logs and `recent backends:` cleanly.
- [ ] **Real KeePassXC (GRAM-28 / GRAM-50):** password/unlock fields and KeePassXC windows are refused before read; Secret Service unlock prompt works without falling back to plaintext silently. *(Covered by Section 2 `check-privacy.sh` and keyring unit tests; KeePassXC not tested manually.)*
- [ ] **End of the undo window (GRAM-75):** the add-on lets go of `Ctrl+Z` 250 ms before the 4 s window closes. In that last band the capsule still shows `Ctrl+Z undo`, but the press goes to the app. That is expected.
- [ ] **Status orb on white and black (GRAM-75):** run `cargo run -p gram-shell --example surfaces -- fixtures`; idle, busy, streaming, ready and error read clearly on both backdrops. Run it again with `GRAM_REDUCED_MOTION=1`: the orb holds still, and capsules and cards neither spring open nor fade out.
- [ ] **Rebind and reset shortcuts (GRAM-78):** On the live desktop, change Fix in Settings → General to a free chord such as `Super+Alt+f`. Press Apply to Hyprland. The row should read "Active on your system." and the new chord should start Fix while `Super+.` stops working. Then try a chord Hyprland already uses: Apply must refuse and name the other bind. Finally, use Restore default shortcuts, or run `gram reset` and answer yes, then run `gram setup`. `Super+.` should start Fix again and `config.toml` should keep its other settings. *(Covered by unit tests, and by a private headless Hyprland run of record, Apply, restore and the new chord firing. Live desktop run and `gram reset` on a real install are pending.)*
- [ ] **Tray icon in the panel (#4):** the icon shows in the Omarchy bar and is readable in light and dark themes. Mute it, unmute it, and open Settings with a click. Restart the bar: the icon comes back. Quit from the menu: gram stays stopped (`systemctl --user status gram`).
- [ ] **Clean `gram reset` and reinstall:** `gram reset` restores Slack/Firefox/Hyprland/fcitx5 overrides cleanly; reinstalling afterwards re-enables the user service and creates `first-run`. *(Covered by automated `reset` & `install.sh` tests; full live reset round-trip deferred.)*

---

## 5. Recorded runs

| Date | `gram` version / commit | Omarchy version | Scripted suite | Manual matrix & leftovers | Open tickets |
|---|---|---|---|---|---|
| 2026-12-04 | 0.1.0 (`gram-48-acceptance`) | Omarchy (Hyprland 0.57.2) | PASS (12/12 scripts; `check-always-on` in `functional` mode, Electron unset) | Pending manual desktop run | Fixed on branch: GRAM-54, GRAM-55, GRAM-56, GRAM-57, GRAM-58 |
| 2026-12-04 | 0.1.0 (`3139821`) | Omarchy `4.0.0.alpha` (Hyprland 0.57.2) | PASS (12/12 scripts from `ee5a955`) | MVP live run PASS across Chromium, Zen/Firefox, Slack, Discord, T3 Code, Cursor, OpenCode, WhatsApp, and Write (`omawrite`); GTK3/GTK4/Qt6/Qt5 & multi-display/KeePassXC/reset covered by Section 2 scripts & unit tests | Filed from live run: GRAM-66, GRAM-70 (now #17), GRAM-71 (fixed during run: GRAM-22, GRAM-63, GRAM-64, GRAM-65, GRAM-67, GRAM-68, GRAM-69) |
