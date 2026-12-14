# Context re-ranking spike

Issue [#106](https://github.com/v3rse/gram/issues/106) asked whether gram can fix more
mistakes by looking at the words around each word. Not this way. **Nothing from this spike is
built.** Fast stays as it is.

The code is in the closed PR [#193](https://github.com/v3rse/gram/pull/193), on the branch
`t3/context-correction-spike` at `c526bfa`. That branch also has the full tables and the
commands to repeat the runs.

## Conclusion

Choosing between single-word candidates does not fix what Fast misses.

- **The hypothesis failed.** It said that context would fix real words in the wrong place ("a
  letter form my bank") and wrong word forms ("he work late"). On `sealed`, B fixed none of the
  19 real-word items and C fixed 2. Neither fixed one more word form than Fast.
- **The gain on the tuning data did not hold.** The cheap model (B) had 6 more exact fixes
  than Fast on `dev`. On `sealed` it had 1 more. That passes the written rule, but one item in
  155 is within chance. It does not pay for a 10.9 MB file and a second model.
- **The larger model (C) fails the rule.** On `sealed` it has 5 more exact fixes, but also one
  more extra edit than Fast. Its weights also have no licence that would let gram ship them.

## What was tested

| Name | What it is |
| --- | --- |
| A | Fast as it is today |
| B | Fast, then candidate words ranked by a word-pair model |
| C | Fast, then the same candidates ranked by Hex's INT8 typing model |

For each word, the candidates were:

- Harper's spelling candidates, when no dictionary has the word
- other forms of the same word
- words from a list of 90 sets that people mix up, such as `their/there/they're`, and
  prepositions
- common words one keystroke away
- always the word as written

A model only picked from this list. It never wrote text. A candidate had to win by a margin, and
the same checks as for an LLM Correction applied. B and C also took a second look at each word
that Fast had respelled. A candidate that would add or remove a negation was dropped.

**The rule**, written down before any tuning: more exact fixes than Fast, no more wrong items, no
more extra edits, no more changed controls, and a warm paragraph p95 under 1 s.

## Results

Both use the [human-written set](correction-benchmark.md#human-written-evaluation-set-17), 155
items with errors and 150 clean controls in each split. The splits hold different kinds of text,
so compare engines inside one split.

**`sealed`**, run once on the final code, not by the author of the spike:

| | Exact | Partial | Missed | Wrong | Word edits matched / missed / extra | Controls changed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A: Fast | 22 | 14 | 102 | 17 | 54 / 154 / 20 | 1 |
| B: word pairs | 23 | 15 | 102 | 15 | 56 / 152 / 18 | 1 |
| C: typing model | 27 | 16 | 95 | 17 | 61 / 147 / 21 | 1 |

All of these exact fixes are in the open file. On the non-commercial file each engine has 0 exact
fixes and 2 wrong items.

**`dev`**, used for tuning:

| | Exact | Partial | Missed | Wrong | Word edits matched / missed / extra | Controls changed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A: Fast | 37 | 13 | 99 | 6 | 56 / 145 / 6 | 1 |
| B: word pairs | 43 | 13 | 96 | 3 | 62 / 139 / 3 | 1 |
| C: typing model | 47 | 13 | 92 | 3 | 66 / 135 / 3 | 0 |

Exact fixes by kind of mistake:

| Kind | Split | Items | A | B | C |
| --- | --- | ---: | ---: | ---: | ---: |
| Real word, wrong place | `sealed` | 19 | 0 | 0 | 2 |
| Real word, wrong place | `dev` | 19 | 0 | 1 | 0 |
| Word form | `sealed` | 17 | 4 | 4 | 4 |
| Word form | `dev` | 17 | 5 | 5 | 5 |
| Typing mistake | `dev` | 35 | 19 | 24 | 25 |

Both sides of the word helped more than the left side alone. On `dev`, B had 39 exact fixes with
the left side only, and C had 41.

## Why `dev` looked better

- The author had read the `dev` mistakes before writing the list of confused words. That list
  brought 3 of B's 6 extra fixes on `dev`.
- The margins were chosen on `dev`. The first ones failed the rule, with 7 wrong items against 6,
  so a limit from 2,000 clean web sentences was added. That choice was also made after seeing
  `dev` results.
- 155 items cannot show a small difference.

`sealed` has now been used once for this question. Do not use it to tune these engines further.

## What no candidate could reach

On `dev`, Fast leaves 145 wanted word edits undone. The candidate list held the right word for 60
of them. The other 85 are out of reach whatever the model is:

- 33 need a word that is missing, and 10 need a word removed.
- 9 are split, joined or rewritten phrases ("with out" for "without").
- 33 are one word for another that no source listed, such as two mistakes in one word or a better
  word choice.

Most of the 60 in reach were not fixed either, because a margin low enough to fix them also
changed correct text.

## Cost

| | A | B | C |
| --- | ---: | ---: | ---: |
| Warm paragraph p95, `sealed` run | 251 ms | 238 ms | 648 ms |
| Warm paragraph p95, busy machine, four rounds | 284 to 368 ms | 350 to 390 ms | 831 to 1,498 ms |
| Peak memory, `sealed` run | 453 MiB | 475 MiB | 599 MiB |
| Extra files | none | 10.9 MB | 61 MB |

Ryzen 5 PRO 5650U, six threads. The `sealed` run was on the `low-power` profile at a one-minute
load of 5 to 8. The busy rounds were on AC, `balanced`, at a load of 10 to 19.

Licences:

- **B:** word pairs counted in one file of
  [FineWeb](https://huggingface.co/datasets/HuggingFaceFW/fineweb) (ODC-By 1.0). It could ship
  with an attribution notice.
- **C:** [HexTypingLM-38M v1](https://github.com/anomalyco/hex/releases/tag/ios-typing-lm-v1). The
  release lists its training data as ODC-By 1.0 and Apache-2.0, but no file grants a licence for
  the weights.

## A possible follow-up

This is an idea, not a plan. On `dev`, most of Fast's wrong edits were spelling guesses made
without context. The second look at those guesses took away 4 of B's wrong items (7 without it, 3
with it). It only ever changes words that Fast already changed. It was not tested on its own on
`sealed`, where B has 2 fewer wrong items than Fast in all.

Missing words, word forms and real-word mistakes need an engine that has learned the edits. See
[#12](https://github.com/v3rse/gram/issues/12).
