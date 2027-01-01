# Level 3. Subsystem playbooks

[Reading map](README.md) · [Runtime flows](02-critical-moving-parts.md) · [Next, field guide](04-where-the-bodies-are-buried.md)

[Core](#gram-core) · [Mac](#gram-macos) · [Linux and fcitx5](#gram-linux-and-the-fcitx5-add-on) · [Shell](#gram-shell) · [Spelling](#gram-spelling) · [Daemon](#gram) · [Release](#packaging-and-release)

A crate is a unit of Rust code. Start with the crate that makes the first wrong decision.
Before you run the Cargo tests below, define [`gram_test`](01-first-hour.md#set-up-a-safe-test-command) at the repository root.
A fixture supplies test data or behavior. Use the smallest fixture that shows the failure.

## gram-core

A Correction changes a short span of text. A token is a piece of text for comparison.
A card shows information beside the field. An adapter connects Core to the desktop.

A fake replaces a component during tests. Focus identifies the target for keyboard input.
If two editors show the same wrong change, start in Core.

1. In [`command.rs`](../../crates/gram-core/src/command.rs), trace `Core::run_with_routes`, `prepare_field`, `read_passage` and `take_part`.
2. Follow the active command through cancellation.
3. Identify the source of the proposed Correction.
4. Before a result arrives, use [the fakes](../../crates/gram-core/src/testing/) to move focus.
5. Make sure that the new field receives no read or write.

[Peek](../../crates/gram-core/src/command/peek.rs) holds changes until the writer accepts them. An inverse edit reverses a change.
[Revert](../../crates/gram-core/src/command/revert.rs) updates the remaining inverse edits.
[`CorrectionPipeline`](../../crates/gram-core/src/pipeline.rs) filters built-in spelling results.
For a language model, follow [`Passage`](../../crates/gram-core/src/llm_correction/passage.rs) into [`diff_llm_corrections`](../../crates/gram-core/src/llm_correction.rs).
It compares tokens and rejects replies that turn into commentary or rewrites.

[`writer_forms`](../../crates/gram-core/src/llm_correction/writer_forms.rs) preserves spelling variants, quote style and deliberate repeats.
[Protected text](../../crates/gram-core/src/protected.rs) includes Dictionary words, links, code and `U+FFFC`.
The Dictionary lists words that gram preserves. The placeholder `U+FFFC` represents an embedded object.
If a selection cuts a word, test the surrounding field.
For a language change, pair a deliberate error with text that must stay intact.

| Symptom | First test |
| --- | --- |
| A suggestion arrives late | Inspect [`LiveSpelling`](../../crates/gram-core/src/live_spelling.rs). |
| A card appears in the wrong place | Give [`SurfacePlacement::for_field`](../../crates/gram-core/src/surface.rs) the measured rectangles. |
| A shortcut starts the wrong action | Resolve custom choices with [`HotkeyPolicy::resolve`](../../crates/gram-core/src/hotkey.rs). Keep platform defaults in the adapters. |

```sh
gram_test -p gram-core --test flow_guards --test privacy
gram_test -p gram-core --test llm_correction --test llm_writer_forms
gram_test -p gram-core --test correction_pipeline --test correction_run
```

## gram-macos

AX means macOS Accessibility. Ancestry means the chain of parent controls.
A web area contains web content. A native field uses system controls.
A range identifies a section of text. A guard sets the conditions for a write.

An offset measures distance from the start of text. Core counts UTF-8 bytes.
AX counts UTF-16 units. Some characters take two units.
The caret marks the insertion point.
If the text looks correct but the selection moves, compare both ends of the range.

```mermaid
flowchart TD
    A["Safe focused editor"] --> B{"AXWebArea ancestor in the same process?"}
    B -->|No| C["Prefer AXSelectedTextRange and AXSelectedText"]
    C -->|Unavailable before any edit| D["Consider safe AXValue fallback"]
    B -->|Yes| E["Map the range with WebOffsets"]
    E --> F{"Nonempty range at a break or uncertain boundary?"}
    F -->|Yes| G["Place caret at end and extend backward"]
    F -->|No| H["Request the mapped range"]
    G --> I["Before typing, require the expected selection"]
    H --> I
    I --> J["After each key, read back the result"]
```

| Area | What to preserve |
| --- | --- |
| Identity | [`adapter.rs`](../../crates/gram-macos/src/adapter.rs) classifies the field and its parents. [`editor_access.rs`](../../crates/gram-macos/src/editor_access.rs) records temporary access changes on the original app element. |
| Position | [`offsets.rs`](../../crates/gram-macos/src/offsets.rs) converts UTF-8 bytes to UTF-16 `CFRange` units. [`WebOffsets`](../../crates/gram-macos/src/offsets.rs) maps breaks that the selection omits. After each edit, rebuild the map. |
| Native write | [`write.rs`](../../crates/gram-macos/src/write.rs) prefers `AXSelectedTextRange` and `AXSelectedText`. A whole-value write requires a safe field, no previous edits and no embedded objects. |
| Web write | In a same-process `AXWebArea`, [`pasteboard.rs`](../../crates/gram-macos/src/pasteboard.rs) saves and restores the clipboard for Rewrite, its Undo, and long or multiline edits. Short single-line Corrections use one key. Read `extend_backwards` and `check_web_state` for selection retries and how gram confirms the editor’s exact quotes and paragraph breaks. |
| Keys | A `CGEventTap` filters editor keys. [`keytap.rs`](../../crates/gram-macos/src/keytap.rs) sets the rules. [`native.rs`](../../crates/gram-macos/src/keytap/native.rs) manages the tap. A separate worker tests focus. Rune registers global [shortcuts](../../crates/gram-shell/src/mac_shortcuts.rs). |
| Placement and events | [Geometry](../../crates/gram-macos/src/geometry.rs) resolves displays and work areas. [`observe.rs`](../../crates/gram-macos/src/observe.rs) receives AX events. [`watch.rs`](../../crates/gram-macos/src/watch.rs) discards events from old observers. |
| Permission help | Match the [setup guidance](../../crates/gram-macos/src/setup/guidance.rs) to the [manual tests](../development.md#macos-setup-and-reset-checks). On macOS 14 through 26, use Accessibility. On 27+, explain the per-app choice under System & App Protection Override. |

On Linux or Mac, run these tests with the fake AX implementation.
It can delay a property update or ignore a selection. It cannot prove that macOS delivers keys.

```sh
gram_test -p gram-macos --lib write::
gram_test -p gram-macos --lib keytap::
gram_test -p gram-macos --test core_privacy --test core_replace
```

For permission tests, use a stable app identity in a disposable Mac account.
Before you run the bundler, read [the signing steps](../development.md#macos-dev-bundle-and-signing). The bundler can create a certificate and change user trust.
On that account, run [the native tests](../development.md#macos-checks). Use the [web editor matrix](../chromium-electron.md#macos) for browser cases.

## gram-linux and the fcitx5 add-on

A toolkit supplies the controls for an app. AT-SPI2 exposes Linux controls to gram.
A snapshot records field text and positions. Chromium blocks group text under child controls.
A commit here sends text through fcitx5. D-Bus carries messages between processes.

An input context identifies the active input target. A token links writes to that context.
`BeginWrite` returns the token. A revision counts changes to surrounding text.
`WriteRevision` reads the current revision.

A passing GTK test says little about a Chromium commit. Identify the toolkit first.

```mermaid
flowchart TD
    A["Hyprland window and AT-SPI2 focus"] --> B["Safe field snapshot"]
    B --> C["Toolkit writer via EditableText"]
    C --> D["Read back the result"]
    B --> E["Chromium blocks and selection"]
    E --> F["D-Bus BeginWrite binds the context"]
    F --> G["WriteRevision before each edit"]
    G --> H["If the range differs, move the AT-SPI2 selection"]
    H --> I["GuardedCommit requires matching context, revision and range"]
    I --> J["Read back text and caret"]
    J -->|More edits| G
```

[LinuxPlatform](../../crates/gram-linux/src/lib.rs) relates the [Hyprland](../../crates/gram-linux/src/hyprland.rs) window to [AT-SPI](../../crates/gram-linux/src/atspi.rs) focus and ancestry.
[Geometry](../../crates/gram-linux/src/geometry.rs) clips measurements to the window and scrolling parents before it chooses a display.
[`write.rs`](../../crates/gram-linux/src/write.rs) can combine Corrections into one toolkit write.
In GTK text views, gram inserts after the old range and then deletes that range.
A whole-field write loses rich formatting and native Undo history.

[Chromium blocks](../../crates/gram-linux/src/atspi/chromium_field.rs) turn child placeholders into a limited passage.
Map the [selection](../../crates/gram-linux/src/atspi/chromium_field/selection.rs) to its block. [`chromium.rs`](../../crates/gram-linux/src/chromium.rs) limits reads to 4,000 bytes and plans one commit per edit.
Compare [the Rust proxy](../../crates/gram-linux/src/addon.rs) with the [C++ methods](../../addon/gram.cpp).
If the selection moves, `GuardedCommit` requires a newer revision.
For key capture, `ArmIn` names a context, keys and a deadline.

[`OmarchySetup`](../../crates/gram-linux/src/setup.rs) manages setup and reset. Rollback restores the exact previous files.
Keep consent and rollback for [launchers](../../crates/gram-linux/src/desktop.rs) and [shortcut files](../../crates/gram-linux/src/setup/shortcuts.rs). See [ADR 0004](../adr/0004-seamless-reversible-platform-setup.md) for the decision.
Before you test a protocol change on Linux, [rebuild the add-on](01-first-hour.md#build-and-widen-the-test-run).

```sh
gram_test -p gram-linux --lib
gram_test -p gram-linux --test setup
```

The [real add-on tests](../../crates/gram-linux/src/addon/fcitx.rs) can return early without any assertions.
They need `dbus-daemon`, `fcitx5`, `gram.conf` and `libgramaddon.so`.
Unless you set `GRAM_ADDON_BUILD` to another build folder, put the last two files in `target/addon`.

For desktop tests, follow the [private desktop instructions](../development.md#5-live--headless-desktop-checks). For selection changes, use the [Chromium position cases](../chromium-electron.md#caret-checks-before-a-write).
For message types and version rules, read [the add-on protocol](../addon-dbus.md).

## gram-shell

An event loop receives and handles events. [`run`](../../crates/gram-shell/src/lib.rs) runs the main Rune loop.
Keep slow work off the thread that draws windows.
Wayland uses layer-shell. AppKit uses an `NSPanel` that leaves the editor active.
Both keep keyboard focus in the editor.

| Task | Where to start |
| --- | --- |
| Convert rectangles | Follow [`flip_appkit_rect`](../../crates/gram-shell/src/platform.rs) into [`ScreenRect::from_appkit`](../../crates/gram-core/src/platform.rs). AppKit measures upward. Keep the visible edges separate from shadow space. |
| Route clicks | In [`overlay_input_for`](../../crates/gram-shell/src/lib.rs), use `OverlayInput::None` for a passive hint. Use `Regions` for active buttons, tabs or rows. When the card folds or closes, clear the regions. |
| Add a control | Add its entry in [`sections.rs`](../../crates/gram-shell/src/settings/sections.rs). Follow it through [search](../../crates/gram-shell/src/settings/search.rs) and [the page renderer](../../crates/gram-shell/src/settings.rs). Test keyboard access. |
| Change a theme | Compare [the theme preview](../../crates/gram-shell/src/settings/theme.rs) with [`Finish`](../../crates/gram-shell/src/finish.rs) for Cobalt, Graphite and Ember. Reduced motion keeps the orb still. High contrast needs legible solid backgrounds. |

```sh
gram_test -p gram-shell --lib settings_contrast_in_every_finish_and_appearance
gram_test -p gram-shell --lib hit_regions
```

With a graphics processor, [the offscreen test](../../crates/gram-shell/src/settings/screenshots.rs) draws Settings and Welcome without opening windows.
The next commands save the pictures in a temporary folder. Inspect all 24 PNGs for clipped labels and controls.
The cases cover each theme, light and dark appearances and both contrast levels.

```sh
shots=$(mktemp -d)
GRAM_CHECK_SHOTS="$shots" gram_test -p gram-shell --lib theme_screenshots -- --ignored
printf '%s\n' "$shots"
```

For real clicks, install [the optional tools](../development.md#optional-tools) on Linux. Run [`check-settings.sh`](../../scripts/check-settings.sh) through the private session below.
Make sure that the case ran. The script can skip it if tools are missing.

```sh
scripts/run-acceptance.sh --only '^check-settings$'
```

## gram-spelling

[`SpellingCorrector`](../../crates/gram-spelling/src/lib.rs) uses Harper for US and British English. It converts character positions to byte ranges.
Edit cost measures how much a word changes.
[Confidence rules](../../crates/gram-spelling/src/confidence.rs) combine that cost, word frequency and Harper scores.
If the best two candidates score too closely, gram offers no Correction.

For a missing space plus a typo, [`joined::repair`](../../crates/gram-spelling/src/confidence/joined.rs) looks for one clear split when no single word competes.
Test a plausible single word as well as a clear split.

An architecture decision record (ADR) explains a design choice.
[ADR 0011](../adr/0011-local-ai-default.md) made Local AI the default. [ADR 0012](../adr/0012-remove-proofbird.md) removed the unused Proofbird tagger and ONNX runtime.
They increased download size. Their repair step sometimes failed even when the chosen engine worked.

Fast names a Qwen model size. Keep the [Harper notices](../adr/0010-published-correction-licenses.md) in both packages.

```sh
gram_test -p gram-spelling --test confidence --test everyday
gram_test -p gram-core --test dictionary
```

## gram

A daemon stays active between commands. A socket connects local programs.
A provider runs a model. A tier selects a model size.
A pin fixes an exact version. A supervisor watches another process.

For command routing, start at [`main.rs`](../../crates/gram/src/bin/gram/main.rs). For the running service, open [`daemon.rs`](../../crates/gram/src/bin/gram/daemon.rs).

| Symptom | Where to look |
| --- | --- |
| The tester contacts the wrong service | [Linux D-Bus](../../crates/gram/src/host/control/dbus.rs) keeps the service name but uses `/org/gram/Gram/Local`. [Mac control](../../crates/gram/src/host/control/socket.rs) keeps the socket but prefixes requests with `local:`. An incompatible daemon must reject the command before a read. |
| gram downloads the wrong model | Match [the tier](../../crates/gram-core/src/local_model.rs) to the [asset pins](../../crates/gram/src/provider/local/assets.rs) and [download handling](../../crates/gram/src/provider/local/download.rs). Fast, Balanced and Accurate select Qwen3.5 models with 0.8, 2 and 4 billion parameters respectively. Local Corrections and Rewrite share the choice. |
| The model keeps running | [`server.rs`](../../crates/gram/src/provider/local/server.rs) shares one `llama-server` over a Unix socket. Idle unload waits for active requests. [Linux](../../crates/gram/src/host/process/linux.rs) keeps the thread that started the server alive for `PR_SET_PDEATHSIG`. On [Mac](../../crates/gram/src/host/process/macos.rs), a supervisor watches a control pipe with `kqueue`. |
| Configuration changes disappear | Trace [`ConfigWatcher`](../../crates/gram/src/config.rs), [folder events](../../crates/gram/src/host/watch.rs) and `publish_config_update` in the daemon. Reproduce both a save in place and a rename. |
| A report loses a diagnostic | A diagnostic describes a program event. Follow [the event schema](../../crates/gram-core/src/logline.rs) through [the log writer](../../crates/gram/src/daemon_log.rs) and [report filtering](../../crates/gram/src/report.rs). Use invented field text to test privacy. |

```sh
gram_test -p gram --test local_model --test live_reload
gram_test -p gram --test local_only --test daemon_log
gram_test -p gram --no-default-features --test openai_compatible
```

### Packaging and release

Continuous integration ([CI](../../.github/workflows/ci.yml)) groups changes by path before builds. Changes to documentation alone still run public hygiene tests.
Linux tests both provider configurations. Mac CI also mounts a disk image and tests offline Practice.
Routine CI leaves packages on the build machine.

A manifest describes a release. A digest identifies the archive contents.
Trace [the Linux workflow](../../.github/workflows/release.yml) through [draft selection](../../scripts/release_linux.py), the packaged key test and release signing to upload.

The signed `gram-release-v2` manifest binds the version, target and archive digest.
[The updater](../../crates/gram-core/src/update.rs) makes sure that the signature and contents match before installation.
[The separate Mac workflow](../../.github/workflows/release-macos.yml) keeps the signed and notarized disk image on the beta draft for approved version tags.
Manual builds on `main` use ad-hoc signing and a separate development draft.

Run these fixtures without a tag or release credentials. Leave tags and publication to the [maintainer procedure](../updates.md#release-procedure).

```sh
bash scripts/fixtures/test-ci-changes.sh
python3 -B scripts/fixtures/test-ci-retry-macos.py
python3 -B scripts/fixtures/test-ci-uploads.py
python3 -B scripts/fixtures/test-release-linux.py
python3 -B scripts/fixtures/test-release-macos.py
```
