# Use the published licenses for Proofbird and Harper

- Status: [ADR 0012](0012-remove-proofbird.md) supersedes the Proofbird terms and baseline below. The Harper decision for [#343](https://github.com/v3rse/gram/issues/343) remains in force.
- Supersedes [ADR 0009](0009-proofbird-distribution.md)

## Decision

Gram relies on the published Apache-2.0 terms for the pinned Proofbird files
and Harper packages, including Harper's embedded assets. The ordinary
dependency and [release checks](../correction-assets.md#release-checks) apply.
Gram does not require upstream correspondence, a complete training history
or separate licensing approval for each build.

## Published terms

- **Proofbird GECToR English 2.0.0** at `1b999f25dd798388efa517dd0ab7c8746b90b75c`.
  The [model card](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/README.md)
  lists the weights and repository files under [Apache-2.0](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/LICENSE).
  Gram converts the weights to int8 and keeps the [upstream NOTICE](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/NOTICE).
- **Harper 3.3.0** at `8ad653e68d1dd4a809b3d1124249cad8573a4731` in [Cargo.lock](../../Cargo.lock).
  The manifests for [harper-core](https://github.com/Automattic/harper/blob/8ad653e68d1dd4a809b3d1124249cad8573a4731/harper-core/Cargo.toml),
  [harper-brill](https://github.com/Automattic/harper/blob/8ad653e68d1dd4a809b3d1124249cad8573a4731/harper-brill/Cargo.toml)
  and [harper-pos-utils](https://github.com/Automattic/harper/blob/8ad653e68d1dd4a809b3d1124249cad8573a4731/harper-pos-utils/Cargo.toml)
  declare Apache-2.0. Gram applies those package terms to the tagger,
  chunker and vocabulary files that [harper-brill includes](https://github.com/Automattic/harper/blob/8ad653e68d1dd4a809b3d1124249cad8573a4731/harper-brill/src/lib.rs).

Training datasets have their own terms. Those terms alone do not establish
a restriction on the distributed models. This policy changes no third-party
terms and makes no finding about the full training history of either model.

## Consequences

Follow the redistribution conditions in [section 4 of Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0).
Reassess the affected files before distribution if a dependency version,
revision, conversion, file set or license changes. Do the same if specific
evidence points to conflicting terms. Exclude files with noncommercial or
otherwise incompatible terms. Mindtype stays out of all builds.

Fast remains the default and the baseline for [optional accuracy work](https://github.com/v3rse/gram/issues/12).
[ADR 0002](0002-guarded-taggers-for-corrections.md) still limits the training
data for Gram's own tagger. Routine CI keeps bundles on the runners.
This decision does not authorize distribution or change the
[release procedure](../updates.md#release-procedure).
