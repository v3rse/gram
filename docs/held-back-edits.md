# Regression cases for unwanted edits

The shipped [Correction guards](rewrite.md#what-llm-corrections-leave-as-written) exclude these experimental rules. The experiment ran after `diff_llm_corrections` on local Corrections only. It never filtered Rewrite. Keep these cases when testing changes at that boundary.

The [original study](https://github.com/v3rse/gram/blob/ad3e9196ceb0b4e9c191c06ac33ee92f67e1ec60/docs/held-back-edits.md) records the fixed targets, results per rule, model comparison and limits. On the [human-written set](correction-benchmark.md#human-written-evaluation-set), four filters cut extra edits from 120 to 42 on `dev`. They retained 150 of 151 wanted word edits. The limit was 40 extra edits. The study did not use `sealed`. Decide on a new target before a maintainer runs that split once on reviewed code.

## Experimental rules

The shared diff (`diff_llm_corrections`) says which edits are safe to make. The rules ran after
it and decided which of those gram applies on its own. An edit can be held back in part: from
"we leave tommorow" to "We leave tomorrow." the word goes through and the full stop does not.

| Rule | Holds back | Still goes through | Why it should hold for other text | Needs English |
| --- | --- | --- | --- | --- |
| 1. Punctuation | An edit that changes only punctuation, such as a comma, a hyphen or three dots made one | `dont` to `don't`, `it's` to `its`, a missing space, a joined or split word | Writers differ on commas and stops. A model has one habit and applies it to every sentence. | No |
| 2. Casual word | `gonna` to `going to`, `kinda` to `rather` | `gona` to `gonna` | The writer chose the tone. | A list of 25 words |
| 3. Dropped word | A word that says something disappears | `the the` to `the`, `discuss about` to `discuss`, a word that moved | Taking out "honestly" takes out something the writer said. | A list of grammar words, which may be dropped |
| 4. Other word | A word gives way to an unrelated one, such as `awful` to `terrible` | Typos, word forms, `went` to `gone`, `in` to `at` | A fix keeps most letters of a word. A synonym does not. | Irregular verbs, and small words that people mix up |

Three things keep most results in one piece. [Known faults](#known-faults) lists where they fail:

- If a full stop is held back, the capital after it is too. "fine thanks" does not become "fine
  Thanks".
- If a word is held back by rule 4, so is an article or verb right beside it that the model changed
  to suit its own word. "A nice idea" does not become "an nice idea".
- Rules 2 to 4 leave alone any change that holds a "not", and any word that moved. These can
  belong to a change elsewhere in the sentence.

In another language, rule 1 works as it is. Rules 3 and 4 work without word lists, but they then
hold back more, because every word counts as one that says something.

## Known faults

The review found these with invented sentences, on `b7be275`. They are not fixed. Fix them before
any version of the rules ships.

| As written | The model's answer | Experimental output | Fault |
| --- | --- | --- | --- |
| The kids outside are loud. | The baby outside is loud. | The kids outside **is** loud. | The verb is only held back right beside the held-back word. This is a new mistake. |
| we met John yesterday | we met. Then John yesterday | we met **Then** John yesterday | An added word takes its capital from the name after it. |
| it broke, send help | it broke. Please send help | the model's answer | Rule 1 misses punctuation that changes together with an added word. |
| It was an old blue car. | It was a blue car. | the model's answer | Rule 3 misses a dropped word beside a changed article. |
| You should call him. | You call him. | the model's answer | Rule 3 lets any grammar word go, also one that carries meaning. |
| Close the teh door. | Close the door. | nothing changes | Rule 3 does not see that "teh" repeats "the". |
| I live a London. | I live in London. | nothing changes | Rule 4 knows "in" for "at", but not "in" for "a". |

## Reproduce

On `t3/hold-back-model-edits-experiment` at `b7be275`, `external_correction_benchmark` scores one set of answers twice, with and
without the rules, and prints totals only. See
[Run an external corpus](correction-benchmark.md#run-an-external-corpus) and
[Reproducing target checks](correction-benchmark.md#reproducing-target-checks) for the variables.
Without `GRAM_BENCH_MODEL` it runs the shipped model.

`GRAM_BENCH_ANSWERS=/path/outside/the/repository.json` saves the model's answers, or replays them if
the file exists. That file holds the corpus text. Do not set it for a `sealed` run.

The tests for the rules are in `crates/gram-core/tests/llm_hold_back.rs` on that branch. Each rule has
cases that it must leave alone.
