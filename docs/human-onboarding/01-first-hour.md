# Level 1. Your first hour

[Reading map](README.md) · [Next, follow a command](02-critical-moving-parts.md)

[Processes](#what-runs-where) · [Test isolation](#set-up-a-safe-test-command) · [Exercise](#your-first-15-minute-exercise) · [Builds](#build-and-widen-the-test-run)

Start with an in-memory text field. You can debug a lost edit without installing gram, granting Accessibility access or loading a model.
Budget 10 minutes for the map, 15 for the exercise and the rest for the build. A cold dependency build can take longer.

## What runs where

gram works in the focused editor. Fix applies small Corrections, Review asks about each step and Rewrite previews a replacement.
Opt-in Quiet hints count possible changes. The writer still decides when to edit.
English is the current writing language. Apps must expose enough information to identify and safely edit the field.

A daemon is the process that stays running between commands. Rune draws its windows on the main thread.
Tokio schedules background work. D-Bus carries messages between processes on Linux.
AX means macOS Accessibility. AT-SPI2 is the Linux accessibility interface.

```text
Linux                                      Apple Silicon macOS
Hyprland bind → gram trigger               gram trigger       Rune global shortcut
      │ session D-Bus                          │ private Unix socket    │
      └──────────────────────┬─────────────────┴────────────────────────┘
                  gram daemon (one process)
      ┌──────────────────────┴─────────────────────────────────────┐
      │ Tokio tasks: control → Core → SurfaceState → Rune main loop│
      │                ↑        │                       │ AppKit  │
      │                └────────┼──── card actions ──────┘ on Mac  │
      │                         ├── built-in spelling              │
      │                         ├── Provider ── Unix socket ───────┼→ llama-server
      │                         └── PlatformAdapter                │   (local model)
      └───────────────────┬─────────────────────┬──────────────────┘
                 Linux    │                     │ macOS
         AT-SPI2 ↔ editor │                     ├─ AX ↔ editor
         D-Bus ↔ fcitx5 + C++ add-on            ├─ AXObserver thread
                 (keys, guarded commits)        └─ CGEventTap + focus worker
```

The shortcut registered by Rune enters the daemon directly. The Mac control socket accepts CLI commands.
The model socket is separate. A model crash can end a request without taking down the editor or daemon.

The [six crates](../../Cargo.toml) separate desktop access and drawing from the decisions in Core.

- [gram-core](../../crates/gram-core/src/lib.rs) decides what happens next. [gram-spelling](../../crates/gram-spelling/src/lib.rs) supplies offline spelling candidates.
- [PlatformAdapter](../../crates/gram-core/src/platform.rs) lets Core ask [gram-linux](../../crates/gram-linux/src/lib.rs) or [gram-macos](../../crates/gram-macos/src/lib.rs) about a field. The [C++17 module](../../addon/gram.cpp) lives inside fcitx5 because its add-on API is C++. Keep correction decisions out of that process.
- [gram-shell](../../crates/gram-shell/src/lib.rs) draws the state and returns actions. Core needs no window toolkit.
- [gram](../../crates/gram/src/bin/gram/daemon.rs) connects them. It owns the CLI, daemon, configuration and model clients.

## Set up a safe test command

Start at the repository root with `rustup`. Install the [Linux libraries](../onboarding.md#system-libraries) or [Apple Silicon prerequisites](../onboarding.md#macos-apple-silicon) for macOS 14 or later.
The [toolchain file](../../rust-toolchain.toml) pins Rust 1.99.1, rustfmt and Clippy.

Paste this into Bash or Zsh. Each call uses a subshell so your terminal keeps its normal desktop settings.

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

On Linux, point D-Bus at a nonexistent socket and give runtime files a private directory.
Otherwise a test of a missing daemon or keyring can find your real one.
Tests that need a bus can start their own.

> This function isolates Linux test connections. Desktop tests need a [private session](../onboarding.md#5-live--headless-desktop-checks).
> Leave your running services, dotfiles and other windows alone. Stop if a password or keyring prompt appears.

## Your first 15-minute exercise

Run these two cases on either platform. Once compiled, the focused cases take seconds.
Look for one passed test per command. A filter that runs zero tests proves nothing.

```sh
gram_test -p gram-core --test core_seam an_interrupted_fix_reports_and_undoes_only_the_applied_corrections -- --exact
gram_test -p gram-macos --test core_replace core_partial_apply_builds_undo_only_for_confirmed_prefix_and_reverts_cleanly -- --exact
```

1. Open [the Core case](../../crates/gram-core/tests/core_seam.rs). Find `limit_next_replace(1)`. The fake editor accepts only the first of two edits.
2. Predict the intermediate text. It reads `Keep the dog runing today.` The second typo stays. One captured Undo restores `Keep teh dog runing today.`
3. Try a test-only change. Insert `assert_eq!(adapter.field_text().as_deref(), Some("Keep teh dog runing today."));` just before `adapter.limit_next_replace(1);`. Rerun the first command. Remove your extra assertion when done.
4. Compare [the Mac case](../../crates/gram-macos/tests/core_replace.rs). It drives the adapter through a fake AX implementation. On Linux this exercises Mac write logic without calling AppKit.

[FakePlatformAdapter](../../crates/gram-core/src/testing/platform.rs) stands in for the desktop. [FakeClock and FakeCorrector](../../crates/gram-core/src/testing/mod.rs) let you control time and results.
For a first contribution, change one event in a fixture and assert what must stay untouched.

## Build and widen the test run

### Linux add-on

On Linux x86-64, build the add-on separately. Cargo does not compile C++ for fcitx5.

```sh
cmake -S addon -B target/addon -G Ninja
cmake --build target/addon
```

[The build](../../addon/CMakeLists.txt) produces `target/addon/libgramaddon.so` and `gram.conf`. Leave both there.

### Mac signature tests

On Apple Silicon, skip CMake. Before workspace tests, put OpenSSL 3 on your path for the signature fixture.

```sh
brew install openssl@3
export PATH="$(brew --prefix openssl@3)/bin:$PATH"
```

### Tester and development builds

On either platform, compare the [two builds](../../crates/gram/Cargo.toml). These commands assume Cargo's default target directory.

```sh
cargo build --locked -p gram --no-default-features
target/debug/gram build-info     # development
cargo build --workspace --locked
target/debug/gram build-info     # local-only
```

| Build | What the binary can do |
| --- | --- |
| Default `local-only` tester | Local AI and built-in spelling. Cargo removes external provider clients, remote dispatch and credential handling. Saved connections stay dormant. Model downloads still need consent. |
| Development with `--no-default-features` | Also supports configured providers and key stores. A configured remote provider can receive the passage. Use synthetic text in tests. |

Both builds write the same binary path. Quit an old daemon before switching builds for desktop work.
Optimization with `--release` does not select the provider set.

When you need broader coverage, run the [CI checks](../../.github/workflows/ci.yml) for your change.
On a Mac, use a disposable account for the full suite. Native fixtures can open windows or use a test Keychain service.
Look for `SKIP:` if Accessibility is unavailable.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
gram_test --workspace
gram_test --workspace --no-default-features
```

Linux CI tests both configurations. Mac CI runs the default workspace suite.
The tester can hide a broken provider import. The development build can miss an accidental dependency on credentials in the tester.
For the next edit, [pick the smallest relevant test](README.md#i-want-to-change).
