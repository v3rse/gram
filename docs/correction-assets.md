# Correction assets

The Linux x86-64 release bundle and the opt-in macOS dev bundle supply the
per-tensor int8 Proofbird weights and the ONNX Runtime CPU library. Asset pins in
`crates/gram/src/correction_assets.rs`, `scripts/prepare-proofbird.py`, and
`scripts/build-release.sh` are keyed per target triple (`x86_64-unknown-linux-gnu`
and `aarch64-apple-darwin`). Targets without pins fail before loading or
downloading assets.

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
- **ONNX Runtime (`aarch64-apple-darwin`)**. The official
  [Microsoft ONNX Runtime 1.32.0 macOS arm64 wheel](https://files.pythonhosted.org/packages/6f/a4/480cd367bc135dd9951c89d461cc6af6be9302cd2ce91e231f6cb0e7ee1b/onnxruntime-1.32.0-cp312-cp312-macosx_14_0_arm64.whl)
  matches the [PyPI release SHA-256](https://pypi.org/pypi/onnxruntime/1.32.0/json)
  `d52510bbbcc880c13b826f7d75cdf33ac5cf0bb864d960000fc29ce73f0cb83e`.
  Its `onnxruntime/capi/libonnxruntime.1.32.0.dylib` is 35,272,344 bytes, with SHA-256
  `fa585fabbea65b823b9a8f7e27d46aee3989d1be7e36b528203d3a1fd613aae7`.
- **Local Rewrite (`aarch64-apple-darwin`)**. The official
  [llama.cpp b12867 macOS arm64 archive](https://github.com/ggml-org/llama.cpp/releases/download/b12867/llama-b12867-bin-macos-arm64.tar.gz)
  is 16,968,447 bytes and matches the [GitHub release asset SHA-256](https://api.github.com/repos/ggml-org/llama.cpp/releases/tags/b12867)
  `86770616da1c5b9057890adb6d47f101eac06bca20303e00bb24fb23b03393c2`.
  The local Provider checks the archive before unpacking it. See [Rewrite](rewrite.md#local-provider).

The [Hex spike](hex-correction-spike.md#reproduce) prepares its own pinned model
in a developer cache.

## Release checks

Use the [published licenses for the pinned versions](adr/0010-published-correction-licenses.md).
For each release version, platform and package, inspect the actual archive or app and the installed files.

1. Match the shipped and downloaded files to the [release inputs](#release-inputs).
   Compare SHA-256 hashes for the original weights, converted weights and support files against
   [the preparation script](../scripts/prepare-proofbird.py).
2. Compare the hashes of embedded Harper files with their counterparts at the revision in [Cargo.lock](../Cargo.lock).
   Inspect the tagger, chunker weights and vocabulary even in executables built without Proofbird.
3. Inspect the license texts, copyright notices, attribution and [Proofbird notices](#proofbird-notices).
   Make sure that modified files carry prominent notices of the changes, including the conversion below.
   Compare `gram licenses` with the packaged notices.
4. In Settings → Help & Troubleshooting → Credits, look for Proofbird, Wikipedia and Harper.

If the files differ from the pins or required notices are missing, stop distribution until you resolve the mismatch.

## Proofbird notices

Gram's [NOTICE](../NOTICE) starts with the complete [upstream NOTICE](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/NOTICE).
The next section identifies Gram's conversion of FP32 `model.onnx` to
per-tensor int8 `model.per-tensor.onnx` with ONNX Runtime dynamic quantization.
The same notice appears in `gram licenses`. Keep the Apache [LICENSE](../LICENSE)
and both ONNX Runtime files (the MIT `LICENSE` and `ThirdPartyNotices.txt`) with the model.

- In the Linux archive, look for `share/LICENSE`, `share/NOTICE`,
  `share/THIRD_PARTY_LICENSES.txt` and `share/onnxruntime/`. The Arch package
  installs these under `/usr/share/licenses/gram-writing-bin/`.
- In the macOS app, inspect `Contents/Resources/` as listed below.
  `proofbird/NOTICE` also carries the original upstream file on its own.

## macOS dev bundle

Install `uv` and run `scripts/mac-dev.sh --correction-assets` on Apple Silicon.
The bundler stages these files before signing `gram.app`.

| Bundle path | Contents |
| --- | --- |
| `Contents/Resources/proofbird/` | Proofbird weights, configuration, tokenizer, verb vocabulary, and notice |
| `Contents/Frameworks/libonnxruntime.1.32.0.dylib` | ONNX Runtime CPU library from the pinned wheel |
| `Contents/Resources/` | gram's license and notice, plus `ONNXRuntime-LICENSE` and `ONNXRuntime-ThirdPartyNotices.txt` |

Add `--dmg` to create a [private tester disk image](onboarding.md#private-tester-disk-image-on-apple-silicon).
The image contains the signed app and these files. Local Rewrite stores
its downloaded model and runtime in the user data directory.

Microsoft's wheel already carries an ad-hoc signature on the dylib. The
bundler checks the staged library's file type, size, SHA-256, and existing
signature. It clears extended attributes and signs the app with the selected
dev identity (ad-hoc in CI). The app gets a new signature. The dylib must
remain a regular file with the same size and SHA-256. The bundler then checks
the signature of the whole bundle. At startup,
`CorrectionAssets::load` checks the same dylib SHA-256 and checks every model
file before it loads ONNX Runtime. A missing or changed file leaves Correction
unavailable. Rebuild the bundle to restore its sealed assets.

The `macos` CI job pins `uv` to 0.13.12 and reuses the executable it built.
The dev disk image omits Correction assets and stays on the runner.
CI builds a separate temporary image with the pinned assets and mounts it
read-only. The regular downloader stages and verifies Rewrite assets in an
isolated data directory.
With IP connections blocked, the mounted app checks its own files with
`gram doctor`. The Fix test loads the mounted model and runtime and corrects
a fixture field. CI removes the private image after the test.
The maintainer's Mac is needed for the
[offline Rewrite smoke, live desktop checks, and Correction benchmark](onboarding.md#offline-fix-and-rewrite-on-macos).

## Linux install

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
If a file is missing or corrupt, gram starts with Fast Correction unavailable.
`gram doctor` checks the same files.

On Linux, open **Settings → Help & Troubleshooting → Correction assets** and
select **Repair files** to check and repair the installed files. Fast Correction
checks text on your device. Repair can download missing support files. If you
are offline, continue setup and select **Repair files** again when you reconnect.
If repair fails, **Technical details** shows the reason. If gram cannot restore
the model or runtime from the local installation, reinstall gram from a release
bundle.

For the in-window **Welcome → Practice** onboarding flow,
`gram::correction_assets::fix_practice_text` falls back to built-in Harper
spelling (`CorrectionPipeline::spelling_only`) when Proofbird grammar weights or
ONNX Runtime are missing so a clean offline profile can fix and undo the
practice sentence before setup finishes. `CorrectionPipeline::is_available()`
stays `false` and the default **Fast** Correction engine on the live desktop
still requires verified Proofbird weights and ONNX Runtime (configured LLM
Rewrite **Provider** tiers remain separate).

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
