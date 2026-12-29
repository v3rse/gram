# Level 3. Subsystem playbooks

[Reading map](README.md) · [Runtime flows](02-critical-moving-parts.md) · [Next, field guide](04-where-the-bodies-are-buried.md)

[Core](#gram-core) · [Mac](#gram-macos) · [Linux and fcitx5](#gram-linux-and-the-fcitx5-add-on) · [Shell](#gram-shell) · [Spelling](#gram-spelling) · [Daemon](#gram) · [Release](#packaging-and-release)

Pick the crate that first makes the wrong decision. Start with its smallest failing test.
Use [`gram_test`](01-first-hour.md#set-up-a-safe-test-command) for every Cargo test below.

## gram-core

If the wrong word changes in two different editors, reproduce it here first.

1. In [`command.rs`](../../crates/gram-core/src/command.rs), trace `Core::run_with_routes`, `prepare_field`, `read_passage` and `take_part`. Follow the active flow through cancellation. [Peek](../../crates/gram-core/src/command/peek.rs) holds edits until confirmation. [Revert](../../crates/gram-core/src/command/revert.rs) updates the remaining inverse edits.
2. Identify the source of the proposal. [`CorrectionPipeline`](../../crates/gram-core/src/pipeline.rs) filters built-in spelling. For a language model, follow [`Passage`](../../crates/gram-core/src/llm_correction/passage.rs) into [`diff_llm_corrections`](../../crates/gram-core/src/llm_correction.rs). It compares tokens to find small edits and rejects replies that drift into commentary or rewrites.
3. Inspect [`writer_forms`](../../crates/gram-core/src/llm_correction/writer_forms.rs) for quote style, spelling variants and deliberate repeats. [Protected text](../../crates/gram-core/src/protected.rs) includes Dictionary words, links, code and `U+FFFC`, a placeholder for an embedded object. Test the surrounding field when a selection cuts a word.
4. For a late suggestion, inspect [`LiveSpelling`](../../crates/gram-core/src/live_spelling.rs). For a misplaced card, give [`SurfacePlacement::for_field`](../../crates/gram-core/src/surface.rs) the measured rectangles. For a shortcut, resolve user overrides with [`HotkeyPolicy::resolve`](../../crates/gram-core/src/hotkey.rs). Keep platform defaults in the adapters.

Use [the fakes](../../crates/gram-core/src/testing/) to move focus while a result is pending. Assert that the next field receives no read or write.
For a language change, pair a seeded error with clean text that must survive.

```sh
gram_test -p gram-core --test flow_guards --test privacy
gram_test -p gram-core --test llm_correction --test llm_writer_forms
gram_test -p gram-core --test correction_pipeline --test correction_run
```

## gram-macos

If a field shows the right text but the wrong selection, compare these representations before changing the writer.

| Layer | Read and preserve |
| --- | --- |
| Identity | [`adapter.rs`](../../crates/gram-macos/src/adapter.rs) classifies the element and its ancestors. [`editor_access.rs`](../../crates/gram-macos/src/editor_access.rs) records any temporary accessibility switch on the original application element. |
| Position | [`offsets.rs`](../../crates/gram-macos/src/offsets.rs) converts UTF-8 bytes to UTF-16 `CFRange` units. [`WebOffsets`](../../crates/gram-macos/src/offsets.rs) maps breaks present in the value but absent in selection coordinates. Rebuild the map as the document changes. |
| Native write | [`write.rs`](../../crates/gram-macos/src/write.rs) prefers `AXSelectedTextRange` plus `AXSelectedText` when supported. Whole-value fallback requires a safe field, no previous edits and no embedded objects. |
| Web write | Editable descendants of a same-process `AXWebArea` use guarded keyboard input. Read `check_web_state` and `extend_backwards`. Retry only an ignored range assignment. Verify each key and track the quote the editor actually inserted. |
| Keys | [`keytap.rs`](../../crates/gram-macos/src/keytap.rs) owns capture rules. [`native.rs`](../../crates/gram-macos/src/keytap/native.rs) manages the `CGEventTap`, a temporary filter for editor key events. A separate worker verifies focus. Rune registers the global [shortcuts](../../crates/gram-shell/src/mac_shortcuts.rs). |
| Placement and watch | [Geometry](../../crates/gram-macos/src/geometry.rs) resolves displays and work areas. [`observe.rs`](../../crates/gram-macos/src/observe.rs) receives AX notifications. [`watch.rs`](../../crates/gram-macos/src/watch.rs) discards events from old observers. |
| Permission help | Keep [setup guidance](../../crates/gram-macos/src/setup/guidance.rs) and [manual checks](../onboarding.md#macos-setup-and-reset-checks) aligned. macOS 14 through 26 uses Accessibility. On 27+, explain the per-app choice under System & App Protection Override. |

Run these on Linux or Mac. The fake backend can delay a property update or ignore a selection. It cannot prove native key delivery.

```sh
gram_test -p gram-macos --lib write::
gram_test -p gram-macos --lib keytap::
gram_test -p gram-macos --test core_privacy --test core_replace
```

On a disposable Mac account, follow [the native fixture checks](../onboarding.md#macos-checks) and [web editor matrix](../chromium-electron.md#macos).
Use a stable identity for grant testing. Read [the signing steps](../onboarding.md#macos-dev-bundle-and-signing) before running the bundler. It can create a certificate and change user trust.

## gram-linux and the fcitx5 add-on

First determine the editor toolkit. A successful GTK test tells you little about a Chromium commit.

```text
Hyprland active window → AT-SPI focused field → snapshot
    ├─ toolkit writer → EditableText → read back
    └─ Chromium → BeginWrite → WriteRevision → AT-SPI selection if needed
                  → verify revision and range → GuardedCommit → confirm text and caret
```

- [LinuxPlatform](../../crates/gram-linux/src/lib.rs) connects [Hyprland](../../crates/gram-linux/src/hyprland.rs) window identity to [AT-SPI](../../crates/gram-linux/src/atspi.rs) focus and ancestry. [Geometry](../../crates/gram-linux/src/geometry.rs) clips measurements to the window and scrolling ancestors before choosing a display.
- [`write.rs`](../../crates/gram-linux/src/write.rs) can combine Corrections into one toolkit write. GTK text views insert after the old span, then delete the old span. Setting the entire buffer there loses rich formatting and native Undo history.
- [Chromium blocks](../../crates/gram-linux/src/atspi/chromium_field.rs) turn a container of child placeholders into a bounded passage. Map the [selection](../../crates/gram-linux/src/atspi/chromium_field/selection.rs) to its block. [`chromium.rs`](../../crates/gram-linux/src/chromium.rs) limits reads to 4,000 bytes and plans one commit per edit.
- Compare [the Rust proxy](../../crates/gram-linux/src/addon.rs) and [C++ methods](../../addon/gram.cpp) side by side. `BeginWrite` binds a token to the focused input context. `WriteRevision` tracks updates to surrounding text. After selection moves, require fresh evidence before `GuardedCommit`. For keys, `ArmIn` names a context, keys and a deadline.
- [`OmarchySetup`](../../crates/gram-linux/src/setup.rs) owns setup checks and reset. Keep consent and exact rollback for [launchers](../../crates/gram-linux/src/desktop.rs) and [shortcut files](../../crates/gram-linux/src/setup/shortcuts.rs). See [ADR 0004](../adr/0004-seamless-reversible-platform-setup.md).

On Linux, [rebuild the add-on](01-first-hour.md#build-and-widen-the-test-run) before testing a protocol change.

```sh
gram_test -p gram-linux --lib
gram_test -p gram-linux --test setup
```

The [real add-on tests](../../crates/gram-linux/src/addon/fcitx.rs) can pass without running their assertions.
They return early if `dbus-daemon`, `fcitx5`, `gram.conf` or `libgramaddon.so` is missing.
The last two files belong in `target/addon` unless you set `GRAM_ADDON_BUILD` to another build directory.

For integration, follow the [private desktop instructions](../onboarding.md#5-live--headless-desktop-checks).
Use the [Chromium position cases](../chromium-electron.md#caret-checks-before-a-write) for selection changes. Use [the add-on protocol](../addon-dbus.md) for wire types and version rules.

## gram-shell

[`run`](../../crates/gram-shell/src/lib.rs) owns Rune's main event loop. Keep slow work off the UI thread.
Wayland uses layer-shell. AppKit uses a non-activating `NSPanel`. Both leave keyboard focus in the editor.

1. Follow [`flip_appkit_rect`](../../crates/gram-shell/src/platform.rs) into [`ScreenRect::from_appkit`](../../crates/gram-core/src/platform.rs) to convert bottom-up rectangles. Keep visible bounds separate from shadow padding.
2. In [`overlay_input_for`](../../crates/gram-shell/src/lib.rs), use `OverlayInput::None` for a passive hint. Use `Regions` for active buttons, tabs or rows. Clear regions when the card folds or closes.
3. For a new setting, add its entry in [`sections.rs`](../../crates/gram-shell/src/settings/sections.rs). Follow it through [search](../../crates/gram-shell/src/settings/search.rs) and [the page renderer](../../crates/gram-shell/src/settings.rs). Test keyboard access too.
4. Compare [the theme preview](../../crates/gram-shell/src/settings/theme.rs) with [`Finish`](../../crates/gram-shell/src/finish.rs) for Cobalt, Graphite and Ember. Reduced motion keeps the orb still. High contrast needs legible solid backgrounds.

```sh
gram_test -p gram-shell --lib settings_contrast_in_every_finish_and_appearance
gram_test -p gram-shell --lib hit_regions
```

With a GPU adapter, [the offscreen test](../../crates/gram-shell/src/settings/screenshots.rs) renders Settings and Welcome without opening windows.
Inspect all 24 PNGs for clipped labels and controls across themes, light and dark modes, and both contrast settings.

```sh
shots=$(mktemp -d)
GRAM_CHECK_SHOTS="$shots" gram_test -p gram-shell --lib theme_screenshots -- --ignored
printf '%s\n' "$shots"
```

For real clicks, use [`check-settings.sh`](../../scripts/check-settings.sh) through the private Linux session after installing [the optional tools](../onboarding.md#optional-tools).
Make sure that the case ran. Missing tools can produce a skip.

```sh
scripts/run-acceptance.sh --only '^check-settings$'
```

## gram-spelling

Why can a misspelling produce no Correction? [`SpellingCorrector`](../../crates/gram-spelling/src/lib.rs) uses Harper spelling in US and British English.
It converts character positions to byte ranges. [Confidence rules](../../crates/gram-spelling/src/confidence.rs) combine edit cost, word frequency and Harper scores.
If the two best candidates are too close, abstain. A wrong automatic change costs the writer more than a missed typo.

For a missing space plus a typo, [`joined::repair`](../../crates/gram-spelling/src/confidence/joined.rs) looks for an unambiguous split when no single word competes.
Test a plausible single word as well as a positive split.

```sh
gram_test -p gram-spelling --test confidence --test everyday
gram_test -p gram-core --test dictionary
```

[ADR 0011](../adr/0011-local-ai-default.md) made Local AI the default. [ADR 0012](../adr/0012-remove-proofbird.md) retired the unused Proofbird tagger and ONNX runtime.
They increased download size and added a repair step that sometimes failed even when the chosen engine worked.
Fast now names a Qwen tier. Keep [Harper notices](../adr/0010-published-correction-licenses.md) in both packages.

## gram

Start at [`main.rs`](../../crates/gram/src/bin/gram/main.rs) for CLI dispatch or [`daemon.rs`](../../crates/gram/src/bin/gram/daemon.rs) for a running service.

| Symptom | Follow the request |
| --- | --- |
| Tester talks to the wrong service | [Linux D-Bus](../../crates/gram/src/host/control/dbus.rs) keeps the service name but uses `/org/gram/Gram/Local`. [Mac control](../../crates/gram/src/host/control/socket.rs) keeps the socket but prefixes requests with `local:`. An incompatible daemon must reject the command before a read. |
| Wrong model downloads | Match [the tier](../../crates/gram-core/src/local_model.rs) to [asset pins](../../crates/gram/src/provider/local/assets.rs) and [download handling](../../crates/gram/src/provider/local/download.rs). Fast, Balanced and Accurate select Qwen3.5 at 0.8B, 2B and 4B parameters. Local Corrections and Rewrite share the choice. |
| Model keeps running | [`server.rs`](../../crates/gram/src/provider/local/server.rs) shares one `llama-server` over a Unix socket. Idle unload waits for active requests. [Linux](../../crates/gram/src/host/process/linux.rs) keeps the spawning thread alive for `PR_SET_PDEATHSIG`. On [Mac](../../crates/gram/src/host/process/macos.rs), a supervisor watches a control pipe with `kqueue`. |
| Edits to settings disappear | Trace [`ConfigWatcher`](../../crates/gram/src/config.rs), [folder events](../../crates/gram/src/host/watch.rs) and `publish_config_update` in the daemon. Reproduce both an in-place save and a rename. |
| A report loses a diagnostic | Follow [the event schema](../../crates/gram-core/src/logline.rs) through [the log writer](../../crates/gram/src/daemon_log.rs) and [report filtering](../../crates/gram/src/report.rs). Use invented field text to test that it stays private. |

```sh
gram_test -p gram --test local_model --test live_reload
gram_test -p gram --test local_only --test daemon_log
gram_test -p gram --no-default-features --test openai_compatible
```

### Packaging and release

[CI](../../.github/workflows/ci.yml) classifies paths before expensive builds. Docs-only pull requests still run hygiene.
Linux tests both provider configurations. Mac CI also mounts a disk image and tests offline Practice.
Routine CI leaves bundles on the runner.

Trace [the Linux workflow](../../.github/workflows/release.yml) through [draft selection](../../scripts/release_linux.py), the packaged key proof, signing and upload.
The signed `gram-release-v2` manifest binds version, target and archive digest. [The updater](../../crates/gram-core/src/update.rs) verifies it before installation.
[The separate Mac workflow](../../.github/workflows/release-macos.yml) retains an unsigned disk image containing an ad-hoc signed app in the existing draft.

Run these fixtures without pushing a tag or using release credentials.

```sh
bash scripts/fixtures/test-ci-changes.sh
python3 -B scripts/fixtures/test-ci-retry-macos.py
python3 -B scripts/fixtures/test-ci-uploads.py
python3 -B scripts/fixtures/test-release-linux.py
python3 -B scripts/fixtures/test-release-macos.py
```

Leave tagging and publication to the [maintainer procedure](../updates.md#release-procedure).
