# Start here

Fix applies small changes called Corrections. Undo reverses changes that gram saw in the editor.
If the editor accepts only the first of two Corrections, what does Undo restore?
[Your first two tests](01-first-hour.md#your-first-15-minute-exercise) use fake editors. A language model predicts text. The tests need no desktop access or model.

Coding agents, skip this handbook at startup. For a specific problem, read only the relevant section.
Coding agents, do not load the optional `diagrams/*.html` or `diagrams/*.svg` files into context.

## Pick a route

A crate is a unit of Rust code. A shortcut combines keys to start an action.
A write changes text in another app.

| Time | Read | Goal |
| --- | --- | --- |
| Level 1 · 1 hour | [Your first hour](01-first-hour.md) | Run a test away from your desktop. Identify your build. |
| Level 2 · Day 1 | [Critical moving parts](02-critical-moving-parts.md) | Trace a shortcut to a write. Explain three reasons to refuse it. |
| Level 3 · Week 1 | [Subsystem playbooks](03-subsystem-deep-dives.md) | Choose a crate. Add a test that catches a past failure between components. |
| Level 4 · Field guide | [Where the bodies are buried](04-where-the-bodies-are-buried.md) | Find the cause of a symptom and the test for it. |

## I want to change…

The repository root is the top project folder. A shell runs commands.
At the repository root, [define `gram_test`](01-first-hour.md#set-up-a-safe-test-command) in your current shell.
It runs `cargo test --locked`. On Linux, it isolates tests from desktop services.

An adapter connects gram to the operating system. Linux adapter tests need Linux.
AT-SPI exposes Linux controls. An input method sends text to an editor.

Review lets you decide on each step. Rewrite replaces a passage in a chosen style.
Labs contains experiments. Peek shows Corrections before Fix writes them.
Quiet hints count Corrections. Live spelling offers one word at a time.

Continuous integration (CI) runs tests on proposed changes.

| Task | Open first | First test |
| --- | --- | --- |
| Fix or Undo | [Command loop](../../crates/gram-core/src/command.rs), [edits that took effect](../../crates/gram-core/src/correction_run.rs) | `gram_test -p gram-core --test core_seam` |
| Review steps | [Grouping and acceptance](../../crates/gram-core/src/review.rs) | `gram_test -p gram-core --test review` |
| Rewrite tones or pages | [Draft](../../crates/gram-core/src/rewrite.rs), [card](../../crates/gram-shell/src/rewrite_card.rs) | `gram_test -p gram-core --test rewrite` |
| Peek or Labs | [Preview](../../crates/gram-core/src/command/peek.rs), [revert](../../crates/gram-core/src/command/revert.rs), [switches](../../crates/gram-shell/src/settings/labs.rs) | `gram_test -p gram-core --test correction_run` |
| Quiet hints or Live spelling | [Pause](../../crates/gram-core/src/always_on.rs), [word offers](../../crates/gram-core/src/live_spelling.rs) | `gram_test -p gram-core --test always_on` and `gram_test -p gram-core --lib live_spelling` |
| Built-in spelling | [Ranking](../../crates/gram-spelling/src/confidence.rs) | `gram_test -p gram-spelling --test confidence` |
| Settings or Theme | [Sections](../../crates/gram-shell/src/settings/sections.rs), [palette](../../crates/gram-shell/src/settings.rs), [finish](../../crates/gram-shell/src/finish.rs) | `gram_test -p gram-shell --lib settings::` |
| macOS writes | [Offsets](../../crates/gram-macos/src/offsets.rs), [writer](../../crates/gram-macos/src/write.rs) | `gram_test -p gram-macos --test core_replace` |
| macOS card keys | [Tap rules](../../crates/gram-macos/src/keytap.rs), [native callback](../../crates/gram-macos/src/keytap/native.rs) | `gram_test -p gram-macos --lib keytap::` |
| Linux AT-SPI text access | [Focus](../../crates/gram-linux/src/atspi.rs), [writer](../../crates/gram-linux/src/write.rs) | `gram_test -p gram-linux --lib write::` |
| Chromium or Electron on Linux | [Blocks](../../crates/gram-linux/src/atspi/chromium_field.rs), [commit](../../crates/gram-linux/src/chromium.rs) | `gram_test -p gram-linux --lib chromium` |
| fcitx5 input method | [Rust client](../../crates/gram-linux/src/addon.rs), [C++ module](../../addon/gram.cpp) | [Build the module](01-first-hour.md#build-and-widen-the-test-run). Run `gram_test -p gram-linux --lib addon::` |
| Local AI or `llama-server` | [Assets](../../crates/gram/src/provider/local/assets.rs), [server](../../crates/gram/src/provider/local/server.rs) | `gram_test -p gram --test local_model` |
| CI or releases | [CI](../../.github/workflows/ci.yml), [Linux](../../.github/workflows/release.yml), [Mac](../../.github/workflows/release-macos.yml) | `bash scripts/fixtures/test-ci-changes.sh` and [release fixtures](03-subsystem-deep-dives.md#packaging-and-release) |

## Which guide owns what?

Before you edit files, read [AGENTS.md](../../AGENTS.md) for branch rules, reviews and privacy.
Use the [glossary](../../GLOSSARY.md) for product terms.
Use the [development guide](../development.md#1-read-first-5-minutes) for prerequisites, test commands and desktop safety.

The [architecture guide](../architecture.md) shows where each component runs.
An architecture decision record explains a design choice.
If a later [record](../adr/) replaces a decision, follow the later record.
