# Require a licensing review before public distribution of Proofbird

- Status: superseded by [ADR 0010](0010-published-correction-licenses.md). Originally accepted (2026-12-26) for [#335](https://github.com/v3rse/gram/issues/335)
- Amends the replacement requirement in [ADR 0002](0002-guarded-taggers-for-corrections.md) and its reference in [ADR 0005](0005-optional-diff-guarded-llm-corrections.md)

The following decision and checklist are historical. Use the current [release checks](../correction-assets.md#release-checks).

## Original decision

Keep Proofbird and Harper spelling as the default Fast Correction engines.
Gram can distribute `proofbird/gector-bert-en` revision
`1b999f25dd798388efa517dd0ab7c8746b90b75c` publicly only after a focused
licensing review approves the files in the build. Record the decision in
[#336](https://github.com/v3rse/gram/issues/336) under the
[public release checklist](https://github.com/v3rse/gram/issues/22).
That review remains pending. Neither this decision nor a code review grants
permission to publish.

Training a tagger in [#12](https://github.com/v3rse/gram/issues/12) is optional
accuracy work. Fast remains its baseline. Keep ADR 0002's training data limits
for that work. Mindtype stays out of all builds, including tester builds.
Exclude models with noncommercial or otherwise incompatible terms.
All other release requirements still apply.

## Why review this revision

The [pinned model card](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/README.md#licence-and-attribution)
lists the weights and repository files under the [Apache License 2.0](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/LICENSE).
It asks distributors to keep the [upstream NOTICE](https://huggingface.co/proofbird/gector-bert-en/blob/1b999f25dd798388efa517dd0ab7c8746b90b75c/NOTICE)
and credit Proofbird where users can see it.

The training text has separate terms. The card identifies Wikipedia
(CC BY-SA 4.0), Tatoeba (CC BY 2.0 FR) and European Parliament proceedings
via Europarl. Whether obligations such as Wikipedia's share-alike term
extend to the distributed weights remains unsettled. Review that question for
the actual files before deciding whether Gram needs a replacement.

## Evidence required for each build

1. Identify the release version, platform and package. Record the revision,
   [source and converted SHA-256 hashes](../correction-assets.md#release-inputs)
   and the files distributed or fetched during installation. Match the files
   against the pins in [the preparation script](../../scripts/prepare-proofbird.py).
2. Assess the model and training terms, including any obligations that reach
   the converted model. Review the [Apache redistribution conditions](https://www.apache.org/licenses/LICENSE-2.0#redistribution)
   and whether the notice accompanying the modified file meets them.
3. Inspect the [packaged notices](../correction-assets.md#proofbird-notices)
   in the actual Linux archive or Apple Silicon app. Confirm that the license,
   original credits and upstream notice remain intact. Check that Gram names
   the conversion from FP32 ONNX to per-tensor int8 and the resulting file.
   Verify the Proofbird and Wikipedia credits in Settings → Help & Troubleshooting → Credits.
4. Record the reviewer, date, scope, decision, reasons, evidence and any
   conditions. Keep confidential advice private. Block public distribution
   if approval is missing, questions remain open or conditions are unmet.
   Review changes to the revision, terms, conversion or covered files before
   distributing them.
