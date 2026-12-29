# Dependent Corrections in Review

[Review](review.md#steps-and-dependent-corrections) groups an article with the word after it. This experiment measured the errors that separate steps left behind. The [current tests](../crates/gram-core/tests/review.rs) need no model files.

## How it was checked

The [retired test](https://github.com/v3rse/gram/blob/7a83597104ea07e2627e8e031c54ffdd3043ad6e/crates/gram-spelling/tests/review_dependencies.rs) used Proofbird int8 and Harper spelling. Its command at that revision required the pinned model.

```sh
cargo test --release -p gram-spelling --test review_dependencies -- --ignored --nocapture
```

The inputs came from two sets.

* the 58 sentences in `fixtures/corrections/dependent.json`, written to hold two or more errors near each other (article and noun, subject and verb, number and verb, typo and article);
* the 9 email, chat and long samples and the 42 probe sentences from the seeded corpus.

For every text with 2 to 6 Corrections it applies each proper non-empty subset, then runs the pipeline again on the result. Two oracles say a subset left a new error:

1. **The pipeline.** It proposes something that is not one of the Corrections still waiting. A proposal inside text the subset just wrote is counted apart ("re-flagged": the accepted Correction was itself doubtful).
2. **An article rule.** An article disagrees with the word after it (`a able`) where the original had no such pair. The pipeline cannot see this case, as the first run showed.

Run 2026-12-02, Harper 3.3.0, Proofbird int8, ONNX Runtime 1.32.0:

| Run | Texts | Subsets | New pipeline proposals | New article errors | Re-flagged accepted fixes |
|---|---|---|---|---|---|
| Each raw Correction as its own step | 44 | 308 | 0 | **6** | 3 |
| Review steps (article joined to its word) | 44 | 296 | 0 | **0** | 3 |

## Findings

1. **Article and next word (fixed).** The pipeline splits `a aple` into `a → an` and `aple → able` (two engines, two Corrections). Accepting only the spelling leaves `a able`, a new article error. The 6 cases came from two sentences. Review now joins an `a`↔`an` Correction (a real change, not a case change alone) with the Correction that rewrites the word right after it. An independent neighbour, such as a comma deletion, does not join. That is one step, one card (`a aple → an able`) and one guarded replace, so it lands whole or not at all. The rule is `gram_core::review_steps`.
2. **No other pair needed linking.** Across the subsets, the pipeline never found a new problem outside text the subset had just written. This covers subject–verb and number chains (`The childs likes it`, `The cats is sleeping and the dog are barking`, `Their is many reason`), because the pipeline flags each part by itself, so each part is waiting after the other is accepted.
3. **Doubtful Corrections, not dependencies.** The spelling engine gave several suggestions that read wrong. Review makes them visible, so the user can skip them: `aple → able`, `childrens → childrenren`, `tonw → ton`, `writting → writhing`, `runned → runner`, `els → ells`, `falled → fabled`, `buyed → bayed`, `shelterd → shelter`, `informations → information's`. After `childrens → childrenren` is accepted, the pipeline offers `childrenren → children's` (the 3 "re-flagged" cases). None of this depends on another Correction. Test replacement choices on real typing.

## Limits

* The pipeline sees only what it can flag, and its recall is about 60%. A pair whose second half the pipeline does not flag would pass this check. The article rule covers the one such case found. A new pair kind would need its own rule in `review_steps`.
* The article rule joins two Corrections that are right after each other. It does not create an article Correction the pipeline did not propose. An uncorrected `a` before a word whose spelling fix changes its first sound (`a blder → bolder` keeps the sound; a change from consonant to vowel would not) is not handled.
* A step that holds two Corrections shows and counts as one: "Review i/N" and "N fixed" count steps.

## Keep these checks

The [core Review tests](../crates/gram-core/tests/review.rs) cover grouping without model files. [ADR 0012](adr/0012-remove-proofbird.md) retired the original benchmark.
