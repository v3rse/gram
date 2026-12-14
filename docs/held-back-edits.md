# Holding back unwanted edits from the local model

Issue [#197](https://github.com/v3rse/gram/issues/197) asks whether simple rules can stop the
local model's unwanted edits without losing its good ones. This is a bounded experiment. It may
end with nothing to ship.

## Target

Written on 2026-12-14, before any rule was written and before any answer of the model was read.

The base is one run of Gemma 4 E2B on the `dev` split of the
[human-written set](correction-benchmark.md#human-written-evaluation-set-17), 155 items with
errors and 150 clean controls. The rules must reach all of these together:

| | Unfiltered today | Target |
| --- | ---: | ---: |
| Clean controls changed | 15 of 150 | 5 or fewer |
| Extra edits, words and punctuation together | 120 | 40 or fewer |
| Wanted word edits found | 151 | 129 or more (85%) |
| Exact items | 53 | 54 or more |
| Fixes of a missing apostrophe (`dont` to `don't`) | as measured | the same |
| Sentences where a rule adds or drops a "not" that the model's full answer does not | | none |

The rules would also apply to the model that gram ships, Qwen3.5-0.8B. So shipping has a second
condition. The shipped model runs once on `dev`, after the rules are final, and no rule is tuned
on it. With the rules on, it must not have fewer exact items or more changed controls than
without them, and it must keep at least 85% of the wanted word edits it finds.

## Method, fixed in advance

- One model and one prompt. The raw answers are saved once, outside the repository. Every rule
  runs over the same answers.
- The first rule holds back an edit that changes only punctuation. It is measured alone. At most
  three more rules may follow, each aimed at a counted kind of extra edit. Each is measured alone
  and with the others.
- Rules are designed on the open sources of `dev` only. The sentences of the non-commercial
  sources are not read until the rules are fixed. Those sources only measure.
- Every rule needs a reason that should hold for text nobody has seen. No rule may name a single
  sentence.
- The maintainer runs the `sealed` split once, on the reviewed commit.
- If no set of rules meets the target, only this page is merged.
