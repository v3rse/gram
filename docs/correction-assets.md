# Correction assets for the tester build

The Linux x86-64 release bundle supplies the per-tensor int8 Proofbird weights
and the ONNX Runtime CPU library. Correction asset pins in
`crates/gram/src/correction_assets.rs`, `scripts/prepare-proofbird.py`, and
`scripts/build-release.sh` are keyed per target triple (`x86_64-unknown-linux-gnu`
and `aarch64-apple-darwin`). On `aarch64-apple-darwin`, the ONNX Runtime dylib
(`libonnxruntime.1.32.0.dylib`) is explicitly unpinned until [#40](https://github.com/v3rse/gram/issues/40)
signs it and pins its SHA-256; unpinned and unknown targets fail closed with a clear
error in `CorrectionAssets::for_installation`, `scripts/prepare-proofbird.py --runtime`,
and `scripts/build-release.sh` (non-`--fixture` or `--fetch`).

The installer checks the release archive's
SHA-256 before extraction and provisions the model before starting the daemon
(GRAM-44). The runtime library stays with the version of `gram` it ships with.
The model stays in the user data directory across upgrades.

## Release inputs

- **Proofbird**. Run `uv run scripts/prepare-proofbird.py` at build time. It
  downloads the [pinned upstream model](https://huggingface.co/proofbird/gector-bert-en/resolve/1b999f25dd798388efa517dd0ab7c8746b90b75c/model.onnx)
  and checks its SHA-256, `4c495ec456d66705bd8720ea1d3cb61641b80841bcde648ca0661014cc64dbf5`.
  The pinned quantizer produces `model.per-tensor.onnx`, SHA-256
  `5526337897d5a46a24843f72044354441f78a0f183fecbb9e9bbcd3b40e64bf5`.
  Include this file in the release archive as an installer input.
- **ONNX Runtime (`x86_64-unknown-linux-gnu`)**. Download the [Microsoft ONNX Runtime 1.32.0 Linux x86-64 CPU wheel](https://files.pythonhosted.org/packages/a3/81/55845186c20cba59f614991f4065dea148e48eeb9749893768c85ce64327/onnxruntime-1.32.0-cp312-cp312-manylinux_2_28_x86_64.whl)
  and check its SHA-256, `99e1074c4b2197accd5073052a465361be17b89c093b8ffb6e6bd8f986c52df8`.
  Extract `onnxruntime/capi/libonnxruntime.so.1.32.0` into `lib/` beside the
  release binary. The library's SHA-256 is
  `6c1585d1bbf45b0712ea4a21b705c5fcb4ba04ff2e30f1fbf81a49faf658638f`.
  This CPU library runs without Python and needs glibc 2.28 or newer.
- **ONNX Runtime (`aarch64-apple-darwin`)**. Unpinned until
  [#40](https://github.com/v3rse/gram/issues/40) signs `libonnxruntime.1.32.0.dylib`
  and records its SHA-256, wheel checksum, and byte size in `crates/gram/src/correction_assets.rs`,
  `scripts/prepare-proofbird.py`, and `scripts/build-release.sh`. Passing `--target`
  selects the target entry in both scripts (`--runtime --target aarch64-apple-darwin`
  and non-`--fixture` / `--fetch` builds fail closed until pinned).

Include the project's [NOTICE](../NOTICE) in the generated third-party licence
file. Keep the pinned [Proofbird NOTICE](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/NOTICE)
and the ONNX Runtime wheel's `onnxruntime/LICENSE` (MIT) and
`onnxruntime/ThirdPartyNotices.txt`. ADR 0002 limits Proofbird to tester builds.

The [Hex spike](hex-correction-spike.md#reproduce) prepares its own pinned model
in a developer cache.

## Install

The installer unpacks into `~/.local/share/gram/versions/<version>` and points
`~/.local/share/gram/versions/current` at it (ADR 0001). The spec text names
`~/.local/share/gram/current`; the ADR wins, and `gram doctor` prints the ADR
path. `~/.local/bin/gram` points through `current`. The fcitx5 descriptor uses
an absolute `Library=` path through `current`, with no `.so` suffix.

After verifying the archive SHA-256 and unpacking, run the unpacked executable
before activating it.

```sh
./gram install-correction-assets ./model.per-tensor.onnx
```

The command checks the bundled library and int8 weights and fetches the
configuration, tokenizer and verb vocabulary from the pinned Proofbird
revision over HTTPS with `curl`. It checks each file's SHA-256 before placing
it in `${XDG_DATA_HOME:-$HOME/.local/share}/gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c`.
Rerunning the command reuses valid files and repairs corrupt ones. The installer
can discard the temporary copy of `model.per-tensor.onnx` after provisioning.

At startup the daemon checks the installed hashes and loads both engines before
registering the Fix command. It disables ONNX Runtime telemetry before the
library loads. The runtime API's `with_telemetry(false)` switch comes too late:
the official library starts its telemetry provider during initialization and
reads the `ORT_DISABLE_TELEMETRY` environment variable then (see ONNX Runtime's
[docs/Privacy.md](https://github.com/microsoft/onnxruntime/blob/main/docs/Privacy.md)).
So `main` sets the variable first, and `Proofbird::load` refuses to load unless
it is `1`. `.cargo/config.toml` sets it for `cargo test`. Measured: with
neither set, the daemon writes `$XDG_CACHE_HOME/Microsoft/DeveloperTools/.onnxruntime`.
Set `GRAM_STAGED_RELEASE` to a staged folder holding `gram`, `lib/` and `data/`
and run `cargo test -p gram --test correction_assets -- --ignored`. The test
removes any inherited opt-out. It checks the daemon's temporary log for
`step=correction_assets result=ok` and checks that no cache appears.
A missing or corrupt file stops startup with the file path and a reinstall message. GRAM-41 can use
`gram::correction_assets::CorrectionAssets::verify` to report the same checks
from `gram doctor`.

## Live check

Run `scripts/check-privacy.sh /path/to/gram` in an Omarchy session with the
library in the adjacent `lib/` and the model installed. The script runs gram
in a private headless Hyprland session. It checks a GTK entry for both grammar
and spelling Corrections, then removes the model path inside that session and
checks a second entry with the same daemon. It also checks the existing privacy
refusals. To use a development model cache, pass its path in
`GRAM_PROOFBIRD_DIR`. For a source build, the preparation script can supply
both files from the pinned cache and wheel.

```sh
cargo build --locked --release -p gram
mkdir -p target/release/lib
cp "$(uv run scripts/prepare-proofbird.py --runtime)" target/release/lib/
GRAM_PROOFBIRD_DIR="$(uv run scripts/prepare-proofbird.py)" \
  scripts/check-privacy.sh target/release/gram
```
