# Corrections come from guarded taggers, not an LLM, and Mindtype does not ship

- Status: superseded by [ADR 0011](0011-local-ai-default.md) and [ADR 0012](0012-remove-proofbird.md). The training data limits and Mindtype exclusion remain in force.
- Ticket: GRAM-10 "Grilling: Model layer: local runtime and provider interface"
- Inputs: GRAM-3 (local models research), GRAM-9 (benchmark, branch `spike/model-bench`), GRAM-15 (fast Correction engines, branch `research/fast-corrections`, commits `8d3ff79` and `3ed2ce4`)

> [ADR 0010](0010-published-correction-licenses.md) supersedes the tester-only restriction and mandatory replacement below. The original decision and rationale follow for reference.

## Decision

The Correction pass in v1 runs no LLM. It is two fast engines, merged and guarded, inside the daemon:

1. **Proofbird GECToR** (`proofbird/gector-bert-en`, int8 ONNX, Apache-2.0): a tagger that labels each word with an edit. It handles grammar and does no spelling.
2. **Harper spell check only**, on all-lowercase words that both the US and the British dictionary reject. Harper's grammar rules stay off.

Each engine returns edits against the original text. Edits that touch Protected text are dropped. Overlaps go to the higher-priority engine (Proofbird, then spelling). Each Correction stays separate, so Review can accept or reject it on its own.

The **Mindtype** tagger does not ship in any build, including tester builds.

Before any public release, **gram's own tagger** replaces Proofbird. It is trained only on text under CC0 or ODC-BY (no learner corpora, no share-alike text).

The local LLM (Qwen3.5-0.8B on `llama-server`) is for Rewrites only.

## Why

- **The 1 s budget.** No local LLM met it: the best took about 1.6 s p50 and 2.5 s p95 per paragraph. Proofbird plus spelling took about 0.21 s p95.
- **Trust in Apply-and-undo.** Corrections land without review there. Taggers can only make edits from a fixed list and almost never change clean text. LLMs rewrote clean paragraphs, answered questions in the text, and stripped Markdown.
- **No legal risk.** Mindtype was trained partly on CoEdIT GEC data, which the CoEdIT paper traces to non-commercial learner corpora. The user ruled out any legal risk, so it does not ship. Proofbird's training text includes Wikipedia (CC BY-SA 4.0). Whether share-alike reaches model weights is unsettled, so Proofbird is a tester stopgap, not the public-release engine.
- **Training data limits accuracy, not the tagger design.** The original GECToR weights caught 32 of 38 seeded errors at tagger speed, the same level as Qwen3.5-0.8B. They can't ship (non-commercial data), but they show a tagger trained on clean data is the main accuracy lever.

## Considered

- **An LLM pass after the tagger, streamed as more Corrections.** Catches more (Qwen3.5-0.8B: 27 of 31 on paragraphs, against 18 for the v1 stack) but misses 1 s, changes the text twice in Apply-and-undo, and costs memory. Can be added later behind a "+N" key that opens the extra Corrections in Review, if testers report missed errors.
- **Mindtype + Proofbird.** 25 of 38, against 23 of 38 without Mindtype. Rejected for the licence risk.
- **Harper with all rules.** Fast and Apache-2.0, but its spell check changed names (`Okafor` → `Orator`), and its grammar rules made wrong changes and damaged protected text.
- **SymSpell for spelling.** Same catch rate as Harper's spell check, more wrong changes (`frontend` → `fronted`, `dont` → `done`).
- **Tiny T5 seq2seq models.** Caught many errors but damaged names, links and code.
- **nlprule (LanguageTool rules in Rust).** Unmaintained since 2022, and its rule files are LGPL-2.1.

## Consequences

- v1 catches about 60% of seeded errors (23 of 38). Expect testers to notice misses, mostly past tense in stories.
- gram's third-party licence file keeps Proofbird's `NOTICE`, credits Wikipedia (CC BY-SA 4.0), and the About page credits Proofbird, as its model card asks.
- Building gram's own tagger (data pipeline, training, an independent test set) is about 3–5 weeks for one developer and needs a rented GPU. It blocks the public release, not tester builds.
- The "both dictionaries" spelling rule and the merge rule come from small test sets. Check them again on real typing. Some Corrections depend on each other; accepting only one could leave a new error. Check this when Review is built. (Checked in GRAM-35: one pair needed linking, an article and the word after it. See `docs/review-dependencies.md`.)
- Timings came from Python. The Rust build should be at least as fast, but measure it.
