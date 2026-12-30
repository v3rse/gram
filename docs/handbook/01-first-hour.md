# Level 1. Your first hour

[Reading map](README.md) · [Next, follow a command](02-critical-moving-parts.md)

[Processes](#what-runs-where) · [Test isolation](#set-up-a-safe-test-command) · [Exercise](#your-first-15-minute-exercise) · [Builds](#build-and-widen-the-test-run)

Start with a fake editor. It holds text in memory. A language model predicts text.
The exercise needs no gram installation, desktop permission or model.
Allow 10 minutes for the map and 15 for the exercise. The first build can take more than the remaining 35 minutes.

## What runs where

Focus identifies the target for keyboard input.
Fix applies Corrections in the focused field. A Correction changes a short span of text.
Review asks about each step. Rewrite previews a replacement for a passage.
Quiet hints count possible changes only if you turn them on.

gram supports English. An editor must expose enough information for gram to identify and edit the field safely.
A process runs a program. A daemon stays active between commands.
A thread runs part of a process. Rune draws windows on the main thread.

A local socket connects programs on one computer.
A shortcut combines keys to start an action. On Linux, Hyprland runs the shortcut command. D-Bus carries messages between processes.
On Mac, Rune registers shortcuts across apps. The command line uses a private Unix socket.

Core decides how gram responds to commands. An adapter connects Core to the operating system.
AT-SPI2 gives Linux apps access to editor controls. The fcitx5 input method sends text and handles keys.
AX exposes Mac controls through macOS Accessibility. A card shows information beside the field.

```mermaid
flowchart TD
    H["Hyprland runs gram trigger"] -->|D-Bus| D["gram daemon"]
    M["Mac command line"] -->|Private socket| D
    R["Rune shortcut on Mac"] -->|Direct| D
    D --> C["Core decides what to do"]
    C --> S["Rune draws the card"]
    S -->|Action| C
    C --> P["Platform adapter"]
    P --> L["Linux editor via AT-SPI2 and fcitx5"]
    P --> A["Mac editor via AX and keys"]
    C --> B["Built-in spelling"]
    C -->|Model socket| T["Local llama-server"]
```

Tokio schedules background tasks. `SurfaceState` describes what Rune must draw.
AppKit manages Mac windows. `AXObserver` reports accessibility events.
`CGEventTap` filters keys. A worker thread tests focus separately.

The local model runs in `llama-server`. Its separate socket lets a request fail without closing the editor or daemon.

![Linux and Mac commands reach one daemon. Core calls the desktop adapter, built-in spelling or a separate model process.](diagrams/system-architecture.svg)

[Interactive version](diagrams/system-architecture.html)

To step through a diagram, open its HTML file from your local copy.
On GitHub, the HTML link opens the source. The picture shows every step.

A crate is a unit of Rust code. The [workspace](../../Cargo.toml) builds six crates together.

| Code | Responsibility |
| --- | --- |
| [gram](../../crates/gram/src/bin/gram/daemon.rs) | Connects the command line, daemon, configuration and model clients. |
| [gram-core](../../crates/gram-core/src/lib.rs) | Decides what happens next without a window library. |
| [gram-spelling](../../crates/gram-spelling/src/lib.rs) | Supplies spelling candidates offline. |
| [gram-linux](../../crates/gram-linux/src/lib.rs) | Implements [PlatformAdapter](../../crates/gram-core/src/platform.rs) on Linux. The [C++17 module](../../addon/gram.cpp) runs inside fcitx5 because its interface uses C++. Core decides which Corrections to apply. |
| [gram-macos](../../crates/gram-macos/src/lib.rs) | Implements the same interface on Mac. |
| [gram-shell](../../crates/gram-shell/src/lib.rs) | Draws the state and sends actions back to Core. |

## Set up a safe test command

The repository root is the top project folder. A toolchain contains the compiler and related tools.
The [toolchain file](../../rust-toolchain.toml) selects Rust 1.99.1, rustfmt and Clippy. You need `rustup`.

A subshell runs commands in a separate environment. Each `gram_test` call uses one.
On Linux, the function points D-Bus at a nonexistent socket. It gives temporary files a private folder.

Otherwise, a test can contact your daemon or keyring. A keyring stores credentials.
Tests can start their own message bus.

1. Install the [Linux libraries](../development.md#system-libraries) or [Apple Silicon prerequisites](../development.md#macos-apple-silicon) for macOS 14 or later.
2. Open Bash or Zsh at the repository root.
3. Run this block in the shell that will run your tests.

```sh
rustup toolchain install --no-self-update

gram_test() (
    set -eu
    if [ "$(uname -s)" = Linux ]; then
        scratch=$(mktemp -d)
        trap 'rm -rf "$scratch"' EXIT
        mkdir -m 700 "$scratch/run"
        export DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus"
        export XDG_RUNTIME_DIR="$scratch/run"
    fi
    cargo test --locked "$@"
)
```

> For desktop tests, use a [private session](../development.md#5-live--headless-desktop-checks). The function isolates Linux test connections only.
> Leave your services, personal files and other windows alone. If a password or keyring prompt appears, stop.

## Your first 15-minute exercise

On either platform, run both commands in the same shell.
After compilation, each test takes seconds. Make sure that each command reports one passing test.
A filter can select zero tests.

```sh
gram_test -p gram-core --test core_seam an_interrupted_fix_reports_and_undoes_only_the_applied_corrections -- --exact
gram_test -p gram-macos --test core_replace core_partial_apply_builds_undo_only_for_confirmed_prefix_and_reverts_cleanly -- --exact
```

[FakePlatformAdapter](../../crates/gram-core/src/testing/platform.rs) replaces the desktop.
[FakeClock and FakeCorrector](../../crates/gram-core/src/testing/mod.rs) control time and results.
An assertion states what a test expects. A fixture supplies test data or behavior.

1. Open [the Core case](../../crates/gram-core/tests/core_seam.rs).
2. Find `limit_next_replace(1)`.
3. If the editor accepts only the first change, predict the resulting text.
4. Above `adapter.limit_next_replace(1);`, insert `assert_eq!(adapter.field_text().as_deref(), Some("Keep teh dog runing today."));`.
5. Run the first command again.
6. Remove your extra assertion.
7. Compare [the Mac case](../../crates/gram-macos/tests/core_replace.rs) with the Core case.

After the first change, the field reads `Keep the dog runing today.`
One Undo restores `Keep teh dog runing today.`
The Mac test uses a fake AX implementation. On Linux, it exercises Mac writes without AppKit.
For your first test, change one event in a fixture. State what must stay intact.

## Build and widen the test run

On Linux x86-64, build the add-on separately. Cargo does not compile C++ for fcitx5.
[The build](../../addon/CMakeLists.txt) produces `target/addon/libgramaddon.so` and `gram.conf`. Leave both files there.

```sh
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
```

On Apple Silicon, skip CMake. The signature fixture needs OpenSSL 3.
The workspace tests need OpenSSL on your path. If you use Homebrew, run these commands.

```sh
brew install openssl@3
export PATH="$(brew --prefix openssl@3)/bin:$PATH"
```

### Tester and development builds

A provider runs the model locally or through a service.
Both [builds](../../crates/gram/Cargo.toml) replace the same program file.
Before you switch builds for desktop work, quit the old daemon.
The `--release` flag changes optimization. It does not select providers.

On either platform, compare the builds with the default Cargo output folder.

```sh
cargo build --locked -p gram --no-default-features
target/debug/gram build-info     # development
cargo build --workspace --locked
target/debug/gram build-info     # local-only
```

| Build | What the program can do |
| --- | --- |
| Default `local-only` tester | Uses Local AI and built-in spelling. Cargo removes external clients, remote requests and credential handling. Saved connections stay inactive. Downloads need consent. |
| Development with `--no-default-features` | Adds external providers and key stores. A remote provider can receive the passage. Use invented text in tests. |

Continuous integration (CI) runs tests on proposed changes. [CI](../../.github/workflows/ci.yml) tests both builds on Linux and the default workspace on Mac.
The tester can hide a broken provider import. The development build can hide an accidental need for credentials in the tester.

On a Mac, use a disposable account for the full suite. Native tests can open windows or use a test Keychain service.
If Accessibility access fails, look for `SKIP:`.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
gram_test --workspace
gram_test --workspace --no-default-features
```

For your next edit, [pick the smallest relevant test](README.md#i-want-to-change).
