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
| `check-settings.sh` | Settings window controls, live config reload, layout & visual checks (requires `wlrctl`) | [x] | |
| `check-privacy.sh` | Full Correction pipeline (grammar + spelling), missing-model handling, privacy refusals | [x] | Needs staged Correction assets |
| `check-review.sh` | Review accept/skip/stop with focus kept + Qt5 no-key-catch fallback | [x] | Needs staged Correction assets |
| `check-setup-practice.sh` | First-run Setup practice field with real `Super+.` fix | [x] | Needs staged Correction assets |

---

## 3. Must-work app matrix (live Omarchy desktop)

Install a local release bundle (`scripts/build-release.sh --fetch --out target/release-bundle`) or run `gram setup` on the release build, then test each app below on your real desktop.

For every app, verify:
1. **Read & locate:** `Super+.` reads the focused field and places the capsule cleanly outside the field.
2. **Replace + one undo:** Fix applies cleanly; `Ctrl+Z` within 4 s restores the original text in one step (known v1 limit on Chromium/Electron after 4 s: native multi-step undo, documented in [linux-writes.md](linux-writes.md)).
3. **Review with focus kept:** `Super+Shift+.` steps through Corrections with `Enter` / `Tab` / `Esc` while the cursor stays in the app.
4. **Always-on events:** pausing after typing a mistake shows the indicator without writing, and clears when fixed or unfocused.

| App / toolkit | Read & locate | Replace + 1 undo | Review (focus kept) | Always-on | Pass | Notes |
|---|---|---|---|---|---|---|
| Chromium | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Firefox | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Slack (Electron) | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Discord (Electron / Chromium app) | [ ] | [ ] | [ ] | [ ] | [ ] | |
| GTK 3 | [ ] | [ ] | [ ] | [ ] | [ ] | |
| GTK 4 | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Qt 6 widget | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Qt Quick | [ ] | [ ] | [ ] | [ ] | [ ] | |
| Qt 5 (no input context — Review fallback keys) | [ ] | [ ] | [ ] | N/A | [ ] | |

---

## 4. Desktop & release leftovers

- [ ] **Two displays & fractional scaling (`1.25×` and `1.5×`):** Fix, Review, Rewrite, and Always-on capsules land on the focused field's display, stay inside the work area, and do not clip at display edges.
- [ ] **Re-check after typing and re-focus:** Always-on re-checks cleanly after editing text and after switching away and back to the window.
- [ ] **Discord Always-on:** typing in Discord triggers Always-on reliably without spurious clears or missed events.
- [ ] **Bundled Electron `.desktop` overrides:** `gram setup` writes user `.desktop` overrides (Slack/Electron); after **one** app restart, the app becomes readable via AT-SPI.
- [ ] **Chromium accessibility CPU while typing:** sustained typing in Chromium with Always-on enabled stays within acceptable CPU overhead and never stutters input.
- [ ] **fcitx5 add-on absolute `Library=` across restart & fresh login:** `gram doctor` reports the add-on loaded after `systemctl --user restart omarchy-fcitx5.service` **and** after logging out and back in.
- [ ] **Full Correction pipeline in live daemon (GRAM-50):** both Proofbird grammar and Harper spelling run in the live daemon; `$XDG_CACHE_HOME/Microsoft/DeveloperTools/.onnxruntime` is never created.
- [ ] **Spelling suggestion confidence (GRAM-51):** Apply-and-undo does not silently replace low-confidence / unknown proper nouns or technical terms with wrong guesses.
- [ ] **Daemon log & `gram report` (GRAM-52):** daemon log file uses the fixed line format, contains zero typed text or secrets, Always-on stays quiet on blocked/password/`NoField`/`Changed`, and `gram report` includes the recent logs cleanly.
- [ ] **Real KeePassXC (GRAM-28 / GRAM-50):** password/unlock fields and KeePassXC windows are refused before read; Secret Service unlock prompt works without falling back to plaintext silently.
- [ ] **Clean `gram reset` and reinstall:** `gram reset` restores Slack/Firefox/Hyprland/fcitx5 overrides cleanly; reinstalling afterwards re-enables the user service and creates `first-run`.

---

## 5. Recorded runs

| Date | `gram` version / commit | Omarchy version | Scripted suite | Manual matrix & leftovers | Open tickets |
|---|---|---|---|---|---|
| 2026-12-04 | 0.1.0 (`gram-48-acceptance`) | Omarchy (Hyprland 0.57.2) | PASS (12/12 scripts; `check-always-on` in `functional` mode, Electron unset) | Pending manual desktop run | Fixed on branch: GRAM-54, GRAM-55, GRAM-56, GRAM-57, GRAM-58 |
