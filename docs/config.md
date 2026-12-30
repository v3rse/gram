# config.toml

Use [Settings](#the-settings-window) to change a preference, or edit the file directly. See [Shortcuts](#shortcuts-hotkeys), [Labs](#labs) and the [diagnostic log](#diagnostic-log).

In the tester, `[corrections] engine = "provider"` runs as `local_llm`.
Local AI (`local_llm`) is the default. Older profiles with `[corrections] engine = "fast"` also load as `local_llm`. The tester ignores `[rewrite]` keys `provider`, `endpoint` and `model`, even for servers on localhost. It uses `local_model` and `idle_minutes`.
Startup and reload preserve these provider settings.
Settings edits change only the requested preference. For example, changing Sounds preserves the saved engine, model and endpoint.
The provider controls and key settings below apply only to development builds with `--no-default-features`.
Explicit reset still removes settings when requested. The tester leaves the old secrets file and system credentials alone.

`~/.config/gram/config.toml` is the source of truth for gram's settings. The daemon reads it at start and reloads after saves without a restart. It watches the folder so editors that replace the file work too. The watcher waits for changes without polling.

| | Linux | macOS |
| --- | --- | --- |
| File | `$XDG_CONFIG_HOME/gram/config.toml` if `XDG_CONFIG_HOME` is an absolute path, else `~/.config/gram/config.toml` | `~/.config/gram/config.toml`. `XDG_CONFIG_HOME` is ignored |
| File events | inotify, after a finished write or rename | FSEvents, after the folder is quiet for 100 ms (1 s at most) |

For every user-visible default, timer, timeout, and whether each setting tunes live here or needs a rebuild, see [defaults-inventory.md](defaults-inventory.md).

```toml
# Optional saved Blocklist. Leave it out to use all current defaults.
blocklist = [
  "keepassxc", "org.keepassxc.keepassxc",
  "1password", "com.onepassword.onepassword",
  "bitwarden", "com.bitwarden.desktop",
  "com.1password.1password", "com.agilebits.onepassword7",
  "com.apple.Passwords", "com.apple.keychainaccess",
  "in.sinew.Enpass-Desktop",
]

# Built-in IDs already considered for this saved list.
blocklist_defaults = [
  "keepassxc", "org.keepassxc.keepassxc",
  "1password", "com.onepassword.onepassword",
  "bitwarden", "com.bitwarden.desktop",
  "com.1password.1password", "com.agilebits.onepassword7",
  "com.apple.Passwords", "com.apple.keychainaccess",
  "in.sinew.Enpass-Desktop",
]

# Words gram treats as correct and never changes (the Dictionary). Stored lowercase.
dictionary = ["gram", "hyprland"]
```

```toml
[general]            # Settings → General; update_check is in Help & Troubleshooting. Launch at login defaults to on for Linux and off for macOS.
launch_at_login = true
sounds = true
update_check = true   # daily check; a new version installs only when you click Install

[telemetry]          # Settings → Privacy & Apps
enabled = false      # gram generates install_id only after opt-in

[appearance]         # Settings → Theme
theme = "cobalt"     # "cobalt" (default), "graphite" or "ember"

[corrections]        # Settings → General (Correction engine in development builds)
engine = "local_llm" # Local AI by default, or "provider" for Bring your own AI in development builds

[always_on]          # Settings → Writing (How much help, Pause before checking)
enabled = false
pause_ms = 700       # 500, 700 or 1200; anything else is an error

[live_spelling]      # Practice in Writing, other apps in Labs
practice = false     # Live spelling in Try it here
other_apps = false   # Spelling in other apps (Linux, display only)

[labs]               # Settings → Labs
peek_before_fix = false
click_to_revert = false
pre_checked_checklist = false
instant_spelling_only_fix = false
warm_up_on_startup = false
speculative_decoding = false
```

Settings → Personal Dictionary adds and removes `dictionary` words. gram stores each word in lowercase.

## Orb and pop-up theme

Open **Settings → Theme** to choose a finish. The whole window and any open writing pop-up change as soon as gram saves your choice. When you run setup again, the welcome screen and each step use the same finish.

The sample Review card shows the working orb for 2.2 seconds, then the resting orb. Select the same finish again to replay the working animation. The preview pauses when you search or switch windows.

| `[appearance] theme` | Settings and setup | Orb and pop-ups |
| --- | --- | --- |
| `"cobalt"` · [Light](images/theme/cobalt-light.png) · [Dark](images/theme/cobalt.png) | Blue controls on white or navy. | A reflection drifts across the blue pixel orb at rest. During checks and Rewrite, light circles the cross. Cards use translucent navy glass. This is the default finish. |
| `"graphite"` · [Light](images/theme/graphite-light.png) · [Dark](images/theme/graphite.png) | Charcoal controls on cool gray in light mode, silver on carbon in dark mode. | Light travels diagonally across the titanium grid at rest. Waves replace the grid during checks and Rewrite. Cards are matte charcoal. An amber ring pulses once when a Quiet hint appears or you switch an open hint to Graphite. Errors show a crimson warning. |
| `"ember"` · [Light](images/theme/ember-light.png) · [Dark](images/theme/ember.png) | Crimson accents on warm white or matte black. Warnings use amber. | The crimson lens glows slowly at rest. During checks and Rewrite, it pulses faster and opens wider. Cards have a black top with a red highlight above a charcoal body. Errors show an amber exclamation mark inside a broken ring. |

Reduced motion keeps the orb and the hint ring still, including in the preview. High contrast gives pop-ups a solid background, black and white borders and no outer shadow.
Settings and setup follow the system light or dark mode. High contrast keeps the selected accent on a black or white background.

## Labs

Labs contains optional experiments. They are off by default and can change or disappear.
To try [Peek before Fix](review.md#peek-before-fix), turn it on in Settings → Labs or set `peek_before_fix = true`.
The daemon applies the change without a restart. Turning it off dismisses a pending preview.

Turn on **Pre-checked checklist** or set `pre_checked_checklist = true` to open Peek with every change selected.
This works even when `peek_before_fix` is off. Uncheck changes to skip them. Press Fix again to apply the rest in one write.
Changing either preview switch closes a pending preview.

Turn on [Click to revert](review.md#click-to-revert) or set `click_to_revert = true` to undo individual changes after Fix.
This extends the Undo window for a fully read field from four to seven seconds.
Turning it off disables clicks immediately and keeps the existing Undo shortcut until its deadline.
Both switches work without a restart. They leave the Review shortcut and Settings practice unchanged.

Turn on **Instant spelling-only Fix** or set `instant_spelling_only_fix = true` to check spelling offline on Linux and macOS.
Fix uses the built-in Harper checker. It skips model downloads and AI requests, including checks for homophones.
For example, Fix changes “We was near teh park” to “We was near the park”.
Your Personal Dictionary, Protected text, Peek and Undo still apply.
Review and Quiet hints keep using the selected Correction engine. Quiet hints shows the Review shortcut for the full list.
Changing the switch clears the hint count and closes any pending Fix preview without a restart.
If Fix is running, gram stops before the next write. You can still undo the changes it already made.

Turn on **Warm up local model at startup** or set `warm_up_on_startup = true` to load the selected model in the background.
gram does this when it starts and when you turn the switch on. It skips missing files and never starts a download.
The usual [idle timeout](#correction-and-rewrite-settings) still applies. Turning the switch off leaves the current model in memory until it goes idle.

Turn on **Speculative decoding** or set `speculative_decoding = true` to try `ngram-simple` on the [local server](rewrite.md#local-provider).
Neither switch changes a remote Provider.

## Reliability stats

Sharing is optional. It starts off for both new and existing profiles.

```toml
[telemetry]
enabled = false
```

Turn on **Share anonymous reliability stats** in Welcome or Settings → Privacy & Apps.
Linux `gram setup` asks separately. Enter, no answer and `--yes` leave sharing off unless you already enabled it.
On macOS, Setup uses the Welcome switch.

gram sends outcomes for Fix, Review, Rewrite, Quiet hints, Undo and model downloads.
Each event includes time, latency, edit count, fixed error codes, editor category and model tier.
The batch includes gram and OS versions, architecture and a random installation ID. Your text, app names and Dictionary stay out of these stats.
See [all fields and limits](adr/0016-opt-in-reliability-telemetry.md).

The daemon saves `install_id` as a UUID v4 only after opt-in. If you set `enabled = true` without a valid ID, the watcher creates one.
**Reset anonymous ID** starts a new ID. Switching off in Settings removes it.
Both actions clear pending events and the preview. Neither can recall a sent request.
An invalid file suspends sharing until the settings are valid again.

**Preview last event** shows the last recorded JSON event, even if delivery fails. The preview and queue stay in memory.
The default destination is `https://gram.nanaadane.dev/api/telemetry`.
Set `GRAM_TELEMETRY_ENDPOINT` in the daemon environment to override the full URL. Use HTTPS or HTTP on numeric loopback for isolated tests.

## Send Feedback

Choose **Send Feedback** in Settings → Help & Troubleshooting, the Linux tray or the Mac menu bar.
Choose Bug, App compatibility, Idea or Other. Enter 5 to 4000 characters. Do not paste private text or passwords.
Leave the email field blank unless you want a reply or a fix notification.

**Attach diagnostic summary** starts on for each report. It adds the Accessibility check status and up to 30 recent events from `gram.log`.
Gram keeps timestamps, levels, event names and fixed codes. It removes app and toolkit names, free-form labels and text lengths.
Choose **Preview attached diagnostics** to inspect the full JSON before sending.
Clear the checkbox to omit the status and events. **Preview report** still shows the exact request.

Every report includes the Gram version, OS, OS version, architecture, model tier and a random ID.
With [reliability stats](#reliability-stats) on, Gram uses the same ID. A report can then link your message and email to those stats.
Otherwise Gram creates a fresh ID for this report. Sending feedback never turns on reliability stats.

Only **Send** submits the report. Gram shows the report ID after confirmation.
If delivery fails or times out, **Copy report** copies the submitted JSON, including the message and any email address.
Review it before you share it. Gram does not save a draft or retry automatically.

Gram posts up to 64 KiB of JSON to `https://gram.nanaadane.dev/api/feedback` with the header `X-Gram-Schema: 1`.
The [v1 report](../crates/gram/src/feedback.rs) includes `schema_version`, `install_id`, `app_version`, `os`, `os_version`, `arch`, `model_tier`, `category` and `message`.
An empty `contact_email` or an unchecked `diagnostics` attachment appears as `null`. The attachment contains `permissions` and `recent_log_lines`.
For isolated tests, set `GRAM_FEEDBACK_ENDPOINT` in the daemon environment to the full URL of a numeric loopback listener.

## Blocklist upgrades

The Blocklist lists apps that gram never reads. In Settings → Privacy & Apps → Pause gram in an app, type an app ID or pick an open window. gram reads the window list only when you press the button. Matching uses the whole platform ID and ignores case. Keep each bundle ID that you want to block.

When you save a Blocklist change in Settings, gram writes the effective list to `blocklist` and records the built-in IDs in `blocklist_defaults`. On upgrade, gram adds built-in IDs that are missing from both lists. An ID that appears only in `blocklist_defaults` stays unblocked. Password fields always stay protected.

For older saved lists, gram treats the first six IDs in the example as already considered. An older list can omit a later ID because gram had yet to ship it or because you removed it. gram restores those protections when the file has no record of the choice. This also applies to an older empty list. Privacy & Apps shows a note when gram adds these protections. Remove an app there to keep it unblocked.

If you edit the file directly, add an app ID to `blocklist` to block it. To unblock a built-in ID, remove it from `blocklist` and list it in `blocklist_defaults`. To start with all other defaults, copy both example arrays first. To unblock all current defaults, set `blocklist = []` and keep every current built-in ID in `blocklist_defaults`. Future defaults can still apply.

Reading the file keeps its contents as written. Other Settings changes leave both lists alone. If you roll back after a Blocklist save, the older version reads the effective list saved at that point. If you roll back before that save, it reads the previous list without any protections that this upgrade added in memory.

The macOS defaults include 1Password 7 and 8, Apple Passwords, Keychain Access, Bitwarden, KeePassXC, and Enpass. The macOS IDs are based on vendor documentation and publicly reported app metadata: [1Password deployment](https://support.1password.com/deploy-1password/) and [1Password 7 diagnostics](https://support.1password.com/diagnostics-privacy/), [community-reported Apple Passwords Info.plist](https://github.com/f/awesome-deeplinks#passwords), [community-reported Keychain Access Info.plist inventory](https://github.com/wazuh/wazuh/issues/10401), [Bitwarden build settings](https://github.com/bitwarden/desktop/blob/master/electron-builder.json), [KeePassXC Info.plist](https://github.com/keepassxreboot/keepassxc/issues/8454), and [Enpass support](https://www.enpass.io/master-password-not-working/).

## Correction and Rewrite settings

AI checks for Fix, Review and Quiet hints include [commonly confused words](rewrite.md#correction-requests) by default.
Older profiles can keep `[labs] catch_homophones = true` or `false`. Both values have the same effect as omitting the key.
Settings preserves the old value when you save another preference.

See [Correction requests](rewrite.md#correction-requests) for sentence boundaries, output limits and the rate-limit cooldown.

```toml
[rewrite]            # Settings → Models; see rewrite.md
provider = "local"   # the default; "openai", "google", "openrouter", "ollama", "llama_cpp", "anthropic" or "opencode"
endpoint = ""        # empty (the default) uses the Provider's default endpoint; "local" and "opencode" ignore it
model = ""           # empty by default; set the model name your Provider accepts; "local" ignores it
local_model = "fast" # "fast", "balanced" or "accurate"
idle_minutes = 15    # local model only: unload it after this long unused; 0 never unloads
```

`local_model` selects the [local model tier](rewrite.md#local-provider) for both local Rewrite and Local LLM Corrections.
This setting accepts only the three lowercase names. It cannot specify a file, URL or external Provider.
Choosing a tier leaves `[corrections] engine` unchanged. Saving the engine as Local AI writes `local_llm`, even if the old file said `fast`.

`idle_minutes` applies to the local model that gram runs on your machine. It covers both the local Rewrite Provider (`provider = "local"`) and the Local LLM Correction engine (`[corrections] engine = "local_llm"`), whichever Rewrite Provider is chosen. Changing the timeout applies to the time since the last local request. It never starts a server. The timeout does not unload a model on another server, such as a remote API or an Ollama or llama.cpp server you run yourself.

Set Idle unload in Settings → Models. In development builds, enter provider keys there too. A key in this file has no effect. See [provider keys](rewrite.md#provider-keys) for environment overrides, system keyrings and private file storage.

With `provider = "opencode"`, the Model row says the model is optional and shows **OpenCode's default model** when the field is blank. Enter a `provider/model` name if you want to override the default. See [rewrite.md](rewrite.md).

Settings applies the selected change and keeps your other settings and their comments. A successful save wakes the same daemon watcher used for hand edits, tray toggles and CLI changes. The watcher reads the file as it exists at that point, and Settings shows the result once the daemon applies it. A save notification arriving late cannot put an older copy of the settings back into force.

`launch_at_login` controls the `gram.service` systemd user unit on Linux and the `SMAppService.mainApp` login item on macOS. The default is on for Linux and off for macOS. Settings → General enables or disables launch at login and does not start or stop a gram that is already running. On Linux, the installer enables the unit. The [active install](architecture.md#linux) is at `~/.local/share/gram/versions/current`. `gram doctor` prints that path.

- A missing file, or a missing key, means the default.
- If gram cannot read or validate the file, it keeps the last good settings in force or uses the defaults on startup. Settings shows the error without quoting the file.
- Keys gram does not know are ignored and kept when gram saves the file.
- Settings saves replace `config.toml` atomically, so a symlinked `config.toml` becomes a regular file; symlink the `~/.config/gram` directory instead if you manage dotfiles with symlinks.

## Shortcuts (`[hotkeys]`)

```toml
[hotkeys]                # Hyprland example. See below for macOS defaults.
fix = "Super+."
review = "Super+Shift+."
rewrite = "Super+Alt+."
```

Three global shortcuts start the actions: `fix` (Apply-and-undo), `review` and `rewrite`. Each value is one chord: modifiers, `+`, and a key. For example, `Super+Shift+.`

Where gram cannot catch keys in a field, the same three shortcuts answer an open Review: `fix` accepts, `review` skips and `rewrite` closes. See [`review.md`](review.md#keys).

- Modifiers: `Super`, `Ctrl`, `Alt`, `Shift`. Aliases such as `cmd`, `control` and `option` also work.
- Key: a letter or digit, a function key from `F1` to `F24`, or a name such as `period`, `Space` or `PageDown`.
- Case and spaces do not matter. `super+alt+period` reads as `Super+Alt+.`.
- A chord needs `Super`, `Ctrl` or `Alt` with its key. Function keys are the only exception, within the reserved chords below.

A missing key uses its default. Each shortcut backend has its own defaults and reserved chords.

| Action | Hyprland | XDG portal (planned) | macOS |
| --- | --- | --- | --- |
| `fix` | `Super+.` | `Ctrl+Alt+.` | `Ctrl+.` |
| `review` | `Super+Shift+.` | `Ctrl+Alt+Shift+.` | `Ctrl+Shift+.` |
| `rewrite` | `Super+Alt+.` | `Ctrl+Alt+,` | `Ctrl+,` |

The Hyprland and portal rules are in `crates/gram-linux/src/hotkeys.rs`. The macOS rules are in `crates/gram-macos/src/shortcuts.rs`.

gram refuses these chords on Linux:

- A chord gram cannot bind, such as one with no key or an unknown key name.
- Chords that apps or the system rely on: `Esc`; `Tab` with `Alt`, `Super` or `Ctrl`; `F1` to `F12` alone; `Alt+F4`; `Ctrl+Alt+Delete` and `Ctrl+Alt+F1` to `F12`; `Ctrl` with `A`, `C`, `V`, `X`, `Y` or `Z`; and `Ctrl+S`, `Ctrl+W` or `Ctrl+Q` without `Shift`.

On macOS, gram reserves these chords and keys:

- `Cmd` with `A`, `C`, `V`, `X`, `Y` or `Z`, with or without `Shift`.
- `Cmd+S`, `Cmd+W`, `Cmd+Q`, `Cmd+H`, `Cmd+M`, `Cmd+.` (Cancel), and `Cmd+Space` (Spotlight).
- `Esc`, `Tab` with `Option`, `Cmd` or `Ctrl`, `F1` to `F12` alone, and `Option+F4` with or without `Shift`.
- `Print` and `F21` through `F24`, which Rune cannot register through Carbon.

Rune registers the chords at startup. macOS can refuse a chord already in use.

On macOS, the file names letters, digits and punctuation by their physical US key positions. The recorder saves that position. Settings shows the key for your current layout when macOS supplies it. For example, on Dvorak, press `Ctrl+V` for the default Fix shortcut. Its position is `Ctrl+.` in the file.

When you switch layouts, gram checks the shortcuts it loaded at startup. It keeps valid shortcuts active and releases any that now match a reserved command. For example, a saved `Cmd+E` on US QWERTY would take `Cmd+.` on plain Dvorak. Gram releases it so the app can use Cancel. Switch back to US and gram tries to register it again. Settings shows which shortcuts are active. Switching layouts does not change the file or apply pending edits.

If macOS cannot release a shortcut, gram stops running the action and tries again automatically. The key may still be unavailable to other apps. Settings → General shows which key is affected. Quit gram to release it immediately if the warning persists.

An app can also use a shortcut that macOS lets gram register. [Final Cut Pro](https://support.apple.com/guide/final-cut-pro/ver39727e41/mac) uses `Ctrl+.` and `Ctrl+,` to move markers. [Logic Pro](https://support.apple.com/guide/logicpro/lgcp02bf31b6/mac) uses all three shortcuts for navigation. If you need those commands, change gram's shortcuts in Settings → General and restart gram.

Two actions cannot share a chord. Settings rejects a shortcut that another action uses.

On macOS, gram keeps saved shortcuts when the defaults change. If a saved shortcut takes another action's new default, that action keeps its previous shortcut with Option. For example, with only `review = "Ctrl+."` in the file, Fix uses `Ctrl+Option+.` and Rewrite uses `Ctrl+,`. This also applies to hand edits. gram leaves the file unchanged. If both actions specify the same chord or the previous shortcut is also taken, the file is invalid.

An invalid value rejects the whole file, as any other invalid setting does. The daemon keeps the last good settings. Linux Setup and macOS startup skip shortcut registration if the file is invalid.

### Changing a shortcut in Settings

Settings → General shows one row for each action. Press **Change**, then press the new chord. Hold `Super`, `Ctrl` or `Alt` with the key. Function keys are the exception: `F13` to `F24` work alone, and `Shift` with a function key works. `F1` to `F12` alone are refused, and some modified function keys are reserved too, such as `Alt+F4` and `Ctrl+Alt+F1` to `F12`. `Esc` cancels. A plain `Tab` leaves the recorder. A refused chord keeps the recorder open and says why.

The recorder only sees keys that reach the Settings window. It cannot see a chord the desktop already holds, including gram's own shortcut once it is bound. Use another chord in that case.

Each row says whether your system uses the shortcut: "Active on your system.", "Your system still has … bound.", or "Not set up on your system." If Hyprland does not answer, each row says gram cannot check, and Apply is hidden until it answers.

On macOS, restart gram to register saved shortcuts. If a row still says "Not set up on your system.", choose another chord.

**Apply to Hyprland** appears when a saved shortcut is not live yet. It rewrites gram's own `~/.config/hypr/gram.lua` and reloads Hyprland (`hyprctl reload`). The click is your consent. gram never edits your own files, such as `hyprland.lua`. Apply refuses, and changes nothing, when:

- `hypr/gram.lua` has edits gram did not make.
- The shortcuts in `config.toml` change while Apply is checking. Apply them again.
- Another Hyprland bind already uses a chord you changed. The message names it. A clash on a shortcut that already works stays a Setup warning.
- gram's keys were never set up. Run Fix on Keys in Settings → Help & Troubleshooting first.
- Your Hyprland config is an unmanaged `hyprland.conf`. Copy the bind lines from Settings → Help & Troubleshooting instead.

**Your edits to `hypr/gram.lua` are kept.** gram keeps a copy of the exact bytes it last wrote, in `~/.local/share/gram/hypr-gram.lua.written`. Apply, Setup's Fix Keys and `gram reset` rewrite or delete `gram.lua` only when it still matches that copy byte for byte. Any difference counts as your edit, including one changed shortcut or an added or removed line. A file without a matching copy is yours, even if it reads exactly as gram would write it. The one exception is an install from before this copy existed: with no copy at all, a `gram.lua` that is exactly the default file gram wrote then is recognised. If you edit the file while gram is asking to replace or remove it, gram leaves it and says so.

When the file has edits:

- The Keys card in Settings → Help & Troubleshooting says so and offers no Fix button.
- Apply refuses and leaves the file as it is.
- `gram reset` keeps the file. It says that removing gram's `require` line from `hyprland.lua` stops Hyprland loading your binds in that file on the next reload.

To go back, move your own binds to `hyprland.lua`, delete `hypr/gram.lua`, then run Fix on Keys. Set gram's shortcuts in Settings or in `[hotkeys]`, not in `gram.lua`.

**Copy bind line** appears on each row when gram's installed binary is found. It copies a Hyprland Lua bind for that shortcut. Use it if you keep your own binds. Keep the bind's description, because gram finds its binds by it.

**Restore default shortcuts** appears when a shortcut differs from its default. It removes `[hotkeys]` from the file. Other settings stay. On Linux, `gram reset` also removes the custom shortcuts after it asks. On macOS, reset clears the full configuration.

A hand-written Hyprland bind needs its description so gram can find the shortcut for error messages.

```lua
hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("gram trigger rewrite"), { description = "gram rewrite" })
```

On macOS, `host::shortcuts` registers physical chords through Carbon. `mac_shortcuts` rechecks the layout before dispatch and on input source changes. It releases conflicts by ID, retries missing bindings and redraws Settings even when only key labels change. Fallback Review hints start empty and show only registered shortcuts. Captured Return, Shift+Return and Esc stay fixed.

If Carbon cannot release a binding, gram hides its hint and retries on the main queue. The delay grows to five seconds. A refresh or shutdown cancels the previous retry. Settings reports the failure until release succeeds or the chord becomes valid again.

## Sounds and `gram mute`

gram plays a short sound when a Fix starts (the busy orb opens), when it is done (Corrections applied, a Review finished with changes, or a Rewrite accepted) and when it fails (the error capsule). Notices such as "Nothing to fix" are silent. The sounds are gram's own; see `crates/gram/assets/sounds/README.md`.

Turn them off with the Sounds switch in Settings → General, by setting `sounds = false`, or with `gram mute`. `gram mute` flips the setting, writes it to `config.toml` and prints the new state (`Sounds muted` or `Sounds on`). With the daemon running, it asks the daemon to do the flip; without one, it edits the file itself. Either way the read and the write happen under one lock, shared with Settings saves, so two flips at once never undo each other. The daemon applies the change at once, drops any sound still waiting to play, and an open Settings window shows it. gram gives `gram mute` no key. Bind it yourself if you want one, for example `hl.bind("SUPER + ALT + M", hl.dsp.exec_cmd("gram mute"))`.

On Linux, sounds play through PipeWire's `pw-play` (the `pipewire-audio` package); if it is not installed, gram prints one line to the daemon's log and stays silent. On macOS, sounds play directly from the in-memory WAV through `AVAudioPlayer` (`AVFAudio`). On both platforms, playback runs on its own thread, so a slow or stuck audio server never delays the capsule.

## Tray icon

The daemon shows an icon in the desktop's top bar or tray: StatusNotifierItem on Linux (for panels such as Waybar and Omarchy's Quickshell bar, which paint it in the bar's foreground colour) and an `NSStatusItem` template icon on macOS (rendered automatically for light and dark menu bars). It has no key in `config.toml`.

If AppKit does not start the menu bar item within five seconds, the daemon keeps running and logs a tray failure. Restart the daemon to try again.

The icon has three states:

- **Needs setup.** The orb has an exclamation point. A setup check failed the last time gram ran it. gram runs the checks when it starts and while Settings is open.
- **Muted.** The orb is hollow. Sounds are off and Setup checks pass.
- **Active.** The orb is filled. Sounds are on and Setup checks pass.

On Linux, click the icon to open Settings; on macOS, clicking the icon opens its menu. The menu has these items on both platforms:

- **Open Settings**, or **Open Settings (setup needed)** while a check is failing. While a check is failing, Settings shows **Help & Troubleshooting**, also when the window is already open.
- **Quiet hints** flips `[always_on] enabled`. If checks would go to a remote Provider, the item names it, for example **Quiet hints (sends text to Anthropic)**. The name follows the settings in force, also while the keyring is locked or a key cannot be read. If you change where Corrections go during an Always-on check, gram drops that check and checks again after you next pause. Text that already left stays sent.
- **Mute sounds** or **Unmute sounds** does the same as `gram mute`.
- **[Send Feedback](#send-feedback)** opens the feedback sheet in Settings.
- **Quit gram** stops the daemon cleanly (removing its macOS control socket and stopping any supervised `llama-server`). On Linux it stays stopped until you next log in, open gram from your app launcher, run `gram settings`, or run `systemctl --user start gram`; on macOS, `gram settings` starts it again.

On Linux, as with any StatusNotifierItem, other programs in your desktop session can read this menu and choose its items over D-Bus. It holds settings only, never your text.

If gram cannot save a change because `config.toml` is not valid, it leaves the file alone and opens Settings, which shows the error.

## The Settings window

`gram settings` (and the launcher entry, `data/gram.desktop`) opens the Settings window through the running daemon. If the daemon is stopped, it starts `gram.service` on Linux or the daemon on macOS, waits for it, and then opens Settings. Closing the window destroys it.

On macOS, the Settings sidebar, page titles and onboarding sheets start below the window controls.
The sidebar groups settings by section.

| Section | What it holds |
| --- | --- |
| General | Launch at login, sounds, the three shortcuts and **Config file**. Development builds also show the Correction engine. |
| Writing | Choose **Only when asked** (the default) or **Quiet hints** for full checks. Choose a pause of **Short** (500 ms), **Normal** (700 ms, the default) or **Long** (1200 ms) with Quiet hints. Try spelling in the practice field. |
| Models | Local model selection, downloads, disk usage, deletion, idle unload and where to choose the Rewrite tone. Development builds also show the provider and its connection settings. |
| Theme | [Orb and pop-up theme](#orb-and-pop-up-theme) and a live preview. |
| Personal Dictionary | The Dictionary words. |
| Privacy & Apps | Privacy rules, **Pause gram in an app** (the Blocklist) and [reliability stats](#reliability-stats). |
| Labs | [Writing and local model experiments](#labs), including [Spelling in other apps](#spelling-in-other-apps-on-linux) on Linux. |
| Help & Troubleshooting | Setup status, **Run setup**, the Mac practice field and local model download, [Send Feedback](#send-feedback), the `gram report` command to copy, updates, version, licences and credits. |

Search for `config file` and press `Enter` to see the path at the bottom of [General](images/theme/general.png). Choose **Open folder** to open the folder that holds `config.toml`.

When gram sends text to a remote Provider, **Models** and **Writing** name the Provider and explain when it receives text. **General** also shows the notice for Corrections next to the engine choice.

Onboarding starts its assistance preview from your saved choice. **Only when asked** is the default for a fresh profile. **Continue** saves a changed choice to `[always_on].enabled`. **Skip** or closing the window discards the preview choice. You can change this setting later in **Writing**.

On [first launch](shell.md#settings-and-first-launch), Setup opens Welcome. Later, `gram setup` or opening `gram.app` on macOS opens Help & Troubleshooting. A failed setup check also opens Help. Otherwise `gram settings` and the Linux launcher open General. `gram settings` takes no section name.

Type in **Search settings** in the sidebar. Search matches names, descriptions and related words across all sections. For example, `hotkey` finds **Shortcuts**. Search for `rewrite`, `tone`, `qwen` or `idle unload` to go to **Models**. Each result names its section. Choose a result to open the section and go to that setting. Search shows settings that are available with your current choices.

`Tab` and `Shift+Tab` move between controls. From the search box, press `Down` to focus the first result, then use the arrow keys and `Enter` to choose one. Matches in setting titles appear before matches in descriptions or keywords. `Enter` in the search box opens the first result. **Clear search** and `Esc` return focus to the section you were in. The section tabs share one stop. Use the arrow keys to change sections and `Space` to press a focused control.

Search uses public labels and descriptions. It does not read Dictionary words, app names, or keys. Search text stays in the Settings window and is never added to logs or reports.

Text in Settings has a contrast of at least 4.5:1. Settings follows the system's light or dark mode, and uses a high-contrast palette with a GTK `HighContrast` theme on Linux, **Increase contrast** on macOS, or `GRAM_HIGH_CONTRAST=1`.

Help & Troubleshooting shows the version, the licence (Apache-2.0) and the credits.
The credits name Harper and Rune. `gram licenses` prints the project notices and the licenses of the packages in the build.
Linux bundles include the same output in `share/THIRD_PARTY_LICENSES.txt`. See [release checks](correction-assets.md#release-checks).

### Spelling in other apps on Linux

In **Settings → Labs**, turn on **Spelling in other apps** to see one suggestion beside a word you finish with a space or punctuation. For example, **teh → the** suggests a spelling. Correct the word in the editor or keep typing. The suggestion takes no clicks or keys. It disappears after three seconds or sooner if you type, move the caret, select text, change fields or turn the option off.

The setting defaults to off for new and existing profiles. It works independently of **Live spelling** in Practice and **Quiet hints**. Only the built-in English spelling engine checks the word. The Dictionary, Protected text, password and Blocklist rules still apply. If gram cannot read the word or place the suggestion reliably, it stays quiet.

**Quiet hints** still runs the full check at the selected pause with the configured engine. It replaces the suggestion. Ignoring a suggestion never rejects it. The Fix shortcut starts the usual Fix. It does not accept just that word. Review and Rewrite also keep their usual behavior. These commands can still [change text](linux-writes.md#spelling-suggestions-and-manual-edits).

### Practice in Writing

Open **Writing → Try it here**. **Only when asked** waits for **Check now** or Enter. **Quiet hints** uses your chosen pause to show how many fixes are ready. Choose **Fix**, press Enter, or press your Fix shortcut with the field focused to apply the suggestion. Choose **Undo** or press Ctrl+Z (Cmd+Z on macOS) in the field to restore the previous text. **Reset** restores the sample.

### Live spelling

Live spelling is an experiment for this field only. It is off by default, also for existing profiles, and saves `[live_spelling] practice`. When it is on, finishing a word with a space or with `. , ! ? ; : )` or a closing double quote runs the built-in spelling engine on your computer. The word is what the engine treats as one: letters, with apostrophes only between them, so `'teh'` and `2teh` are both the word `teh`.

A misspelled word shows one suggestion, such as **teh → the**. Nothing changes until you choose **Accept** or press Enter. **Keep** or Esc leaves the word as typed, and later checks, including the paused check, do not propose that same edit at that occurrence again. Other corrections still come through. The same word elsewhere is still checked. After you accept, **Undo** or Ctrl+Z (Cmd+Z on macOS) restores the word while the fix is unchanged, and the restored word counts as kept. Live spelling does not ask again about a word it already checked that has not changed; the paused check and **Check now** still check the whole text.

An offer you do not answer is not a Keep: with **Quiet hints**, it holds the paused check for one more pause, then the paused check runs, replaces the offer and counts that word. Changing the text around an offered word, such as turning `teh.` into `teh.com`, withdraws the offer.

Accept checks the current text again first and writes nothing if the word is now Protected text, such as inside a finished code span, or a Dictionary word. Undo likewise refuses once the fixed word, or the word it would restore, is Protected text with the current Dictionary, or the text around it changed; then the **Undo** button is hidden and Ctrl+Z goes to the field as usual.

With **Quiet hints**, **Undo** stays beside the count and **Fix** while the paused check has fixes waiting, and it stays beside a later suggestion too. With **Only when asked**, **Check now** stays available while a suggestion is open; it withdraws the suggestion without keeping the word and checks the whole text. Words in quotes or next to digits, such as `'teh'` or `2teh`, can be kept and undone like any other word. Your Fix shortcut also accepts an offer, and its reply names no words from the field.

Turning off Live spelling restores the earlier behavior: it forgets kept words and drops any check result that may have left them out (a count, **Nothing to fix** or a failure), so **Quiet hints** checks again after the pause without more typing and **Only when asked** shows **Check now** and waits for you. A full **Fix** already applied keeps its **Undo**, and the outcome of that **Undo** stays. The **Undo** for an accepted live suggestion goes with live spelling; Ctrl+Z then reaches the field as usual. It never changes text in other apps and never sends text to a Provider.

Practice and Live spelling use the built-in spelling engine on your computer, even when Corrections in other apps use a remote Provider. The practice text stays in the window. The Writing practice and search fields stay out of desktop Correction and Rewrite requests.

## Diagnostic log

By default, gram logs `info`, `warn`, and `error` events. On Linux it uses `~/.local/state/gram/gram.log` or `$XDG_STATE_HOME/gram/gram.log`. On macOS it uses `~/Library/Logs/gram/gram.log`. Set `GRAM_LOG` in the daemon's environment before it starts to change the minimum level. The levels are `trace`, `debug`, `info`, `warn`, and `error`, from most to least detail. For example, `GRAM_LOG=trace gram daemon` includes every level.

For a `replace` event, `count` is the number of confirmed edits.
Partial and unconfirmed writes include a reason such as `reason=selection_timeout`.
A macOS `refused` event before the first edit can include `reason=text_mismatch`,
`reason=selection_mismatch` or `reason=focus_lost`. The logger and `gram report` accept only
[fixed reason codes](../crates/gram-core/src/logline.rs). These codes contain
no field text, app names, word counts, lengths or offsets.

The tester logs `inference` events with `backend=local`. Reports omit old `provider` events. Development builds use `provider` and name the provider. Neither build logs the passage, key, model name or endpoint.

`result=started` marks dispatch after validation, local startup or the OpenCode identity check. Earlier cancellation leaves no start line. Local Rewrite logs only the first line request, so the log does not reveal the line count.

For a partial or unconfirmed write, Core uses `ReplaceOutcome.reason` when available. Otherwise it maps the platform error to a fixed code.
