# Keep the Correction pipeline independent of the writing language

- Status: accepted (2026-12-14)
- Planned first use: [Protect the writer's intent in Corrections (#173)](https://github.com/v3rse/gram/issues/173), which is parked
- Builds on [ADR 0002](0002-guarded-taggers-for-corrections.md) and [ADR 0005](0005-optional-diff-guarded-llm-corrections.md)

## Decision

[ADR 0012](0012-remove-proofbird.md) retires the Fast pipeline discussed below. This record sets a direction. The interface described here is not built yet.

Use one validation interface for Fast, the local LLM and the configured Provider. Start with English. Adding a writing language should require its own linguistic checks, suitable engines and test cases. The code that applies, reviews and undoes Corrections should stay the same.

| Responsibility | Owner |
| --- | --- |
| Check edit ranges, overlaps, Protected text and field freshness. Apply linked edits together and restore the original on undo. | Shared core |
| Choose suitable engines and dictionaries for the writing language. Supply word and sentence boundaries where they matter, recognize spelling variants and assess changes to meaning. Guess which capitalized words are names. | Language-specific code |
| Propose edits or corrected text. | Correction engine |

The interface takes the original passage and proposed edits against that original. Language-specific code identifies edits that depend on each other and returns a decision for each group. The core can accept a group, withhold it for Review or drop it. A language decision can never override a core safety check.

URLs, email addresses, numbers, code, Markdown marks, embedded-object placeholders and Dictionary words are Protected text in every writing language, and the core protects them. Guessing which capitalized words are names depends on the language, so language-specific code does it and the core enforces the result. This includes [ADR 0005](0005-optional-diff-guarded-llm-corrections.md)'s exception for listed typos at the start of a sentence.

Fast still merges its engines as before. An edit that touches Protected text is dropped before it can claim a range, and the higher-priority engine wins an overlap ([ADR 0002](0002-guarded-taggers-for-corrections.md)). The core's overlap check applies to the merged result. Neither step may leave part of a dependent group behind. Language-specific code may also restore the writer's own forms in a model's answer before it is compared with the original, as ADR 0005 describes.

Validate the text that would actually reach the field. If a protection check removes part of a group, withhold the whole group. Review must let the writer accept or skip linked changes together. A streaming engine must finish the relevant group before gram offers or applies any part of it. The local LLM does this by sentence ([#111](https://github.com/v3rse/gram/issues/111)): its sentence rules are language-specific, and the core takes only finished parts.

## Why

The English tagger and spelling dictionary already specialize in English. The shared LLM diff also knows English contractions and calls code that preserves US and British forms. Review links a change between `a` and `an` to the next word. Adding verb lists and clause rules to each correction path would tie all engines to English and duplicate the same decisions.

Checking each edit alone can turn “with out teh coat” into “without out teh coat”. Counting negatives in a sentence also misses changes in meaning. “I will not call but I will write” and “I will call but I will not write” each contain one “not”. Rejecting every edit in a suspect sentence would lose independent fixes such as “teh” to “the”.

## First implementation

#173 is parked. When it restarts, put the English intent check behind the interface. Keep an ambiguous change such as “dint” to “did” out of automatic application. Allow “dont” to “don't” and retain a separate spelling fix when it is safe on its own. If the check cannot establish which edits are independent, leave the affected text alone.

Move existing English spelling, writer-form and article-linking rules behind this boundary as those paths change. Keep Fast offline. This decision adds no model call, language detector, Settings control or new language support. When language selection is available, an unsupported or uncertain passage must not silently fall back to automatic English corrections.

## Verification

Run shared tests with a substitute language implementation to check that the core respects grouping, Protected text, Review and undo without consulting English vocabulary. Exercise Fast and the LLM diff with the same intent cases, including edits arriving in different orders.

For each supported language, measure meaning changes that slip through, useful fixes that get blocked, unwanted edits on clean writing and latency. Include examples written by speakers of that language. Report results separately by language and engine. A model's ability to generate text in a language is insufficient evidence for automatic Corrections.
