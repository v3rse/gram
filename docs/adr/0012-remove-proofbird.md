# Remove the bundled Proofbird engine

Accepted for [#374](https://github.com/v3rse/gram/issues/374). This decision supersedes the tagger pipeline in [ADR 0002](0002-guarded-taggers-for-corrections.md) and the Proofbird distribution decisions in [ADR 0009](0009-proofbird-distribution.md) and [ADR 0010](0010-published-correction-licenses.md).

## Decision

[ADR 0011](0011-local-ai-default.md) made Local AI the default for Corrections. Fast, Balanced and Accurate select Qwen3.5 models of 0.8B, 2B and 4B parameters. Local Rewrite shares the model and runtime. An old `engine = "fast"` selects Local AI and preserves the user's model tier.

Remove Proofbird, its ONNX runtime and the experimental Hex guard that depended on both. Retire the installer command, repair step and tagger benchmarks. Keep the Local AI benchmarks, diff guards and Protected text rules.

## Why

No selectable engine uses Proofbird. Bundling its weights and runtime increased download size and required a separate installation and repair path. Setup could flag a missing file even when the selected engine worked.

## Consequences

Linux and macOS packages include built-in Harper spelling for Live spelling, Practice and Try it. These flows share the Dictionary and work before a model download. Desktop Local AI actions require a separate download with consent.

[ADR 0010](0010-published-correction-licenses.md) still applies to Harper and its embedded assets. See the [release checks](../correction-assets.md#release-checks) for required notices. Older Linux installations can still remove legacy files with `gram reset --purge`.
