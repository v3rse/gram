# Context re-ranking spike

Issue [#106](https://github.com/v3rse/gram/issues/106) asks whether gram can fix more
mistakes by looking at the words around each word. It follows the
[Hex spike](hex-correction-spike.md). This is an experiment behind the `hex-spike`
feature. Fast, the configuration and Settings do not change.

## Hypothesis and decision rule

This section was written before any margin was tuned and before any candidate engine ran
on the human-written set.

**Hypothesis.** Fast misses two kinds of mistake because nothing offers it the right word:
a real word in the wrong place ("a letter form my bank") and a wrong form of a word ("he
work late"). A fixed list of candidate words, and a small model that compares each one with
the word as written in its sentence, will fix some of these. It will do so without more
wrong edits. Both neighbours will work better than the left one alone, because the word
after a mistake often shows it.

**Decision rule.** A variant beats Fast only if all of these are true on the `dev` split of
the [human-written set](correction-benchmark.md#human-written-evaluation-set-17):

1. It has more exact fixes than Fast.
2. It has no more wrong items and no more extra edits than Fast.
3. It changes no more clean controls than Fast.
4. Its warm full-paragraph p95 is under 1 s on the CPU.

The open and the non-commercial files are reported apart. The rule applies to the two
together, and the open file must not be worse on its own. Nothing is trained on either file.
The maintainer runs the `sealed` split once, on the final commit.

**Engines compared.**

| Name | What it is |
| --- | --- |
| A | Fast as it is today |
| B | Fast, then the candidates ranked by a word-pair model |
| C | Fast, then the same candidates ranked by Hex's INT8 typing model |

B and C each run with the left neighbours only and with both sides. They share the
candidates, the guards and the rule for choosing. Only the scores differ, so each has its
own margins.

## Result on the `dev` split

Both variants pass the accuracy part of the rule. B met the time limit in every round, and C
in eight of nine. The gain is smaller and different from what the hypothesis said:

- **Most of the gain is on typing mistakes:** 5 of B's 6 extra fixes and 6 of C's 10. Context
  picks a better word, or takes back a bad guess. Half of Fast's wrong items go away.
- **The hypothesis about real words and word forms failed.** At a margin that leaves clean
  text alone, B fixes 1 of the 19 real-word items and C fixes none. Neither fixes one more
  word-form item than Fast.
- **Both neighbours beat the left one alone**, for both models.

| Engine | Exact / 155 | Partial | Missed | Wrong | Word edits matched / missed / extra | Controls changed / 150 | Case-only edits |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A: Fast | 37 | 13 | 99 | 6 | 56 / 145 / 6 | 1 | 20 |
| B: word pairs, left | 39 | 12 | 103 | 1 | 56 / 145 / 1 | 0 | 20 |
| **B: word pairs, both sides** | **43** | 13 | 96 | **3** | 62 / 139 / 3 | 1 | 20 |
| C: typing model, left | 41 | 16 | 92 | 6 | 62 / 140 / 6 | 0 | 20 |
| **C: typing model, both sides** | **47** | 13 | 92 | **3** | 66 / 135 / 3 | 0 | 20 |

No engine made a punctuation edit, and all missed the same 17. The case-only edits all come
from Fast. The references want 9 of them. No engine changed only the case of a control.

By file. Each cell shows exact / partial / missed / wrong:

| File and source | Errors | A | B, both sides | C, both sides |
| --- | ---: | --- | --- | --- |
| EWT reviews | 45 | 14 / 3 / 23 / 5 | 18 / 4 / 21 / 2 | 18 / 4 / 20 / 3 |
| GitHub Typo Corpus | 45 | 13 / 1 / 30 / 1 | 14 / 1 / 30 / 0 | 17 / 0 / 28 / 0 |
| **Open** | **90** | 27 / 4 / 53 / 6 | 32 / 5 / 51 / 2 | 35 / 4 / 48 / 3 |
| CWEB | 35 | 4 / 4 / 27 / 0 | 5 / 4 / 25 / 1 | 5 / 4 / 26 / 0 |
| JFLEG | 30 | 6 / 5 / 19 / 0 | 6 / 4 / 20 / 0 | 7 / 5 / 18 / 0 |
| **Non-commercial** | **65** | 10 / 9 / 46 / 0 | 11 / 8 / 45 / 1 | 12 / 9 / 44 / 0 |

Exact fixes by kind of mistake, with wrong items in brackets:

| Kind | Items, open + non-commercial | A | B, both sides | C, both sides |
| --- | ---: | ---: | ---: | ---: |
| Typing mistake | 23 + 12 | 19 (2) | 24 (0) | 25 (1) |
| Apostrophe or contraction | 12 + 7 | 9 (0) | 9 (0) | 10 (0) |
| Word form | 11 + 6 | 5 (0) | 5 (0) | 5 (0) |
| Real word, wrong place | 12 + 7 | 0 (0) | 1 (1) | 0 (0) |
| Missing or extra word | 7 + 7 | 0 (0) | 0 (0) | 1 (0) |
| Split or joined word | 11 + 6 | 1 (3) | 1 (1) | 2 (2) |
| Word choice | 5 + 6 | 0 (0) | 0 (0) | 0 (0) |
| Several kinds | 9 + 14 | 3 (1) | 3 (1) | 4 (0) |

The repo's own fixtures, which people did not write:

| Fixture | A | B, both sides | C, both sides |
| --- | ---: | ---: | ---: |
| Seeded errors fixed / 38 (wrong) | 23 (2) | 23 (2) | 24 (2) |
| Probes fixed / 42 (wrong) | 27 (0) | 27 (0) | 28 (0) |
| Traps changed / 30 | 1 | 1 | 1 |
| Clean samples changed / 3 | 0 | 0 | 0 |
| Protected literals changed / 16 | 0 | 0 | 0 |
| `everyday.json` exact / 46 (wrong) | 24 (0) | 26 (0) | 30 (0) |
| `everyday.json` controls changed / 32 | 1 | 1 | 1 |

(`everyday.json` uses the human-written set's scorer here. It counts `lol` → `Lol` apart, as
a case-only change.)

## What the candidates bring, and what the context brings

Each row has its own best margins. "No context" ranks the same candidates by how common each
one is (B) or how well it starts a text (C).

| Words read | B: exact, wrong, controls changed | C: exact, wrong, controls changed |
| --- | ---: | ---: |
| Fast, no candidates | 37, 6, 1 | 37, 6, 1 |
| No context | 37, 4, 1 | 39, 4, 0 |
| Left side | 39, 1, 0 | 41, 6, 0 |
| Both sides | 43, 3, 1 | 47, 3, 0 |

So candidates without context fix almost nothing new. They only take back a few of Fast's bad
guesses. Context brings 6 of B's 6 extra fixes and 8 of C's 10.

Leaving out one kind of candidate, both sides, both files:

| Left out | B: exact, wrong | C: exact, wrong |
| --- | ---: | ---: |
| Nothing | 43, 3 | 48, 3 |
| Second look at Fast's spelling | 42, 7 | 46, 6 |
| Common confusions | 40, 3 | 44, 3 |
| Slips (one keystroke away) | 42, 2 | 45, 3 |
| Spelling that Fast declined | 42, 3 | 46, 3 |
| Word forms | 43, 3 | 48, 3 |

This table scores without a time limit, so C has one more exact fix than in the result above.
Word forms are off in both: no margin earned its wrong edits.

### Mistakes that no candidate can reach

Fast leaves 145 wanted word edits undone. The candidate list holds the right word for 60 of
them. The other 85 are out of reach whatever the model is:

- 33 need a word that is missing, and 10 need a word removed.
- 9 are split, joined or rewritten phrases ("with out" for "without").
- 33 are one word for another that no source lists. Examples of the type are a rare word one
  letter away from another rare one, two mistakes in one word, a misspelled name, and a
  better word choice.

A candidate that would add or remove a negation is dropped. That removed 393 candidates on
the two files, for example `no` for `now`.

## Speed, memory and size

Ryzen 5 PRO 5650U, six threads. The engines took turns, so compare the rows with each other.
Four rounds ran on AC in the `balanced` profile while other builds kept the machine busy
(one-minute load 10 to 19 on 12 logical CPUs). Four more ran on battery in the `low-power`
profile with fewer other jobs (load 4 to 11, the benchmark included).

| | A | B, both sides | C, both sides |
| --- | ---: | ---: | ---: |
| Warm paragraph p50, busy | 211 to 259 ms | 252 to 278 ms | 579 to 854 ms |
| Warm paragraph p95, busy | 284 to 368 ms | 350 to 390 ms | 831, 856, 895 and **1,498 ms** |
| Warm paragraph p50, lighter load | 162 to 180 ms | 188 to 212 ms | 396 to 459 ms |
| Warm paragraph p95, lighter load | 209 to 248 ms | 237 to 296 ms | 492 to 651 ms |
| Cold load | 1.0 to 2.3 s | 1.0 to 1.5 s | 1.2 to 2.5 s |
| Peak memory | 444 to 462 MiB | 469 to 475 MiB | 596 to 619 MiB |
| Extra files | none | 10.9 MB | 57.4 MB model and 3.4 MB tokenizer |

One more round of B and C alone gave a p95 of 355 and 700 ms. So B met the 1 s limit nine
times out of nine, and C eight times. C went over while the load rose to 19. It has less room
than B when the machine is busy or slower than this one.

## How the engine works

1. Fast runs as it does today.
2. `EnglishCandidates` (`crates/gram-spelling/src/context.rs`) lists other words for each
   word. All English knowledge is in this file.
   - **Spelling:** Harper's candidates for a word that no dictionary has.
   - **Form:** regular and irregular inflections of the same lemma. `-er` and `-est` are left
     out, because `big` for `bigger` changes the meaning.
   - **Confusion:** a list of 90 sets such as `their/there/they're`, and prepositions.
   - **Slip:** one of the 5,000 commonest words, one keystroke away.
3. A model says how much better each candidate fits than the word as written. B is
   `word_pairs.rs` and C is `context_typing.rs`, both in `crates/gram-core/src/engines/`.
4. `context.rs` in the same folder takes a candidate only if it wins by its margin and is
   clearly ahead of the next one. It also compares Fast's spelling pick with the other
   candidates and with the word as typed. It holds no English.
5. The same checks as for an LLM Correction then apply: Protected text and the writer's own
   forms. Capitalized names, words with a capital inside, and halves of hyphenated words are
   never candidates.

C reads the text once, then scores the candidates as branches of that one reading. At most 96
branch tokens fit in a window of 200. Without this limit a paragraph took about 3 s.

## How the margins were chosen

`context_sweep` tries whole numbers from 0 or 4 to 12 for each kind of candidate on its own. It
keeps the best value on `dev/open.json` and `everyday.json`, where a wrong item or a changed
control costs three fixes. A kind may also change at most 0.5% more sentences than Fast in
2,000 clean-looking web sentences. The same steps ran for B and C and for each context.

**The web sentences were added late.** The first margins had no such limit. With them C fixed
57 items, but made 7 wrong edits against Fast's 6, so it failed the rule. They also changed 69 of
the 2,000 web sentences, against 38 for Fast. The small `dev` controls had not shown this. With
the final margins B changes 36 and C changes 43.

`dev/noncommercial.json` never set a margin. But its results were visible during the work, and
they prompted the change above. It is not a blind test.

## Licences

| Asset | Source | Terms | Fit for shipping |
| --- | --- | --- | --- |
| Word pairs | One file of [FineWeb](https://huggingface.co/datasets/HuggingFaceFW/fineweb), `sample/10BT/000_00000.parquet` at `9bb295d`: 619 million words and marks. Words come from gram's bundled frequency list | ODC-By 1.0 for FineWeb. Its card also points to the Common Crawl terms. The [frequency list](../crates/gram-spelling/data/THIRD-PARTY.md) is already shipped | Yes, with an attribution notice. ODC-By is a source that [ADR 0002](adr/0002-guarded-taggers-for-corrections.md) accepts |
| Typing model | [HexTypingLM-38M v1](https://github.com/anomalyco/hex/releases/tag/ios-typing-lm-v1), the INT8 release | Its `LICENSES.md` lists FineWeb data under ODC-By 1.0, and 2% chat data under Apache-2.0. `metadata.json` says "ODC-By-1.0 / Apache-2.0 clean-room". No file grants a licence for the weights themselves | Not yet. Ask Hex for a clear licence on the weights |

Two ready-made word-pair lists were looked at and not used. SymSpell's list has no words with
an apostrophe. Hex's Android model (Google Books, SCOWL and Leipzig news) comes from older,
edited text and would add more notices.

## Limits

- The author read the `dev` mistakes before writing the confusion list. So `dev` favours it.
- 155 items cannot show a small difference. B and C are 4 exact fixes apart.
- Both models learned from web text. Some `dev` text may be in it. For C this cannot be
  checked.
- The web sentences were not proofread. Some of their changes are good ones.
- The INT8 model runs through ONNX Runtime, not Core ML. Its log probabilities differ from the
  FP32 conversion by 0.11 on average over three invented sentences. Hex reports 0.10 for its
  own INT8 export.
- If context takes back a spelling that Fast chose, a second Fast edit that relied on it stays.
  This needs linked edits, as in #173.

## Recommendation

Do not turn either one on yet. Run the `sealed` split first. If B holds there, build B as
tested, as a small local addition to Fast. It costs 11 MB and well under 100 ms in these runs.
Two parts matter most. The confusion list brings 3 of the 6 extra fixes, but its author had
read the `dev` mistakes, so `sealed` must confirm it. The second look at Fast's own spelling
takes away 4 wrong items. Keep that part in any case.

C fixes a few more items, but needs about three times Fast's time, 60 MB and a clear licence.

Neither is the answer for real words, word forms or missing words. Those need a tagger that has
learned the edits, as planned in [#12](https://github.com/v3rse/gram/issues/12).

## Reproduce

The scripts need `uv`, and `gh` for the Hex release. They write outside the checkout. The word
pairs take about 10 minutes and a 2.1 GB download.

```sh
assets=$HOME/.cache/gram-context-spike
mkdir -p "$assets"
uv run scripts/prepare-word-pairs.py "$assets/pairs"
uv run scripts/prepare-context-typing.py "$assets/typing"
uv run scripts/prepare-clean-web.py "$assets/web.json"   # only for context_sweep
```

This runs all three engines on one or more corpus files, separated by `:`. It prints totals and
never the text of a file.

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
export XDG_RUNTIME_DIR="$scratch/run" DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus"
export ORT_DISABLE_TELEMETRY=1
GRAM_PROOFBIRD_DIR=$(uv run scripts/prepare-proofbird.py) &&
GRAM_ONNX_RUNTIME=$(uv run scripts/prepare-proofbird.py --runtime) &&
export GRAM_PROOFBIRD_DIR GRAM_ONNX_RUNTIME
export GRAM_CONTEXT_PAIRS="$assets/pairs/word-pairs.bin" GRAM_CONTEXT_TYPING="$assets/typing"
export GRAM_BENCH_CORPUS=/path/to/open.json:/path/to/noncommercial.json
for engine in fast pairs typing; do
  GRAM_BENCH_ENGINE=$engine cargo test --locked --release -p gram-spelling \
    --features hex-spike --test context context_benchmark -- --ignored --nocapture || break
done
rm -rf "$scratch"
```

- `GRAM_BENCH_SIDES=left` or `neither` changes what the model reads. The default is `both`.
- `context_sweep` in place of `context_benchmark` repeats the margin search. Add `web.json` to
  `GRAM_BENCH_CORPUS` for the clean-text limit. Its file name must stay `web.json`. Use it only
  on `dev` files.
- `context_reach` counts what the candidate list can reach.

| File | SHA-256 |
| --- | --- |
| `word-pairs.bin` | `06ea143b28806ffb7923923846c9afa75a6f89bc0068f714ae16f260f4afcf31` |
| `typing-int8.onnx` | `4112523b20c1b3ba0abb2eba85f90cb4c76a550946cf8e91c38c4af8b25a859e` |
| `web.json` | `22c16c0b322b8b7c1b7c547be67f95e80ef2a963575c1e19c09bd797742509ee` |
