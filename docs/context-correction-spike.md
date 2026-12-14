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
