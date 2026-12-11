# Desktop QA uses a private session

- Status: accepted (2026-12-09)
- Tracking: [#16](https://github.com/v3rse/gram/issues/16)

## Decision

Keep unit tests and release signature checks in regular CI. Run Linux desktop checks through `scripts/run-acceptance.sh` and `scripts/lib/private-session.sh`. The harness starts a headless labwc, a nested Hyprland, and private D-Bus and accessibility services. Checks use disposable configurations and browser profiles. The add-on checks start their own fcitx5.

Use the real AT-SPI and fcitx5 paths with fixture text. Wait for a result from the daemon and read the field back after an undo. Capture the Rune surfaces on fixed backdrops. Use bounds and changes between frames to check that they render and move as expected. Keep PNGs with the logs for diagnosis. Full-image baselines would depend on the renderer and fonts.

Judge readability against a written rubric instead of a baseline. Cheap pixel checks catch what a plain backdrop makes certain: a surface on the typed line, a surface cut off at an edge, and a dark disc behind the orb on white. A pluggable judge command (`GRAM_QA_JUDGE`) checks each screenshot against the rubric. Without one the run reports `NEEDS REVIEW`, never a pass. A known failure is reported as expected only while it still fails. Typing feel is measured, not judged: key delay and dropped keys with Always-on on, against the same run with it off on the same machine.

## CI

Start with a path-filtered or nightly Linux job after a compatible runner image is available. Ubuntu 24.04 packages labwc 0.7.1. It has no Hyprland package in its archive. Our scripts use Hyprland's Lua configuration, introduced in 0.55. A proof run needs a pinned compositor stack that supports nesting and software rendering on the runner. [Ubuntu labwc package](https://packages.ubuntu.com/noble/labwc) · [Ubuntu Hyprland package search](https://packages.ubuntu.com/search?suite=noble&searchon=names&keywords=hyprland) · [Hyprland 0.55](https://hypr.land/news/update55/)

The first CI probe can run session isolation and surface captures without downloading Correction models. Measure that job before adding the browser and toolkit matrix. Run release bundle smoke tests in a clean VM with its own user service manager. Keep engine accuracy and latency checks on fixed inputs in a separate job. Add desktop runs on macOS once its native adapter supports them.

Zed exercises rendering through a test context. Ghostty discusses a headless compositor to check native GTK startup. Handy runs browser-based UI tests separately from its package builds. These examples inform the split between renderer checks, native desktop checks, and packaging. [Zed test example](https://github.com/zed-industries/zed/blob/main/crates/gpui/examples/testing.rs) · [Ghostty headless test discussion](https://github.com/ghostty-org/ghostty/discussions/2359) · [Handy Playwright workflow](https://github.com/cjpais/Handy/blob/main/.github/workflows/playwright.yml)

## Manual checks

`scripts/check-keyring.sh` automates Secret Service unlock, cancel, and no-keyring file-consent checks using a private `gnome-keyring-daemon` and `gcr-prompter` on the private session bus. `scripts/check-reset-reinstall.sh` automates bundle installation (`scripts/install.sh`), non-interactive Setup (`gram setup --yes`), `gram reset --yes`, reinstall, and simulated unit-restart re-login inside a throwaway `$HOME` with a private `systemctl` stand-in.

Surface readability (2.3), typing feel (2.4), the Firefox tall field (2.5) and a Lexical composer like T3 Code's (3.2) are automated in the private session since [#126](https://github.com/v3rse/gram/issues/126).

A person still checks physical monitors, the tray in their panel, signed-in apps, real keyring prompts, real shortcut rebinding in Settings, and the real `systemd --user` service after a fresh login or reboot. They also review the surfaces contact sheet when no judge is configured, and check real Chromium fields, their own Firefox and the T3 Code composer itself. [Acceptance checklist](../acceptance-checklist.md#automated-coverage)
