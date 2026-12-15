# Holding back unwanted edits from the local model

A small local model makes safe edits that nobody asked for. It adds commas and full stops, and it
turns `gonna` into `going to`. gram holds these edits back when the Correction engine is
**Local LLM** ([#203](https://github.com/v3rse/gram/issues/203)).

**With the Local LLM engine, gram no longer fixes most punctuation.** It fixes words.

Two of the four rules from an earlier experiment are built. The [second half](#the-experiment) of
this page is the record of that experiment.

## What gram holds back

`diff_llm_corrections` says which edits are safe to make. Then `hold_back_unwanted` decides which of
those gram applies. Fast, a configured Provider and Rewrite do not use it. That is also true for the
local model if the engine is **Rewrite provider** and the Rewrite provider is **Local**.

| Rule | Stays as the writer typed it | Still corrected |
| --- | --- | --- |
| 1. Punctuation | Commas, full stops, question marks, hyphens between words, dashes, quotes, brackets, symbols and emoji | `dont` to `don't`, `it's` to `its`, `bread,milk` to `bread, milk`, `alot` to `a lot`, `ie` to `i.e.` |
| 2. Casual words | `gonna`, `kinda` and 23 more | `gona` to `gonna` |

An edit can go through in part. From `we leave tommorow` to `We leave tomorrow.`, the word is fixed
and the full stop is not added.

Some words change only together with the punctuation beside them:

- **A capital after a held-back full stop** goes back to what the writer typed. `fine thanks` does
  not become `fine Thanks`. `I`, `NASA` and the start of a new line keep their capital. If the next
  word becomes another word, it stays too. From `my sister, who knows` to `my sister. She knows`,
  nothing changes.
- **An added or dropped word that changes the punctuation around it** is held back with it. `it broke,
  send help` does not become `it broke. Please send help`, and `we met John` does not become
  `we met Then John`. There is one exception. If the only new mark is a comma before the added word,
  gram adds the word without the comma.
- **A missing space** is added behind the writer's own mark. `Wait!What` becomes `Wait! What`, also if
  the model wrote `Wait. What`.
- **A changed word beside such a word**, or the other end of a word that moved, is held back too. If gram
  keeps the `not` in `can not, go`, it must also keep the `can`. A missing apostrophe (`cant`) is still
  fixed. In the same way, `I kinda worry` does not become `I'm kinda worry`.
- **A run of changed words can depend on a held-back rewrite.** If the writer keeps `who` after the
  comma, gram keeps `knows` with it. If the writer keeps `gotta`, gram keeps `finish` with it.
  Gram can still fix a separate typo or swap two adjacent letters in the same run. It can leave
  a nearby spelling change unapplied when it cannot tell whether the change belongs to the rewrite.
- **A closing quote stays with its opening quote.** Gram keeps the quotes in `('go')` and checks
  the resulting text before it accepts a later apostrophe as a possessive fix.
- **A short form keeps its mark.** `approx. ten` does not become `approximately. ten`.

Rule 1 has no word list and works for any language. Rule 2 needs the list of English words in
`crates/gram-core/src/llm_correction/hold_back/english.rs`. The same file says that `I` is always a
capital.

`hold_back_unwanted` returns each held-back edit with its reason, also a mark that is left out of an
edit which goes through. A capital that goes back is not counted on its own. gram does not show
held-back edits or offer them in Review yet. The benchmark counts them.

The Local LLM runs these rules after each complete sentence passes the shared checks.
Later requests use the text that gram would write as context.

## Results

The `dev` split of the [human-written set](correction-benchmark.md#human-written-evaluation-set-17):
155 items with errors and 150 clean controls. This replay uses the experiment's saved whole-text
answers. The totals for exact items, wanted word edits, extra edits, and changed controls match
the totals before the dependent-edit and quote fixes.

| | Gemma 4 E2B unfiltered | Gemma 4 E2B | Qwen3.5-0.8B (shipped) unfiltered | Qwen3.5-0.8B (shipped) |
| --- | ---: | ---: | ---: | ---: |
| Exact items | 53 | 75 | 52 | 59 |
| Partial items | 12 | 17 | 14 | 18 |
| Missed items | 22 | 26 | 50 | 53 |
| Wrong items | 68 | 37 | 39 | 25 |
| Wanted word edits found | 151 | 151 | 101 | 100 |
| Wanted punctuation edits found | 9 | 2 | 3 | 0 |
| Extra word edits | 49 | 46 | 46 | 44 |
| Extra punctuation edits | 71 | 0 | 25 | 0 |
| Clean controls changed | 15 | 3 | 5 | 2 |
| Apostrophe fixes | 21 | 21 | 10 | 10 |
| Edits held back (rule 1, rule 2) | | 86, 3 | | 34, 0 |

| | Exact, open (90) | Exact, non-commercial (65) | Extra, open | Extra, non-commercial |
| --- | ---: | ---: | ---: | ---: |
| Gemma 4 E2B | 32 to 54 | 21 to 21 | 90 to 23 | 30 to 23 |
| Qwen3.5-0.8B | 35 to 42 | 17 to 17 | 58 to 35 | 13 to 9 |

- **The price is punctuation.** Gemma finds 9 wanted punctuation edits and gram now applies 2. Both
  are the dots of an abbreviation.
- **Qwen loses one wanted word edit in the count only.** With less changed in that sentence, another
  reference became the closest one.
- **A few numbers differ from the same two rules in the experiment.** Gemma has 46 extra edits instead
  of 48, and 37 wrong items instead of 38. The experiment let a punctuation edit through in which an
  apostrophe became a full stop. It also let a word through that became another word after a full
  stop which is now held back. Qwen has 44 extra word edits instead of 46. In one, the model put a
  comma in place of a word. In the other, a changed word depended on punctuation that was held back.
- No rule was tuned on these results. The rules changed only to fix faults in invented sentences, and
  to bring back `ie` to `i.e.`, which the experiment already let through.
- In no sentence did the rules change the number of negations from what the full answer has.
- In the earlier run on 163 repository fixtures, Gemma stayed at 93 of 98 exact and changed 0 of 65
  controls instead of 2. Qwen went from 67 to 66 exact and from 1 to 0 changed controls.
- **`sealed` has not been run for these rules.** All the numbers above are from the data that the
  rules were written on.

## Faults that are left

| As written | The model's answer | What gram writes | Why |
| --- | --- | --- | --- |
| ask dr smith | ask Dr. Smith | ask Dr **smith** | gram cannot tell a name from the start of a sentence. A name that the writer typed in lower case stays so after any held-back full stop. This includes a German noun. |
| it cos five pounds | it cost five pounds | it cos five pounds | `cos` is in the list of casual words, so gram takes the typo for a choice. |
| it broke sned help | it broke. Please send help | it broke sned help | The typo is beside an added word that is held back. |
| the, the kettle is on | the kettle is on | the, the kettle is on | A word goes only together with its comma, and rule 1 keeps the comma. |
| Bonjour ! Ça va | Bonjour! Ça va | Bonjour! Ça va | A space is a typing slip for rule 1. In French it belongs there. |
| 今天很高行你呢 | 今天很高兴，你呢 | 今天很高行你呢 | Without spaces between words, gram takes a whole line for one word. The typo stays with the comma. |

In text with a line break inside a sentence, a new line can get a capital without the full stop
before it. The filter groups neighboring changes. An unchanged word between changes can hide
a dependency.

## Reproduce

With `GRAM_BENCH_ENGINE=local_llm`, `external_correction_benchmark` sends each item in one request.
It scores the same answers with and without the rules, and prints totals only. See
[Run an external corpus](correction-benchmark.md#run-an-external-corpus) and
[Reproducing target checks](correction-benchmark.md#reproducing-target-checks) for the variables.
Without `GRAM_BENCH_MODEL` it runs the shipped model.

The tests for the rules are in `crates/gram-core/tests/llm_hold_back.rs`. Each rule has cases that it
must leave alone.

On the branch of the experiment, `GRAM_BENCH_ANSWERS=/path/outside/the/repository.json` also saves the
model's answers, or replays them if the file exists. That file holds the corpus text. Do not set it
for a `sealed` run.

## The experiment

This is the record of issue [#197](https://github.com/v3rse/gram/issues/197). It asked whether simple
rules can stop the local model's unwanted edits without losing its good ones. Four rules nearly
could. They missed one part of a target that was written down first, so nothing was built then. Later
the maintainer approved rules 1 and 2 on their own. The numbers below are from the experiment.

The code is on the branch `t3/hold-back-model-edits-experiment` at `b7be275`.

### Conclusion

On the `dev` split, with Gemma 4 E2B:

| | Unfiltered | With the rules | Target | |
| --- | ---: | ---: | ---: | --- |
| Clean controls changed | 15 of 150 | 2 | 5 or fewer | met |
| Extra edits, words and punctuation together | 120 | 42 | 40 or fewer | **missed by 2** |
| Wanted word edits found | 151 | 150 | 129 or more | met |
| Exact items | 53 | 76 | 54 or more | met |
| Matched fixes of an apostrophe, missing or wrong | 21 | 21 | the same | met |
| Sentences where a rule adds or drops a "not" | | 0 | none | met |

- **The rule for punctuation does most of the work.** Alone, it takes the extra edits from 120
  to 48 and the exact items from 53 to 75. It loses no wanted word edit.
- **The shipped model does well too.** Qwen3.5-0.8B meets every condition that was set for it.
- **Nearly half of what is left is useful.** 18 of the 42 remaining extra edits are good fixes that
  the references do not have. The other 24 are unwanted, and a few of them change the meaning. See
  [Extra edits by kind](#extra-edits-by-kind).
- **The four rules have faults.** Some leave a sentence half changed. See
  [Known faults](#known-faults-of-the-experiment).
- **`sealed` has not been run.** The numbers here are from the data that the rules were written on.

The target stays as it was written. Do not run `sealed` on this code, because it still has its
[known faults](#known-faults-of-the-experiment). The one run on `sealed` is for the rules that are
built, after their review.

### Target

Written on 2026-12-14, before any rule was written and before any answer of the model was read.
This section and the next one have not changed since.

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

### Method, fixed in advance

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

### The rules

The shared diff (`diff_llm_corrections`) says which edits are safe to make. The rules run after
it and decide which of those gram applies on its own. An edit can be held back in part: from
"we leave tommorow" to "We leave tomorrow." the word goes through and the full stop does not.

| Rule | Holds back | Still goes through | Why it should hold for other text | Needs English |
| --- | --- | --- | --- | --- |
| 1. Punctuation | An edit that changes only punctuation, such as a comma, a hyphen or three dots made one | `dont` to `don't`, `it's` to `its`, a missing space, a joined or split word | Writers differ on commas and stops. A model has one habit and applies it to every sentence. | No |
| 2. Casual word | `gonna` to `going to`, `kinda` to `rather` | `gona` to `gonna` | The writer chose the tone. | A list of 25 words |
| 3. Dropped word | A word that says something disappears | `the the` to `the`, `discuss about` to `discuss`, a word that moved | Taking out "honestly" takes out something the writer said. | A list of grammar words, which may be dropped |
| 4. Other word | A word gives way to an unrelated one, such as `awful` to `terrible` | Typos, word forms, `went` to `gone`, `in` to `at` | A fix keeps most letters of a word. A synonym does not. | Irregular verbs, and small words that people mix up |

Three things keep most results in one piece. [Known faults](#known-faults-of-the-experiment) lists where they fail:

- If a full stop is held back, the capital after it is too. "fine thanks" does not become "fine
  Thanks".
- If a word is held back by rule 4, so is an article or verb right beside it that the model changed
  to suit its own word. "A nice idea" does not become "an nice idea".
- Rules 2 to 4 leave alone any change that holds a "not", and any word that moved. These can
  belong to a change elsewhere in the sentence.

In another language, rule 1 works as it is. Rules 3 and 4 work without word lists, but they then
hold back more, because every word counts as one that says something.

### Each rule on its own and together

Both `dev` files together, 155 items with errors and 150 controls. Every row uses the same saved
answers of Gemma 4 E2B. Word and punctuation edits are matched / missed / extra.

| Rules | Exact | Partial | Missed | Wrong | Word edits | Punctuation edits | Extra, both | Controls changed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| None | 53 | 12 | 22 | 68 | 151 / 65 / 49 | 9 / 8 / 71 | 120 | 15 |
| 1 | 75 | 16 | 26 | 38 | 151 / 65 / 47 | 2 / 15 / 1 | 48 | 6 |
| 2 | 53 | 12 | 22 | 68 | 151 / 65 / 49 | 9 / 8 / 71 | 120 | 12 |
| 3 | 52 | 12 | 23 | 68 | 150 / 66 / 48 | 9 / 8 / 71 | 119 | 14 |
| 4 | 54 | 12 | 22 | 67 | 151 / 65 / 44 | 9 / 8 / 70 | 114 | 14 |
| 1, 2 | 75 | 16 | 26 | 38 | 151 / 65 / 47 | 2 / 15 / 1 | 48 | 3 |
| 1, 2, 3 | 75 | 16 | 27 | 37 | 150 / 66 / 46 | 2 / 15 / 1 | 47 | 2 |
| 1, 2, 4 | 76 | 16 | 26 | 37 | 151 / 65 / 42 | 2 / 15 / 1 | 43 | 3 |
| **1, 2, 3, 4** | **76** | **16** | **27** | **36** | **150 / 66 / 41** | **2 / 15 / 1** | **42** | **2** |

What each rule costs:

- **Rule 1** loses 7 of the 9 wanted punctuation edits that the model finds. It also holds back 10
  good punctuation edits that the references do not have, such as a full stop between two
  sentences. With this rule, gram no longer fixes most punctuation with the local model.
- **Rule 2** loses nothing here. All 3 edits it held back were in clean controls.
- **Rule 3** loses 1 wanted edit and stops 1 extra edit and 1 changed control. That is too few to
  judge it.
- **Rule 4** loses nothing with Gemma.

Qwen loses 3 wanted word edits: 1 by rule 3, 1 by rule 4, and 1 only in the count, because another
reference became the closest one.

The 95 held-back edits, controls included: 85 by rule 1, 3 by rule 2, 3 by rule 3 and 4 by rule 4.
They are counted one by one, so that gram could later offer them in Review.

### Both models

The shipped model ran once, after the rules were final. No rule was tuned on it.

| | Gemma 4 E2B unfiltered | Gemma 4 E2B filtered | Qwen3.5-0.8B unfiltered | Qwen3.5-0.8B filtered |
| --- | ---: | ---: | ---: | ---: |
| Exact items | 53 | 76 | 52 | 57 |
| Wrong items | 68 | 36 | 39 | 25 |
| Wanted word edits found | 151 | 150 | 101 | 98 (97%) |
| Wanted punctuation edits found | 9 | 2 | 3 | 0 |
| Extra word edits | 49 | 41 | 46 | 38 |
| Extra punctuation edits | 71 | 1 | 25 | 0 |
| Clean controls changed | 15 | 2 | 5 | 2 |
| Apostrophe fixes | 21 | 21 | 10 | 10 |
| Edits held back (rules 1, 2, 3, 4) | | 85, 3, 3, 4 | | 32, 0, 2, 7 |

By file, filtered against unfiltered. With Qwen, the gain in exact items is in the open sources
only:

| | Exact, open (90) | Exact, non-commercial (65) | Extra, open | Extra, non-commercial |
| --- | ---: | ---: | ---: | ---: |
| Gemma 4 E2B | 32 to 55 | 21 to 21 | 90 to 22 | 30 to 20 |
| Qwen3.5-0.8B | 35 to 42 | 17 to 15 | 58 to 28 | 13 to 10 |

The 163 items made from the repository's own fixtures, which AI wrote, move little. Gemma stays at
93 of 98 exact and its changed controls go from 2 to 0 of 65. Qwen goes from 67 to 66 exact and
from 1 to 0 controls.

### Extra edits by kind

All 120 extra edits that Gemma makes in the 155 items with errors, and the 20 edits it makes in
controls. The last columns are a judgement by one reader, the author of the rules.

| Kind | In items with errors | In controls | Good, not in the reference | Left after the rules |
| --- | ---: | ---: | ---: | ---: |
| Punctuation only | 71 | 11 | 10 | 1 |
| Joined or split word | 4 | 0 | 4 | 4 |
| Added word | 15 | 3 | 7 | 14 |
| Dropped word | 7 | 2 | 1 | 4 |
| Changed word, casual forms included | 23 | 4 | 6 | 19 |
| **Total** | **120** | **20** | **28** | **42** |

An extra edit counts as good if the text was wrong at that place by standard written English, the
edit repairs it, and the meaning stays. A missing article is good. So is a full stop where a comma
joins two sentences. A better-sounding word is not, and neither is a comma that a style guide would
call optional. No label was changed.

The scorer counts changed names only as case edits, which are a separate number. Gemma made 25 extra
ones and 23 remain.

There is no rule for added, joined or split words, because most of them were wanted or good.

### The configured Provider

The rules are wired to the Local LLM engine only. The text rules would work on any model's answer, and
the unit tests do not depend on a model. But only the two local models were measured. A large hosted
model may well place commas better, and someone who pays for one may want them. Each rule would need
a run on that model first:

| Rule | For a Provider |
| --- | --- |
| 1. Punctuation | Not without a measurement. This is the rule with the highest cost. |
| 2. Casual word | Likely fits. The reason is about the writer, not the model. |
| 3. Dropped word | Likely fits, with the same reason. Too few cases to say. |
| 4. Other word | Not without a measurement. A better model makes more fixes that change a whole word. |

Rewrite does not use this code.

### Known faults of the experiment

The review found these with invented sentences, on `b7be275`. The two faults of rule 1 are fixed in
what gram does now. The others belong to rules 3 and 4, which are not built.

| As written | The model's answer | What the experiment would write | Fault |
| --- | --- | --- | --- |
| The kids outside are loud. | The baby outside is loud. | The kids outside **is** loud. | The verb is only held back right beside the held-back word. This is a new mistake. |
| we met John yesterday | we met. Then John yesterday | we met **Then** John yesterday | An added word takes its capital from the name after it. Fixed in #203. |
| it broke, send help | it broke. Please send help | the model's answer | Rule 1 misses punctuation that changes together with an added word. Fixed in #203. |
| It was an old blue car. | It was a blue car. | the model's answer | Rule 3 misses a dropped word beside a changed article. |
| You should call him. | You call him. | the model's answer | Rule 3 lets any grammar word go, also one that carries meaning. |
| Close the teh door. | Close the door. | nothing changes | Rule 3 does not see that "teh" repeats "the". |
| I live a London. | I live in London. | nothing changes | Rule 4 knows "in" for "at", but not "in" for "a". |

### Limits

- **The non-commercial text was not fully blind.** Its sentences were read only after the rules were
  final. But its totals, and the number of edits of each kind, were visible while the rules were
  written.
- **An early version of the rules reached exactly 40 extra edits.** It had faults: it could write
  "gonna to see", or leave a capital behind. Invented sentences found these. Fixing them gave 43, and
  one more fault found on the open sources gave 42. Holding back dropped grammar words as well would
  probably get below 40. That was not done, because more of those edits were wanted than not.
- One run, one prompt, 155 items with errors. Two edits are well within chance.
- Rules 2, 3 and 4 act on very few edits here. Their reasons are stronger than their numbers.
- Text speak is affected by rule 4: `u` to `you` is held back.
- The prompt asks the model to correct punctuation, so the model does what it is told. A prompt that
  does not ask for it might do part of the work of rule 1. That was not in scope and was not tested.
