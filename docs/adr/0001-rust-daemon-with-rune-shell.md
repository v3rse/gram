# gram v1 is a Rust daemon with a Rune shell behind two seams

- Status: accepted (2026-11-30)
- Ticket: GRAM-11 "Grilling: App stack for gram v1"
- Inputs: GRAM-2 (text access research), GRAM-4 (Hex brief), GRAM-6 (text-access spike), `research/app-stack` branch (`docs/research/app-stack.md`, commit `90eff5d`)
- Confirmed by: GRAM-12 (Rune shell spike, `spike/rune-shell` branch, `docs/spikes/rune-shell.md`, commit `d34cb5a`)

## Decision

gram v1 is one always-on Rust **daemon**, started at login as a systemd user service. It is a Cargo workspace:

| Crate | Job | May depend on |
|---|---|---|
| `gram-core` | Flows, Corrections, model calls, and UI *state* (what to show) | No platform or UI crate. The build fails if it imports one |
| `gram-linux` | Text access on Linux: read, locate and replace through AT-SPI, the fcitx5 add-on and Hyprland | Linux crates (`zbus`, …) |
| `gram-shell` | Draws the pill, the Review popup and the Settings window from the core's UI state | Rune, pinned to one commit |
| `gram` | The binary: wires core, adapter and shell; CLI (`gram trigger`, …) | All of the above |

Outside the daemon, only where they must be:

- **fcitx5 add-on**: a thin C++ shared library loaded by fcitx5. It reports the selection and commits text the daemon sends over D-Bus. No gram logic lives in it.
- **LLM helper**: the Rewrite model runs in a separate process (`llama-server` is the candidate). The Correction tagger runs inside the daemon and stays loaded. GRAM-10 picks the actual models and runtimes.

**Trigger**: a Hyprland key bind runs `gram trigger` (with a flag for Review), which sends one D-Bus message to the daemon. The GlobalShortcuts portal may come later.

**Settings** opens as a second window inside the daemon, created on open and destroyed on close.

**Warm pill**: keep the GPU surface for 5 minutes after the pill hides, then release it, as Hex does. The timeout is tuned from measurements.

**Fallback toolkit**: if Rune becomes too costly, rewrite `gram-shell` with gtk4-rs + gtk4-layer-shell (what Superwhisper's Linux indicator ships). Nothing else changes.

## Why

- **Rust**: the spike's adapter is already Rust (`zbus`), and the tagger runtimes (`ort`, `tract`) and Harper are Rust. The user wants to learn Rust.
- **Two seams**: text access (the map's standing rule) and drawing (core emits state, shell renders) keep `gram-core` free of OS and toolkit code, so a macOS port replaces only `gram-linux` and, if needed, `gram-shell`.
- **Rune**: the only candidate with a layer-shell overlay (no focus, click-through) *and* a macOS non-activating panel built in. It draws the Hex pill that gram's look follows, and Hex proves it on Hyprland.
- **Thin C++ add-on**: fcitx5's add-on API is C++, so a C++ layer exists either way. fcitx5 handles every keystroke on the desktop, so gram bugs must not run inside it.
- **LLM out of process**: a crash or out-of-memory stays out of the daemon, the model can be unloaded when idle, and `llama-server` speaks the same OpenAI-style API as bring-your-own providers. The cost is about 1 ms per call.
- **CLI trigger**: works on any Hyprland setup today. The portal still needs a bind in Hyprland config, so it adds little for v1.

## Considered

- **Tauri v2**: no layer-shell; a hidden webview costs about 200 MB idle on Linux. Handy uses it with a GTK3 layer-shell hack.
- **Qt Quick (C++) + LayerShellQt**: strong and how Omarchy's apps are built, but it puts a C++/Rust boundary through the app.
- **iced + `iced_exwlshell`**: works on Linux, no macOS panel, third-party layer-shell crate with frequent breaking changes.
- **gtk4-rs + gtk4-layer-shell**: mature and light (about 25 MB for Superwhisper's indicator), but no macOS story and harder Rust. Kept as the fallback.
- **Slint, egui**: no layer-shell support of their own.
- **Raw smithay-client-toolkit + wgpu**: full control, but text, layout and input are all ours.

## Consequences

- Rune is pre-release and git-only, and takes no pull requests. gram's root `Cargo.toml` must repeat Rune's `[patch]` entries (8 at current `dev`). Upgrades are deliberate, one pinned commit at a time.
- Rune's MIT notice ships in gram's third-party licence file, like every dependency's. gram copies no code, sounds or images from Hex, Handy or Superwhisper.
- On Hyprland, any layer surface that accepts keys takes focus away from the target field, and gram can only write to the focused field. So Review takes no keyboard input. While Review is open, the fcitx5 add-on catches Enter and Shift+Enter in the input context that had focus, and sends them to the daemon over D-Bus. The GRAM-12 spike passed this in Chromium, Electron, Firefox, GTK3 and GTK4. Fields with no fcitx5 input context (for example Qt5) get no Review keys.
- The GRAM-12 spike measured the pill's first visible change after `gram trigger` at about 15–75 ms (p50–p95), warm or after a surface release, on a 60 Hz screen. The first pill after the daemon starts takes about 150–170 ms. This is accepted. gram's Hyprland setup adds a `no_anim` layer rule for the pill, so Hyprland's fade doesn't stack on the spring.

## Amendment: one platform adapter (2026-12-01)

- Ticket: GRAM-20 "Grilling: First run and packaging for testers"
- Input: `research/first-run` branch (`docs/research/first-run.md`, commit `f5d481a`)

The text-access seam widens into **one platform adapter**. `gram-core` reaches the OS only through seven jobs, and `gram-linux` is v1's adapter for Omarchy:

| Job | What the core asks for | v1 on Omarchy |
|---|---|---|
| Text access | Read, locate, replace, watch (unchanged) | AT-SPI, the fcitx5 add-on, Hyprland window origin |
| Setup | A list of steps, each with a check, a fix, whether it needs an app restart, and a reset | Accessibility flags, fcitx5 add-on, `hypr.lua`, `.desktop` overrides |
| Keys | Install gram's binds, read their labels, catch keys while a card is open | Hyprland binds, fcitx5 add-on |
| App identity | Name and identify the focused app | Hyprland window class |
| Secrets | Store and read API keys | Secret Service, else a `0600` file |
| Autostart | Launch at login on or off | systemd user unit |
| Updates | Install a verified build and restart | Switch the `~/.local/share/gram/versions/current` symlink, restart the daemon and fcitx5 |

The core keeps everything that is the same on every OS: the update check, download and signature check, the Settings and Setup pages, the model and provider layer, and where surfaces go (from field bounds). `gram-shell` (Rune) still draws on every OS.

**Why**: GRAM-20 found that first run, updates and key storage are as platform-specific as text access. A macOS or Windows port should replace one adapter, and nothing in the core should name Hyprland, fcitx5 or systemd.

**Changes to the Decision above**: the daemon is installed per user under `~/.local`, not by a system package, so gram can update itself (GRAM-20). The fcitx5 add-on loads from `~/.local/share/fcitx5/addon/`.
