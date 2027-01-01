# Settings and writing pop-ups

[gram-shell](../crates/gram-shell/src/) draws on the Rune UI thread. Core decides what to show through `SurfaceState` and where to show it through `SurfacePlacement`. For controls and saved values, see [Settings](config.md#the-settings-window).

## Focus and input

Linux uses Wayland layer-shell. On macOS, Rune uses `metal-backend` and a non-activating `NSPanel` across Spaces and full-screen apps. `KeyPolicy::None` leaves keyboard focus in the editor.

- `OverlayInput::None` passes clicks through. Wayland uses an empty `wl_region`.
- `OverlayInput::Regions` limits clicks to Review and Rewrite buttons, tone tabs and visible rows on interactive change cards.
- The shell clears regions on close or fold. It sends `Command::ReviewAction`, `Command::RewriteAction` or `Command::ChangeRow` to Core. Each new frame needs its own `SurfaceDrawn` after presentation. See [click handling](review.md#clicking-buttons).

## Placement

The orb sits halfway outside its anchor. Core keeps the orb and halo inside the work area and clear of the field. Orb-less capsules keep their original bounds. `SurfacePlacement::for_card` omits the orb if its 14 px margin leaves less than 188 px for Review or Rewrite. With a visible measured anchor, `SurfacePlacement::for_review` can extend right if the card clears that anchor vertically and fits the window and work area.

On macOS, the adapter can [recover a first-line caret](macos-writes.md#app-identity-focus-and-location) from the previous character.
Review still needs space above or below the anchor inside the visible window.

`platform.rs` converts `OverlayPlacement::Rect` to the origin Rune expects.

| Desktop | Origin | Notice without a window |
| --- | --- | --- |
| Linux | `placement.work_area` after Wayland exclusive zones | `Display::native_bounds` |
| macOS | Full `NSScreen.frame` of the display containing the work area, as in `overlay_rect_on` | Primary `visibleFrame`, clear of the Dock and menu bar |

On macOS, both adapter and shell use `ScreenRect::from_appkit`. The top coordinate is `primary_height - y - height` in global points. See [display and observer rules](adr/0006-macos-platform-adapter.md#geometry-and-focus-watch).

## Rendering

`publish_settings` sends key status, progress, setup and update availability to the shell. `SettingsInfo` carries `gram_core::Config::theme`. Rune updates `Visual` without changing the current frame, placement, input regions or spelling hint. `Palette` combines the theme, system appearance and contrast for every render. The sidebar, About, onboarding and previews share a `Finish`.

`settings/theme.rs` draws the real orb and Review renderer with sample text and inactive buttons. Opening Theme or selecting a finish starts a 2.2-second working animation. The preview then shows the resting animation while Theme has focus and search is closed. `finish.rs` pairs each orb with the controls and inks in the [theme guide](config.md#orb-and-pop-up-theme). Graphite and Ember have matte plates and a top hairline. Switching a resting hint to Graphite pulses once without replaying the entrance.

The pop-ups and preview share the same animation clock intervals. Checks and streaming Rewrite use a 16 ms interval. After the entrance, cards and capsules with a resting orb use 100 ms. A surface without an orb stops requesting frames once its entrance and any hint pulse finish. Reduced motion stops the orb timer and holds the resting artwork in every state. When system motion resumes, the shell restarts the timer without hiding an open card or replaying its entrance.

Cobalt draws a dark gradient from opaque center to frosted edge, a gradient border, top sheen, 1 px inset rim and fine grain. Neither platform uses compositor blur. Wayland layer-shell lacks the protocol and macOS leaves `system_material` off.

Keep the visible rectangles and `ORB_RESERVE` fixed. Extend only the transparent canvas by `SHADOW_MARGIN_SIDE` and `SHADOW_MARGIN_AWAY`, within `work_area`. Cast one soft shadow away from the field. Add 0 px toward the field and keep shadow alpha at the cut at or below 2%. Above a change card, omit the Applied capsule shadow to keep the 4 px gap clear.

| Mode | Inputs | Result |
| --- | --- | --- |
| Reduced motion | `GRAM_REDUCED_MOTION=1`, GTK animations off or `NSWorkspace.accessibilityDisplayShouldReduceMotion` | Still orb, full-size opening and immediate close without pulse, fold or fade |
| High contrast | `GRAM_HIGH_CONTRAST=1`, `RUNE_INCREASE_CONTRAST=1`, GTK `HighContrast` or `NSWorkspace.accessibilityDisplayShouldIncreaseContrast` | Solid `#11151d`, double black and white border, stronger inks, no grain or shadow |

Use host labels. Linux shows Super, Ctrl, Alt, Enter, keyring and app class. macOS shows Cmd, Ctrl, Option, Return, Keychain and Bundle ID.

## Settings and first launch

`settings/sections.rs` supplies the sidebar, panel and search with the same visibility rules and stable entry keys. Sidebar clicks, arrow keys and search results switch the selection and panel in one frame. The sidebar highlight and hover state change without animation.

Search keeps the query in the window model. Neither queries nor setting values go to the daemon through search. `SettingsInfo::corrections_notice` and `rewrite_notice` supply the provider warnings.

In General, **Open folder** asks the daemon to open the parent folder of its config path. The daemon starts `xdg-open` on Linux or `open` on macOS. This action never writes the file.

`settings/hotkeys.rs` owns the recorder and Apply to Hyprland. The shell sets `APP_ID` to `gram` for the Wayland launcher and hicolor theme. `rune::set_app_icon` registers the embedded [icon](../assets/icon/README.md). On macOS, `settings_window.rs` raises the existing window and keeps gram in the Dock and Cmd+Tab [until Settings closes](adr/0006-macos-platform-adapter.md#settings-and-app-activation).

[Models](images/model-actions/after.png) and Setup share the local model picker. Below the tiers, the selected model’s status or progress stays on the left. **Download model**, **Retry download** and **Cancel** align with the right edge of the tiers. Models also shows disk usage and **Delete all models** in a separate row.

Welcome centers the orb and gives the [reliability row](images/welcome-stats/after.png) the full width inside the card.
The explanation wraps beside the switch, above the navigation buttons.
Welcome recommends **Share anonymous reliability stats** for beta testers. Sharing starts off on a new profile.
Only the switch changes consent. It saves immediately.
Settings → Privacy & Apps uses the same switch. While enabled, **Preview last event** shows one JSON event and **Reset anonymous ID** starts a new session.
See [reliability stats](config.md#reliability-stats).

Linux consumes the installer’s first-run marker. On a new Mac profile without saved settings or a Welcome marker, the first Setup request opens Welcome. Finder can send this request on cold launch or over the control socket. Starting in the background or opening ordinary Settings leaves Welcome pending. Run setup in Help reopens it.

1. `settings/onboarding.rs` uses `gram_core::onboarding::OnboardingFlow`. Welcome, Choose your model and Practice hide the sidebar. The model step shares the Models picker. Skip leaves the provider unchanged.
2. On Linux, continuing past Practice or skipping Welcome or Practice opens `settings/setup.rs`. On macOS, Setup shares the live Accessibility card with Help. The daemon publishes status while Settings is open. Only a click opens System Settings. Back restores practice text and focus.
3. How much help follows the permission sheet or Linux guide. Continue saves a changed choice through the Writing handler. Skip discards the preview. The final sheet uses `SettingsInfo::hotkeys()` and the General binding status.
4. Done or Skip returns to Help. Either finishes Linux setup, as does Skip on the assistance sheet. Closing earlier preserves the last Linux step and restores the saved choice on return. Late setup results must leave Continue available.

Mac Help always includes `mac-try-it`. It shares the editable sample and result with Practice and uses `SettingsInfo::keys` for the registered shortcut. Only the local callback reports a fix. After setup, `rewrite_page::update_download` publishes the installer’s `DownloadOffer` and progress. Only Download model and Retry download request `SettingsChange::DownloadLocalModel` there.

## Send Feedback

Help & Troubleshooting and the tray or menu bar open the same [feedback sheet](config.md#send-feedback).
The [feedback sheet](images/feedback/after.png) uses the Settings palette and replaces the sidebar until you close it.
Opening it again keeps the current draft. Cancel or Escape discards the draft before sending.
While the request runs, the sheet hides Send to prevent duplicate submissions.
The receipt belongs to this sheet. Closing Settings discards its reply channel.

## Practice

The daemon offers Fix to Settings first. Writing, onboarding and Mac Help keep text and `TextUndo` in the window. `Shell::on_practice` calls `gram::spelling::fix_practice_text` without desktop capture. [Linux Try it](linux-writes.md#settings-shortcut-test) is the sole exception to excluding gram’s fields from desktop actions.

On macOS, Rune queues Carbon activations and app updates in order. Open, close and focus changes mark the target immediately and queue an update to clear the mark. Drop a waiting Fix if its target changes. The next window poll checks the target again. Closing, changing the target or timing out cancels the press. A fresh press outside Practice can reach the editor.

`LiveSpelling` owns no field or engine. The window passes each edit and caret through `edit_at`. `Shell::on_practice_spelling` calls `gram::spelling::spell_practice_text` with `CorrectionPipeline::spelling_only` and the shared Dictionary. Drop stale results and withdraw the offer if the surrounding non-space run changes. `LiveSpelling::confirm` runs the callback again before Accept. `LiveSpelling::without_kept` filters paused results by occurrence. See [Practice](config.md#practice-in-writing) for protection and Undo rules.

## Tray and shutdown

`Shell::on_publish` derives `TrayState` from `SettingsInfo`. It contains only settings and setup status. No field text or app names enter the menu. `SettingsInfo::always_on_sends_to` supplies the destination for Quiet hints. Both hosts route clicks through `ControlHandler`. Sounds and Quiet hints use the Settings file lock. A failed save opens Settings with the error.

- Linux registers a `ksni` StatusNotifierItem on its own D-Bus connection. It waits for the panel and registers again after a restart. `TrayIcon::name` and the bundle icon directory support [Qt panel lookups](../assets/icon/README.md#tray-icon-names-and-qt-panels).
- Mac `status_item` creates, updates and removes the AppKit item on the main thread. It uses 1× and 2× template PNGs. Log `step=tray result=ok` only after creation of both item and menu. Startup failure logs `step=tray result=failed` and leaves the daemon running. See [tray behavior](config.md#tray-icon).
- Quit ends the command loop, stops the tray and local server and drops the control server before Rune exits. On Mac, `SIGTERM` and `SIGINT` also shut down the daemon. Queued creation skips cancelled requests. If creation began, the reply owns the handle and discards it if the worker left. Allow the main queue one second for removals. Linux uses `Restart=on-failure`.
