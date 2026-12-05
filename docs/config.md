# config.toml

`~/.config/gram/config.toml` (or `$XDG_CONFIG_HOME/gram/config.toml`) is the source of truth for gram's settings. The daemon reads it at start and applies every edit as soon as it is saved. No restart. It watches the folder with inotify, so it uses no CPU while the file is quiet; an editor that saves by replacing the file works too.

```toml
# Apps gram never reads (the Blocklist). Match the app's platform ID, ignoring case.
# Leave the key out to use the built-in list. An empty list blocks nothing
# (password fields are still never read).
blocklist = ["keepassxc", "org.keepassxc.keepassxc"]

# Words gram treats as correct and never changes (the Dictionary). Stored lowercase.
dictionary = ["gram", "hyprland"]
```

```toml
[general]            # Settings → General. A missing launch_at_login means on.
launch_at_login = true
sounds = true
update_check = true   # daily check; a new version installs only when you click Install

[corrections]        # Settings → General (Correction engine)
engine = "fast"      # "fast" (built-in offline tagger + spelling), "local_llm" (Qwen3.5-0.8B), or "provider" (Settings → Rewrite)

[always_on]          # Settings → Always-on
enabled = false
pause_ms = 700       # 500, 700 or 1200; anything else is an error
```

Settings → Dictionary adds and removes `dictionary` words (one word each, stored lowercase). Settings → Privacy edits `blocklist`: type an app's class, or pick an open window (gram reads the window list only when you press the button). The first Blocklist edit writes the built-in list into the file with your change. Both take effect as soon as the file is saved.

The Local LLM and Rewrite provider tiers cap Correction output on providers that accept a request limit. When a provider rate-limits Fix or Review, gram shows **"Correction rate-limited"**. After a rate-limited Always-on check, gram skips checks for 30 seconds for the source that returned the rate limit (the Correction engine, or its Rewrite provider, model and endpoint) and resumes on a later typing pause. See [Correction requests](rewrite.md#correction-requests).

```toml
[rewrite]            # Settings → Rewrite; see rewrite.md
provider = "local"   # the default; "openai", "google", "openrouter", "ollama", "llama_cpp", "anthropic" or "opencode"
idle_minutes = 15    # local Provider only: unload the model after this long unused; 0 never unloads
```

Settings → Rewrite chooses the Provider, the endpoint and model name, and the idle-unload time. It also takes an API key for a Provider that needs one. The key is not written here. gram stores it in the system keyring, or, when no keyring is available, in a file only your user can read (`secrets`, mode `0600`, next to this file). `GRAM_<PROVIDER>_API_KEY` overrides that stored key. A key typed into this file is ignored.

With `provider = "opencode"`, the Model row says the model is optional and shows **OpenCode's default model** when the field is blank. Enter a `provider/model` name if you want to override the default. See [rewrite.md](rewrite.md).

Settings changes only the key you selected and keeps your other settings and comments. The daemon applies the change the same way it applies a hand edit.

`launch_at_login` is the `gram.service` systemd user unit. It is on unless the key is false. Settings → General enables or disables that unit and does not stop a gram that is already running. The installer enables the unit. ADR 0001 puts the active install at `~/.local/share/gram/versions/current` (the spec text says `~/.local/share/gram/current`; the ADR wins). `gram doctor` prints that path.

- A missing file, or a missing key, means the default.
- If gram cannot read or validate the file, it keeps the last good settings in force or uses the defaults on startup. Settings shows the error without quoting the file.
- Keys gram does not know are ignored and kept when gram saves the file.
- Settings saves replace `config.toml` atomically, so a symlinked `config.toml` becomes a regular file; symlink the `~/.config/gram` directory instead if you manage dotfiles with symlinks.
- API keys never live here. Settings → Rewrite stores them in the system keyring.

Settings → General shows your keys as Hyprland has them (`Super+.` Fix, `Super+Shift+.` Review, `Super+Alt+.` Rewrite). "Copy bind line" is available for Fix. Review and Rewrite get copy buttons when their commands ship. The Fix line is `hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("gram trigger fix"), { description = "gram fix" })`. Keep the description so gram can find the bind again.

## Sounds and `gram mute`

gram plays a short sound when a Fix starts (the busy strip opens), when it is done (Corrections applied, a Review finished with changes, or a Rewrite accepted) and when it fails (the error capsule). Notices such as "Nothing to fix" are silent. The sounds are gram's own; see `crates/gram/assets/sounds/README.md`.

Turn them off with the Sounds switch in Settings → General, by setting `sounds = false`, or with `gram mute`. `gram mute` flips the setting, writes it to `config.toml` and prints the new state (`Sounds muted` or `Sounds on`). With the daemon running, it asks the daemon to do the flip; without one, it edits the file itself. Either way the read and the write happen under one lock, shared with Settings saves, so two flips at once never undo each other. The daemon applies the change at once, drops any sound still waiting to play, and an open Settings window shows it. gram gives `gram mute` no key. Bind it yourself if you want one, for example `hl.bind("SUPER + ALT + M", hl.dsp.exec_cmd("gram mute"))`.

Sounds play through PipeWire's `pw-play` (the `pipewire-audio` package). If it is not installed, gram prints one line to the daemon's log and stays silent. Playback runs on its own thread, so a slow or stuck audio server never delays the capsule.

`gram settings` (and the launcher entry, `data/gram.desktop`) opens the Settings window through the running daemon. Closing the window destroys it.

Settings → About shows the version, the licence (Apache-2.0) and the credits. `gram licenses` prints the third-party licence file, which the build generates from `cargo metadata` (every package gram is built from, with Proofbird's NOTICE, Rune's MIT notice and the Wikipedia CC BY-SA 4.0 credit). The release bundle (GRAM-44) ships that output as `THIRD_PARTY_LICENSES.txt`, plus ONNX Runtime's own `LICENSE` and `ThirdPartyNotices.txt`.

## Diagnostic log

gram writes `info`, `warn`, and `error` events to `~/.local/state/gram/gram.log` (or `$XDG_STATE_HOME/gram/gram.log`) by default. Set `GRAM_LOG` in the daemon's environment before it starts to change the minimum level. The levels are `trace`, `debug`, `info`, `warn`, and `error`, from most to least detail. For example, `GRAM_LOG=trace gram daemon` includes every level.
