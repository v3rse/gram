# Start here

If Fix changes two words and the editor accepts only the first, what does Undo restore?
You can answer that question in [your first two tests](01-first-hour.md#your-first-15-minute-exercise). They use fake editors and need no model or desktop access.

Agents, skip this handbook at startup. For a specific question, open only the relevant section.

## Pick a route

| Time | Read | Stop when you can… |
| --- | --- | --- |
| Level 1 · 1 hour | [Your first hour](01-first-hour.md) | Run an isolated test and tell which build you have. |
| Level 2 · Day 1 | [Critical moving parts](02-critical-moving-parts.md) | Trace a shortcut to a write and explain three reasons to refuse it. |
| Level 3 · Week 1 | [Subsystem playbooks](03-subsystem-deep-dives.md) | Pick one crate, add a regression case and test the boundary it crosses. |
| Level 4 · Field guide | [Where the bodies are buried](04-where-the-bodies-are-buried.md) | Recognize the failure you see and find the test that protects the fix. |

## I want to change…

Run commands at the repository root. First [define `gram_test`](01-first-hour.md#set-up-a-safe-test-command) in this shell.
It runs `cargo test --locked` with Linux desktop isolation. Linux adapter tests need Linux.

| Task | Open first | First check |
| --- | --- | --- |
| Fix or Undo | [Command loop](../../crates/gram-core/src/command.rs), [confirmed edits](../../crates/gram-core/src/correction_run.rs) | `gram_test -p gram-core --test core_seam` |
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
| fcitx5 input method | [Rust client](../../crates/gram-linux/src/addon.rs), [C++ module](../../addon/gram.cpp) | [Build the module](01-first-hour.md#build-and-widen-the-test-run), then `gram_test -p gram-linux --lib addon::` |
| Local AI or `llama-server` | [Assets](../../crates/gram/src/provider/local/assets.rs), [server](../../crates/gram/src/provider/local/server.rs) | `gram_test -p gram --test local_model` |
| CI or releases | [CI](../../.github/workflows/ci.yml), [Linux](../../.github/workflows/release.yml), [Mac](../../.github/workflows/release-macos.yml) | `bash scripts/fixtures/test-ci-changes.sh` and [release fixtures](03-subsystem-deep-dives.md#packaging-and-release) |

## Which guide owns what?

Read [AGENTS.md](../../AGENTS.md) before you change files. It covers branches, review, public hygiene and documentation.
Use the [glossary](../../GLOSSARY.md) to name what you change. A Correction edits a span. A Rewrite replaces a passage.

Keep [developer onboarding](../onboarding.md#1-read-first-5-minutes) open for prerequisites, test commands and desktop safety.
Use [architecture](../architecture.md) for the full component map and runtime paths.
Read the [architecture decision records](../adr/) for the reasons behind constraints. Follow superseding decisions before you implement an old design.
