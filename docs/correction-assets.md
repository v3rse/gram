# Correction assets

Gram includes spelling and downloads Local AI separately. [ADR 0011](adr/0011-local-ai-default.md) covers model selection. [ADR 0012](adr/0012-remove-proofbird.md) retires the bundled Proofbird engine.

## Release inputs

- [gram-spelling](../crates/gram-spelling/) uses Harper and the [word frequency list](../crates/gram-spelling/data/THIRD-PARTY.md). The executable includes both. [Instant spelling-only Fix](config.md#labs), Live spelling, Practice and Try it share the Dictionary and work offline on a new profile.
- By default, local Fix, Review, Quiet hints and Rewrite share the selected Qwen3.5 model and `llama-server`. The user chooses Fast, Balanced or Accurate and approves the download. The [local provider](rewrite.md#local-provider) checks the files against [the pinned catalog](../crates/gram/src/provider/local/assets.rs).
- The [llama.cpp b12867 macOS arm64 archive](https://github.com/ggml-org/llama.cpp/releases/download/b12867/llama-b12867-bin-macos-arm64.tar.gz) is 16,968,447 bytes. Its SHA-256 is `86770616da1c5b9057890adb6d47f101eac06bca20303e00bb24fb23b03393c2`.

## Release checks

1. Inspect the built archive or signed app. The release checks reject Proofbird files, ONNX weights and ONNX Runtime libraries.
2. Compare the embedded Harper tagger, chunker and vocabulary with the revision in [Cargo.lock](../Cargo.lock). [ADR 0010](adr/0010-published-correction-licenses.md) covers the package terms.
3. Compare the distributed license and notices with [LICENSE](../LICENSE) and [NOTICE](../NOTICE). Inspect `gram licenses` for Harper, Rune, Inter and the spelling data credits. Make sure that modified files carry notices of the changes.
4. In Settings → Help & Troubleshooting, look for Harper and Rune. Skip the model download and try Practice and Undo.

## Linux install

[Build the bundle](development.md#build-a-linux-release-bundle) and follow the [release procedure](updates.md#release-procedure). The archive contains the license, notices and `THIRD_PARTY_LICENSES.txt` under `share/`. The Arch package puts them in `/usr/share/licenses/gram-writing-bin/`.

The installer needs no model files. Older profiles can contain `$XDG_DATA_HOME/gram/corrections/proofbird/`, normally under `~/.local/share/`. Gram ignores these files. A normal reset preserves model data. `gram reset --purge` removes the legacy directory along with settings and Local AI downloads.

## macOS dev bundle

On Apple Silicon, `scripts/mac-dev.sh --dmg` places the icon, license and notices in `Contents/Resources/` before signing. Run [the mounted image checks](development.md#offline-fix-and-rewrite-on-macos) to test the signed app. The separate `--rewrite` check downloads the local model and runtime into a temporary directory.
