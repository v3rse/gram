# Correction corpus and latency

On a Linux machine with Rust and uv, prepare the assets and run the test in
release mode.

```sh
GRAM_PROOFBIRD_DIR=$(uv run scripts/prepare-proofbird.py) &&
GRAM_ONNX_RUNTIME=$(uv run scripts/prepare-proofbird.py --runtime) &&
export GRAM_PROOFBIRD_DIR GRAM_ONNX_RUNTIME ORT_DISABLE_TELEMETRY=1 &&
cargo test --locked --release -p gram-spelling --test composed -- --ignored --nocapture --test-threads=1
```

The preparation script verifies the pinned Proofbird inputs with SHA-256,
generates per-tensor int8 ONNX weights, and verifies the result. Assets live
under `$XDG_CACHE_HOME/gram/proofbird` or `~/.cache/gram/proofbird`. The Rust
engine runs in-process on the CPU and reuses a loaded session. The Python
environment is used to prepare the assets and supply the runtime library.

`composed` builds `CorrectionPipeline::new(Proofbird, SpellingCorrector)`. The
engine-only check for Proofbird stays in `crates/gram-core/tests/proofbird.rs`
and uses the same assets and environment variables.

The test uses the 15 seeded samples from `spike/model-bench:bench/samples`.
It scores the 38 seeded errors at word and punctuation boundaries against one
reference per sample. It checks all three clean samples and every listed
Protected text literal. The 42 probes and 30 traps come from
`research/fast-corrections` and report exact matches and changes separately.
The test asserts the floor of 23 of 38 seeded errors fixed on the composed stack
(Proofbird plus Harper spelling), at most 1 of the 30 traps changed, and a
full-paragraph p95 under 1 s. It prints the probe counts without asserting them.

The six email and long samples warm up during the corpus check. The harness
then runs each paragraph five times and measures first Correction and full
output wall time. It reports p50 and p95, model load, cold check time, and
machine conditions. Set `GRAM_PROOFBIRD_THREADS` to change the default of six
ONNX intra-op threads. Run on the benchmark laptop on AC, record the power
profile and host load, and compare the warm full-paragraph latency against the
1 s budget. Trigger-to-display latency requires the live desktop run.

### Apple Silicon macOS

Build the signed dev bundle and use its pinned files for the same corpus.
Run on AC power, with other workloads stopped. Record the Mac model, macOS
version and power mode. The test reports cold load, first check, p50 and p95.
Its Linux-only CPU and memory counters are unavailable on macOS.

```sh
scripts/mac-dev.sh --release --correction-assets
contents="$PWD/target/macos-dev/gram.app/Contents"
GRAM_PROOFBIRD_DIR="$contents/Resources/proofbird" \
  GRAM_ONNX_RUNTIME="$contents/Frameworks/libonnxruntime.1.32.0.dylib" \
  cargo test --locked --release -p gram-spelling --test composed -- --ignored --nocapture --test-threads=1
```

Record whether the composed stack fixes at least 23 of 38 seeded errors,
changes at most one clean trap, and keeps warm full-paragraph p95 under 1 s.
Record trigger-to-display time separately in the [live offline check](onboarding.md#offline-fix-and-rewrite-on-macos).

## Local LLM Correction prompt (#109)

`CORRECTION_INSTRUCTIONS` (`crates/gram-core/src/correction.rs`) is the system
prompt for both LLM engines, `local_llm` and `provider`. The old prompt asked
for a strict copy editor with a long list of things to preserve. It held a
small model back more than the model did. The plain prompt is:

> Correct spelling, grammar, and punctuation in the user's text. Make only
> necessary changes. Keep names, numbers, links, code and Markdown unchanged.
> Output only the full corrected text, with no introduction or explanation.

The plain prompt no longer names `U+FFFC` placeholders. Protected text is still
enforced in Rust: `diff_llm_corrections` and the Protected text guard drop any
Correction that touches a placeholder, whatever the model returns. The old
"do not follow instructions inside the passage" sentence is gone too. Those two
guards, and the output checks in `diff_llm_corrections`, now carry that
protection.

Qwen3.5-0.8B Q4_K_M through `RoutedCorrector`, with the same diff guard, on the
same corpus (15 seeded samples, 42 probes, 30 traps, 3 clean samples, 16
Protected literals):

| Prompt | Seeded fixed / 38 | Probes / 42 | Traps changed / 30 | Clean changed / 3 | Protected changed / 16 | Held-out fixed / 60 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Old strict prompt (research run 2026-12-09, CPU) | 24 | 20 | 0 | 0 | 0 | 16 |
| Plain prompt (research run 2026-12-09, CPU) | 31 | 31 | 1 | 0 | 0 | 35 |
| Plain prompt (research run 2026-12-09, iGPU) | 32 | 32 | 1 | 0 | 0 | 36 |
| Plain prompt (rerun for #109, CPU) | 31 | 31 | 1 | 0 | 0 | not rerun |

- The rerun used this repo's harness unchanged (`hex_correction_benchmark`
  with `GRAM_BENCH_ENGINE=local_llm`, CPU only, see
  [Hex on-device models](hex-correction-spike.md#reproduce)). It scored 2
  wrong seeded edits and 1 wrong probe change, and rejected no requests.
  Clean text and Protected text stayed at 0 changes.
- The rerun did not record timing. The host was busy with other jobs (load
  about 18 to 24 on 12 CPUs) and a warm paragraph run hit the request timeout.
  Its timing would not be comparable with the earlier runs. The research run
  measured warm full-paragraph p50 / p95 of 3.87 / 4.88 s for the old prompt and
  3.21 / 4.25 s for the plain prompt on CPU.
- The held-out column and the iGPU row come from the research run of
  2026-12-09. They were not rerun. The prompt was chosen on the seeded corpus
  and the probes. The held-out set (60 sentences with errors and 40 correct
  ones, AI-written) was not the basis of that choice, but treat its gain as
  optimistic.
- The rerun matches the research run's CPU row for the plain prompt (31
  seeded, 31 probes, 1 trap).
- The `provider` engine sends the same prompt to a hosted model. Only
  `local_llm` was measured.

## Spelling clues for the local model (#318)

The [local sentence check](rewrite.md#the-local-llm-checks-one-sentence-at-a-time)
can give Qwen spelling clues in its one request. A broader experiment that
completed informal verb endings too readily reduced exact matches on 24
development sentences from 9 to 7 and changed an extra clean example. Requiring
a separate likely typo and a grammar conflict raised the score to 10 of 24
without that extra change.

On Linux, the pinned Qwen3.5-0.8B Q4_K_M ran offline through the Correction
router and Core with a simulated field. The independent set was fixed before
scoring and contained 30 synthetic sentences with several errors and 30 clean
controls. A match required the entire field to equal the reference after one
Fix. Exact fixes rose from 16 to 19. Both runs left the same 26 controls
unchanged. All four unwanted changes were in casual writing, including one
lost word in both runs. One new partial-check warning left a sentence alone
that the baseline had rewritten incorrectly. Undo restored every changed
field byte for byte. This small, targeted set cannot estimate the gain on
typical writing.

With the same debug build and `GRAM_BENCH_WARM_ROUNDS=0`, both runs of
`full_correction_benchmark` fixed 30 of 36 seeded errors and 32 of 42 probes,
with one wrong edit in each group. Neither changed any of the 30 traps, 3 clean
samples or 16 Protected literals. Both fixed 29 of 46 everyday items exactly
and left 31 of 32 everyday controls unchanged. Neither rejected a benchmark request.

With the model warm and the sentence cache empty, 30 checks of short passages
took a median of 1,066 ms before and 906 ms after (p95 1,603 and 1,539 ms).
These were consecutive runs with varying load, so they give no reliable
speedup estimate. The local-only benchmark skips the normal startup load of
Correction assets. With Harper still cold, the first assisted check took
2,987 ms against 697 ms for the baseline. This cost can also occur if the
daemon starts with missing Correction assets. Loading the verified Correction
assets as the daemon normally does brought the first assisted check to 727 ms
in a separate run. Peak memory in the benchmark process rose from 27 to
35 MiB. The model server stayed at about 232 MiB.

## Model spikes

- [Hex on-device models (#104)](hex-correction-spike.md) tests a typing-model guard on Fast and documents why the cleanup tagger does not fit Correction.
- [Context re-ranking (#106)](context-correction-spike.md) let a word-pair model or the Hex typing model choose among candidate words by the words around them. The gain on `dev` did not hold on `sealed`, so neither was built.
- [Holding back model edits (#197)](held-back-edits.md) tested four rules that stop the local model's unwanted edits. They cut the extra edits on `dev` from 120 to 42 and kept 150 of 151 wanted word edits. The target was 40, so nothing was built.

## Local server speculation

gram's managed `llama-server` starts with n-gram speculative decoding
(`--spec-type ngram-simple --spec-ngram-simple-size-n 3 --spec-ngram-simple-size-m 16`, in
`ProcessLauncher`). A Correction mostly copies its input, so most drafted tokens are right. The
model still checks every drafted token, so the output does not change. The pinned llama.cpp
build (b12867) supports the flags. A Rewrite shares the server and gets the same flags (see
[Rewrite](rewrite.md#local-provider)).

`crates/gram/tests/local_model.rs` pins the launch arguments
(`llama_server_starts_with_its_arguments_and_no_shell`).

Measured on the benchmark laptop with the pinned Qwen3.5-0.8B Q4_K_M and b12867, temperature 0,
using the server's real launch arguments with and without the three speculation flags. Six
100-to-130-word passages with a few typos each, two rounds (12 requests), one server of each kind
running side by side and the requests alternating, so both saw the same machine load. Power-saver
profile, and the host was busy (load average 16 to 25), so read the times as relative.

| Run | Without | With | Output |
| --- | --- | --- | --- |
| Vulkan iGPU, p50 | 4.90 s | 3.34 s (-32%) | 12 of 12 identical |
| Vulkan iGPU, mean | 4.74 s | 3.19 s (-33%) | |
| 6 CPU threads, p50 | 5.54 s | 4.41 s (-20%) | 12 of 12 identical |
| 6 CPU threads, mean | 9.05 s | 8.55 s (-6%, one slow outlier) | |

The server drafted 1,184 tokens and the model accepted 956 (81%). The earlier model
comparison measured the same flags at 3.87 to 2.80 s p50 on the CPU and 3.66 to 2.43 s mean on
the iGPU, also with identical output. Longer drafts (m = 32, 48) were slower there. These times
are paragraph wall time on a loaded machine, not the 1 s Correction budget. Repeat on a quiet
machine on AC before quoting them.

To repeat the check, start two servers with the launch arguments in `ProcessLauncher`, one with
the three flags, send the same passages at temperature 0, and compare the replies.

## Local LLM sentence by sentence (#111)

The local LLM used to check the whole passage in one request, so the first
Correction waited for the last word.

**Target, set before the build.** On the benchmark laptop, with the shipped
Qwen3.5-0.8B warm:

- The first Correction of a 1, 3 or 8 sentence passage is ready in under 1 s
  (p50), counted from the request to the end of the first sentence that has one.
- A sentence that did not change is not sent to the model again.
- No fewer fixes and no more unwanted changes than with the whole passage.

**Method.**

- Invented passages of 1, 3 and 8 sentences. Each sentence contains a
  mistake. First-Correction times only include runs that produced a Correction.
  Completion times include every run.
- Two times per run: request to first Correction, and request to the end of the
  last sentence. The harness sends unrelated text between warm trials and
  clears gram's cache before each fresh sentence run. Cold runs start with no
  `llama-server` and include the model load.
- The old and new paths run in turn against the same server, so both see the same
  load. GPU and CPU are separate runs of the same binary.
- Accuracy: the `dev` split of the human-written set, plus invented passages in
  which a sentence needs its neighbour. Whole passage against sentence by
  sentence, through the same guards.

**Measured on the #111 branch at `39e2c5e`.** The warm model met the
first-Correction target in five of six cases. Three sentences on CPU took
1,000.86 ms at the median. On eight sentences the first Correction arrived
sooner, but the whole run took more than twice as long on both backends.

Times are in milliseconds. “First” and “End” are medians for the whole-passage
and sentence paths. “Repeat” and “Last edit” are median completion times on
the sentence path with the cache warm. The count shows runs with a Correction
out of all runs for each path. With so few runs, p95 is the slowest sample.

| Backend | Sentences | Count | First whole | First sentence | First sentence p95 | End whole | End sentence | Repeat | Last edit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| GPU | 1 | 10/12 | 596.81 | 610.94 | 719.00 | 588.72 | 583.12 | 0.41 | 623.25 |
| GPU | 3 | 8/8 | 1324.53 | 532.34 | 1598.65 | 1324.53 | 2391.00 | 1.81 | 897.92 |
| GPU | 8 | 6/6 | 2833.40 | 703.86 | 1386.25 | 2833.40 | 6544.89 | 4.10 | 979.83 |
| CPU | 1 | 10/12 | 585.44 | 593.10 | 638.18 | 579.37 | 585.58 | 0.36 | 632.72 |
| CPU | 3 | 8/8 | 1431.67 | 1000.86 | 1640.21 | 1431.67 | 2517.42 | 1.10 | 1043.29 |
| CPU | 8 | 6/6 | 2907.62 | 756.29 | 1398.67 | 2907.62 | 7039.63 | 2.75 | 1084.34 |

The first Correction can come from a later sentence. The timer stops when
the engine returns an edit, before the desktop shows it. For eight sentences
with a cold model, the median first Correction on the sentence path took
3.01 s on GPU and 3.07 s on CPU (two runs each). The warm target excludes
model startup. With a warm model, the median time to finish eight sentences
was 6.54 s on GPU and 7.04 s on CPU. `gram trigger fix` waits up to 35 seconds
for the final reply, including five seconds beyond the 30-second run deadline.
Test `gram trigger fix` end to end before release.

On the human-written development split, the sentence path fixed 53 of 155
items exactly and changed 5 of 150 clean controls. On the neighbour fixtures,
it found 46 of 60 wanted fixes against 45 for the whole passage. Both paths
left the four clean passages unchanged. These runs exclude the proposed
punctuation filter and the held-out split.

To repeat the measurements, use the isolated local model setup below with
`GRAM_BENCH_ENGINE=local_llm` and `GRAM_BENCH_WARM_ROUNDS=2`. Run
`cargo test --locked --release -p gram --bin gram passage_correction_benchmark -- --ignored --nocapture --test-threads=1`.
Set `GRAM_BENCH_FILTER` to `1`, `3`, `8` or `neighbours` for one group.
Use the same power profile for both paths and run other heavy jobs separately.

## Spelling confidence (GRAM-51)

The spelling engine no longer takes Harper's first suggestion. It ranks
Harper's candidates by a keyboard-aware edit cost, word frequency and Harper's
own score, and offers a Correction only when the winner is clearly ahead of the
runner-up. It drops a candidate that either dictionary does not accept, that is
not a common word, or that is another word family. When the typo is a known
word plus `-ing`, `-ed` or `-s`, the candidate must be a regular form of that
word (`stoped` → `stopped`), not a word that only shares its first letters
(`writed` is not `writhed`). It stays silent when the best match is another
family (`studing`), when the typo is the regular ending on an irregular verb
(`puted`, `goed`), and when the first letter would change to a far-away key
(`tounge` is not `lounge`). A missed error is better than a wrong change. The rules are in
`crates/gram-spelling/src/confidence.rs`. The word counts are third-party data
(`crates/gram-spelling/data/THIRD-PARTY.md`).

`crates/gram-spelling/tests/confidence.rs` needs no model. It checks the wrong
suggestions GRAM-35 found, ties, dialect-specific words and the 104 common
typos in `tests/fixtures/typos.txt` (none may be wrong).

Round 2 added four typo sets outside the tuning fixture, in
`crates/gram-spelling/tests/fixtures/` (`heldout.txt`, `heldout-2.txt`,
`heldout-3.txt`, `heldout-4.txt`). Only `heldout-4.txt` is held out: it was
written and committed before the last rules and run only once they were final.
The others were read while the rules changed, so they guard against regression.
Each test line is `typo right`; staying silent is fine when the right word is
out of reach. The test asserts a wrong-word ceiling per set.

### Joined words

The ignored `joined_word_benchmark` runs with the composed tests above. It reads
`joined-dev.tsv` and `joined-evaluation.tsv` in the spelling test fixtures. Each row
lists the source, phrase group, error size, input and expected output. The two
files use different intended word pairs. The evaluation file was fixed before
development and is now a regression set.

- `everyday` rows are hand-written examples, separate from the everyday benchmark
  below. `generated` rows use the same sentence frame with a letter swap or the
  last two letters of the first word dropped.
- `listed` means the intended pair appears in the original fused-word table.
  `other` pairs exercise the dictionary search. `one` counts one missing letter
  or a swap. `two` counts two missing letters, including omissions in both words.
- A match must reproduce the whole reference. Leaving an error untouched is a
  miss. Any other result is wrong. Controls must stay unchanged. For changed
  text, the test requires exact Undo and reports any further changes on repeat.

## Everyday harder error and clean control set (#17)

`crates/gram-spelling/tests/fixtures/corrections/everyday.json` is a separate
78-item evaluation set (46 error items covering 49 target edits, plus 32 clean
controls), written by Gemini 4 Hydrogen for everyday typing and clean-control
checks. It is scored independently of `composed.rs`'s existing 38-error
floor (`FIXED_FLOOR = 23`), 30-trap ceiling (`TRAPS_CEILING = 1`), and warm
1 s paragraph budget. Because LLM engines keep collective agreement as written
after [#177](https://github.com/v3rse/gram/pull/177), `email-3` (`the team decide`
/ `decides`) and `long-1` (`The garden committee meet` / `meets`) keep their
38-error `reference` for `composed.rs` (`fast`) and list `accept` variants with
both collective forms for LLM benchmark scoring (`Score::record_sample`).

- **Error items (46):** `were_where` (`Were`/`Where`, 4), `their_there_theyre` (4),
  `your_youre` (3), `its_it_s` (3), `then_than` (3), `affect_effect` (3),
  `confusables` (`to`/`too`, `lose`/`loose`, `past`/`passed`, `accept`/`except`,
  `who's`/`whose`, `weather`/`whether`, `could of`, 7), `missing_words` (6),
  `tense_agreement` (8), and `everyday_mixed` (5, including multi-error
  sentences). Contraction fixes accept both the contracted and uncontracted
  equivalent forms (for example `It's` and `It is`, `you're` and `you are`).
- **Clean controls (32):** `were_where_control` (4 valid `Were`/`Where`
  sentences), `meaning_change_control` (18 valid sentences with `effect` as
  noun/verb, `then`/`than`, `their`/`there`/`they're`, `its`/`it's`,
  `your`/`you're`, `loose`, `except`, past-tense `read`, `barely`,
  `principal`, `advise`, `stationery`), and `everyday_clean_control` (10
  everyday controls including `Whose`, British `Colour` and `The committee
  are`, `had had`, `That that`, and casual `lol` chat).

Non-ignored unit tests in `crates/gram-spelling/tests/everyday.rs` validate
schema/label invariants, no identical sentences with existing `corrections/*.json`
and typo fixtures (a few controls intentionally mirror `traps.json` idioms),
scorer behavior on exact/missed/partial/extra-edit/rejected outcomes, collective
`accept` variants on `email-3`, and `SpellingCorrector` clean-control behavior
on every `cargo test` run. LLM-authored sentences can favor LLMs, so #17 also has
a [human-written evaluation set](#human-written-evaluation-set-17).

### Reproducing target checks

Fast Proofbird + Harper run on `everyday.json` (skips the 30-paragraph loop;
takes ~2–3 s once compiled; set `GRAM_BENCH_FILTER` to run one category or id):

```sh
GRAM_PROOFBIRD_DIR=$(uv run scripts/prepare-proofbird.py) &&
GRAM_ONNX_RUNTIME=$(uv run scripts/prepare-proofbird.py --runtime) &&
export GRAM_PROOFBIRD_DIR GRAM_ONNX_RUNTIME ORT_DISABLE_TELEMETRY=1 &&
cargo test --locked --release -p gram-spelling --test everyday composed_stack_everyday_benchmark -- --ignored --nocapture --test-threads=1
```

Daemon `RoutedCorrector` check (`crates/gram/src/bin/gram/daemon/correction_benchmark.rs`)
supports `GRAM_BENCH_ENGINE=fast` or `local_llm`, optional `GRAM_BENCH_MODEL=/path/to/model.gguf`
(computes and prints the file's size and SHA-256 without modifying the file, and
checks it against `GRAM_BENCH_MODEL_SHA` when set), `GRAM_BENCH_FILTER`, and
`full_correction_benchmark` with `GRAM_BENCH_WARM_ROUNDS=0..5`:

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run" "$scratch/local"
cp -a --reflink=auto "${XDG_DATA_HOME:-$HOME/.local/share}/gram/rewrite" "$scratch/local/"
XDG_RUNTIME_DIR="$scratch/run" \
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" \
ORT_DISABLE_TELEMETRY=1 \
GRAM_PROOFBIRD_DIR="$(uv run scripts/prepare-proofbird.py)" \
GRAM_ONNX_RUNTIME="$(uv run scripts/prepare-proofbird.py --runtime)" \
GRAM_BENCH_LOCAL_DATA="$scratch/local" \
GRAM_BENCH_ENGINE=local_llm \
cargo test --locked --release -p gram --bin gram everyday_correction_benchmark -- --ignored --nocapture --test-threads=1
rm -rf "$scratch"
```

### Measured everyday results

All four runs below executed after merging `1cd89a2` (which preserves writer
forms for US/British spelling, collective agreement, deliberate repeats, and
chat casing in `local_llm` and `provider`) on Linux x86-64 (Ryzen 5 PRO 5650U,
Radeon Vega 7 Vulkan iGPU) through `RoutedCorrector` with
`CORRECTION_INSTRUCTIONS` and `ProcessLauncher` (`--spec-type ngram-simple`,
n=3, m=16) on AC power (`profile=balanced`, `AC=1`) while other builds ran
(`load(1m)` 4.73–12.42). Because of host load, treat the timings below as loaded
measurements and not as evidence for or against the 1 s warm budget. (An
earlier pre-`1cd89a2` run at `56e5902` had higher clean-control false positives
before the writer-forms guard landed.)

| Engine / Model | Exact / 46 | Partial | Missed | Wrong / extra | Target edits (matched / missed / extra) | Clean controls / 32 (changed, extra edits) | Warm item p50 / p95 (under load) | Cold load | Peak RSS (gram + server) |
| --- | ---: | ---: | ---: | ---: | --- | ---: | ---: | ---: | --- |
| `fast` (Proofbird v2.0.0 int8 + Harper) | 24 | 1 | 21 | 0 | 27 / 22 / 0 | 30 / 32 (2, 2) | 23.2 / 59.5 ms | 1,894.9 ms | 396 MiB + 0 |
| `local_llm` Qwen3.5-0.8B Q4_K_M (iGPU) | 29 | 1 | 11 | 5 | 32 / 17 / 5 | 31 / 32 (1, 1) | 1,093.9 / 1,972.7 ms | 4,028.4 ms | 12.9 + 231 MiB (+ GPU) |
| `local_llm` Qwen3.5-2B Q4_K_M (iGPU) | 40 | 0 | 2 | 4 | 45 / 4 / 5 | 31 / 32 (1, 1) | 2,015.7 / 3,491.4 ms | 5,061.4 ms | 12.7 + 232 MiB (+ GPU) |
| `local_llm` Gemma 4 E2B Q4_0 (iGPU) | 44 | 0 | 1 | 1 | 47 / 2 / 1 | 31 / 32 (1, 2) | 1,592.2 / 2,513.9 ms | 9,730.2 ms | 12.9 + 206 MiB (+ GPU) |

Exact unpinned GGUF SHA-256 digests run above (with `GRAM_BENCH_MODEL_SHA`):
- `Qwen3.5-2B-Q4_K_M.gguf`: `aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223` (`1,280,835,840` bytes)
- `gemma-4-E2B-it-Q4_0.gguf`: `31d3a3c630d4e71a7416498c42660dd3805066948acaec76a47e1ffac7010132` (`3,041,378,400` bytes)

Notes and honest gaps:

- **Zero rejections and clean meaning controls:** All four models had `0`
  `InvalidOutput` rejections on both error and control items and left all
  `18/18` `meaning_change_control` and `4/4` `were_where_control` items
  unchanged.
- **Misses and extra edits:**
  - `fast` missed all `4/4` `were_where`, all `6/6` `missing_words`, `5/7`
    `confusables`, `4/8` `tense_agreement`, `1/3` `its_it_s`, `1/3`
    `affect_effect`, and the tense edit in `mixed-3`, with `0` extra edits on
    error items and `2` clean-control changes (`The committee are` → `is`, `lol` → `Lol`).
  - `Qwen3.5-0.8B` (iGPU) fixed `8/8` `tense_agreement` and `5/6`
    `missing_words`, missed `11` error items, and made `5` wrong/extra edits
    (`Were are we supposed...` → `Were we supposed...`, `there sending` →
    `there is`, `its too late` → `it was too late`, `accept` → `, accepting`,
    and `weather or not` → `if`). After `1cd89a2`, it kept `The committee are`
    and `That that`, leaving `1` clean-control edit (inserted comma in
    `That that worked on the first try, surprised everyone.`).
  - `Qwen3.5-2B` (iGPU) fixed `40/46` (`8/8` `tense_agreement`, `6/6`
    `missing_words`, `5/5` `everyday_mixed`, `3/3` `affect_effect`), missed
    `2` (`Your welcome`, `Who's notebook`), and made `4` wrong/extra edits
    (changing `ends up` → `ended up`, rewriting `there sending someone up now` →
    `someone is being sent up now`, changing `their` → `the` in
    `over the near the freight elevator`, and changing `finished` → `has finished`
    alongside `its` → `it is`). After `1cd89a2`, it kept `The committee are`
    and `That that`, leaving `1` clean-control edit (inserted `and` in
    `That that worked on the first try and surprised everyone.`). In an earlier
    pre-`1cd89a2` full-corpus run at `56e5902` (`load(1m)=6.12`), `Qwen3.5-2B`
    (iGPU) completed the corpus and everyday sets and hit
    `CorrectionError::Unavailable` during the 30-request warm paragraph loop.
  - `Gemma 4 E2B` (iGPU) fixed `44/46` (all `4/4` `were_where`, `8/8`
    `tense_agreement`, `6/6` `missing_words`, `5/5` `everyday_mixed`, `3/3`
    `affect_effect`, `3/3` `its_it_s`, `3/3` `your_youre`, `3/3` `then_than`),
    missed `1` (`Who's notebook`), and made `1` wrong edit (dropped `over their`
    in `"Please put the labeled boxes near the freight elevator."`). After
    `1cd89a2`, it kept `The committee are`, `That that`, and lowercase `lol`,
    leaving `1` clean-control edit (added comma and period in
    `"lol, yeah, grab a seat and I'll be right there."`).
- **Untested models and modes:** `Qwen3.5-4B` (not cached locally), CPU-only
  `everyday` runs (`GGML_VK_VISIBLE_DEVICES=`), and hosted `provider` tiers
  (`openai`, `anthropic`, `google`, `openrouter`, `opencode`, `ollama`,
  `llama_cpp`) were not run in this evaluation.

## Human-written evaluation set (#17)

This set holds only text that people wrote and people corrected, taken from
published datasets. It has two splits. Each split has 155 items with errors and
150 clean controls. The `dev` split is for tuning. The `sealed` split is only for
final acceptance runs. The set was frozen on 2026-12-14, before any engine ran on
it.

The text is not in this repository, because some licences do not allow it. The
maintainer keeps it in a private folder with a manifest. Only totals are
published. Never put a sentence from the `sealed` split in a commit, an issue, a
report or a prompt.

### Sources

| Source | Terms | What it holds | `dev` errors / controls | `sealed` errors / controls |
| --- | --- | --- | ---: | ---: |
| [GitHub Typo Corpus](https://github.com/mhagiwara/github-typo-corpus) 1.0.0 | Terms follow each repository. Only lines from repositories with an MIT, Apache-2.0, BSD or CC0 licence file at that commit | Documentation typos, each fixed by one commit | 45 / 0 | 45 / 0 |
| [UD English EWT](https://github.com/UniversalDependencies/UD_English-EWT) `491be06` | CC BY-SA 4.0 for the annotations. Some of the text belongs to others | Reviews (`dev`); answers, blogs and newsgroups (`sealed`) | 45 / 0 | 45 / 0 |
| [ErAConD](https://github.com/yuanxun-yx/eracond) `8401d36` | MIT | Chat turns that second-language speakers typed | 0 / 0 | 30 / 30 |
| [Tatoeba](https://tatoeba.org/en/downloads) English, 2026-12-14 | CC BY 2.0 FR | Short sentences by self-reported native speakers, approved by another one | 0 / 90 | 0 / 75 |
| [CWEB](https://github.com/SimonHFL/CWEB) `08d1da0` | CC BY-NC-SA 4.0 | Website text, two annotators | 35 / 45 | 35 / 45 |
| [JFLEG](https://github.com/keisks/jfleg) `ee06ff8` | CC BY-NC-SA 4.0 | Learner essays, four annotators | 30 / 15 | 0 / 0 |

CWEB and JFLEG allow only non-commercial use. They are in a separate file in each
split, and their results are reported separately.

These sources were checked and not used:

- Write & Improve and FCE: the licence bars information derived from the data in
  a product that is "licensed". That is unclear for an open-source app.
- LOCNESS: the text may not go to third parties.
- CoNLL-2014 test data and the GMEG corrections: no licence is stated.
- Lang-8, NUCLE and GMEG Yahoo: they need a sign-up.
- Holbrook: text from a published book, with no reuse terms.
- Lists of misspelled words: they have no sentences.
- The e-mails in EWT: they are private mail of named people.

### How items were chosen

Scripts chose the items with a fixed seed and written filters. Two runs gave
identical files. No engine output was used.

- In an error item, every human reference changes more than case and punctuation.
- In a control, every human reference leaves the text as it was.
- Items with links, contact details, credentials, markup or offensive words were
  dropped.
- The kinds of error take turns, and typing mistakes take two turns. So rare
  kinds appear more often than in real typing. The totals are not a natural
  error rate.
- The splits share no source document, repository owner, commit author, Tatoeba
  member, sentence or run of six words. They also share no sentence or run of six
  words with the test fixtures in this repository.
- Four sources publish no author ids. For these, a whole source or a whole group
  of sites goes to one split. CWEB `.gov`, `.edu`, `.mil`, `.int` and `.museum`
  sites are in `dev`. Its `.com`, `.org`, `.net` and `.info` sites are in `sealed`.

The splits are therefore different in kind. Compare one source with the same
source, not the `dev` total with the `sealed` total.

### Checksums

| File | SHA-256 |
| --- | --- |
| `dev/open.json` | `f5f95906ab7781cb6fffd8ab6196d05a79a910b96a92d64914d685f5bf89d094` |
| `dev/noncommercial.json` | `c0547f36438a836abdbc0a4c30f852aa0923465d43a9feb17fda3917553f7ade` |
| `sealed/open.json` | `456e1b179f0207fa8962a850c5440e9ac2a7221eefe192e4ad1dc9e3ace43abf` |
| `sealed/noncommercial.json` | `afc7d09816fc2189a601f3a6527bbe7dc4a3aa744b33ae30e2e009e5bcfb44b7` |

### Run an external corpus

`external_correction_benchmark` reads the file named in `GRAM_BENCH_CORPUS`. It
prints that file's SHA-256 and totals, and never its text. The file has the same
format as `everyday.json`, plus a `source` name and optional `tags`. The test is
ignored by default, so `cargo test` does not need the data.

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
XDG_RUNTIME_DIR="$scratch/run" \
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" \
ORT_DISABLE_TELEMETRY=1 \
GRAM_PROOFBIRD_DIR="$(uv run scripts/prepare-proofbird.py)" \
GRAM_ONNX_RUNTIME="$(uv run scripts/prepare-proofbird.py --runtime)" \
GRAM_BENCH_CORPUS=/path/to/corpus.json \
cargo test --locked --release -p gram --bin gram external_correction_benchmark -- --ignored --nocapture --test-threads=1
rm -rf "$scratch"
```

`GRAM_BENCH_ENGINE=local_llm` also works, with the variables in
[Reproducing target checks](#reproducing-target-checks).

The scorer is `crates/gram-spelling/tests/support/corpus_score.rs`. Its unit
tests use invented sentences.

- It compares the output with every human reference and uses the closest one.
- **Exact:** the output equals a reference. **Partial:** some wanted edits, and no
  others. **Missed:** no change. **Wrong:** at least one edit that the closest
  reference does not have.
- Case never counts in these numbers. Case-only edits have their own count.
- Word edits and punctuation edits are counted separately.
- A split or joined word is one edit, also beside another mistake. Until #106 it merged
  with its neighbour, so fixing only one of the two could count as wrong.

### Fast baseline

Build `1235482` with the pinned Proofbird v2.0.0 int8 and Harper. The harness
change does not touch the engine. Each edit cell shows matched / missed / extra.

Both splits were scored again after the split and joined word fix for #106. No item changed
its result. Only the number of missed edits fell. The `sealed` rows come from the one run for
#106, on the same engine.

| Split | Source | Errors | Exact | Partial | Missed | Wrong | Word edits | Punctuation edits | Case-only edits |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `dev` | EWT reviews | 45 | 14 | 3 | 23 | 5 | 23 / 38 / 5 | 0 / 3 / 0 | 0 / 0 / 11 |
| `dev` | GitHub Typo Corpus | 45 | 13 | 1 | 30 | 1 | 14 / 33 / 1 | 0 / 1 / 0 | 0 / 0 / 0 |
| `dev` | **Open sources** | **90** | **27** | **4** | **53** | **6** | 37 / 71 / 6 | 0 / 4 / 0 | 0 / 0 / 11 |
| `dev` | CWEB | 35 | 4 | 4 | 27 | 0 | 8 / 38 / 0 | 0 / 7 / 0 | 0 / 1 / 0 |
| `dev` | JFLEG | 30 | 6 | 5 | 19 | 0 | 11 / 36 / 0 | 0 / 6 / 0 | 9 / 0 / 0 |
| `dev` | **Non-commercial sources** | **65** | **10** | **9** | **46** | **0** | 19 / 74 / 0 | 0 / 13 / 0 | 9 / 1 / 0 |
| `sealed` | ErAConD | 30 | 2 | 6 | 19 | 3 | 12 / 29 / 3 | 0 / 23 / 0 | 6 / 6 / 1 |
| `sealed` | EWT answers, blogs, newsgroups | 45 | 8 | 4 | 26 | 7 | 21 / 45 / 8 | 0 / 4 / 0 | 0 / 0 / 7 |
| `sealed` | GitHub Typo Corpus | 45 | 12 | 0 | 28 | 5 | 17 / 27 / 6 | 0 / 0 / 0 | 0 / 0 / 0 |
| `sealed` | **Open sources** | **120** | **22** | **10** | **73** | **15** | 50 / 101 / 17 | 0 / 27 / 0 | 6 / 6 / 8 |
| `sealed` | **Non-commercial sources** (CWEB) | **35** | **0** | **4** | **29** | **2** | 4 / 53 / 3 | 0 / 11 / 0 | 0 / 3 / 0 |

Fast changed 1 of 150 controls in each split: one CWEB sentence in `dev` and one
ErAConD turn in `sealed`. No control had a case-only change.

Exact fixes by kind of error. The number in brackets is the count of wrong items:

| Kind | `dev` open | `dev` non-commercial | `sealed` open | `sealed` non-commercial |
| --- | ---: | ---: | ---: | ---: |
| Typing mistake | 14 of 23 (2) | 5 of 12 (0) | 8 of 30 (6) | 0 of 6 (0) |
| Apostrophe or contraction | 6 of 12 (0) | 3 of 7 (0) | 8 of 17 (1) | 0 of 4 (0) |
| Word form (tense, number) | 4 of 11 (0) | 1 of 6 (0) | 4 of 14 (1) | 0 of 3 (0) |
| Real word, wrong place | 0 of 12 (0) | 0 of 7 (0) | 0 of 15 (1) | 0 of 4 (0) |
| Missing or extra word | 0 of 7 (0) | 0 of 7 (0) | 1 of 10 (1) | 0 of 4 (1) |
| Split or joined word | 0 of 11 (3) | 1 of 6 (0) | 0 of 11 (2) | 0 of 3 (0) |
| Word choice | 0 of 5 (0) | 0 of 6 (0) | 1 of 8 (0) | 0 of 3 (0) |
| Several kinds in one sentence | 3 of 9 (1) | 0 of 14 (0) | 0 of 15 (3) | 0 of 8 (1) |

Exact fixes by type of text. One item can be in more than one row:

| Text | `dev` open | `dev` non-commercial | `sealed` open | `sealed` non-commercial |
| --- | ---: | ---: | ---: | ---: |
| Lowercase | 3 of 8 | 1 of 8 | 3 of 17 | none |
| Informal | 6 of 12 | none | 2 of 9 | 0 of 1 |
| Six words or fewer | 3 of 8 | 1 of 1 | 0 of 9 | 0 of 1 |
| Has a contraction | 3 of 12 | 0 of 7 | 6 of 18 | 0 of 6 |
| Has a negation | 8 of 20 | 5 of 19 | 6 of 36 | 0 of 5 |
| Linked edits (side by side) | 3 of 5 | 0 of 7 | 1 of 9 | 0 of 4 |

Timing under load, on battery in the power-saver profile (`AC=0`,
`load(1m)` 4.55–5.14, Ryzen 5 PRO 5650U, six threads). Do not use it as evidence
for or against the 1 s budget. These are single sentences, not paragraphs.

| File | Cold load | First item | Warm item p50 / p95 | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| `dev/open` | 1,449 ms | 123.7 ms | 17.2 / 78.6 ms | 450 MiB |
| `dev/noncommercial` | 1,337 ms | 41.7 ms | 19.9 / 66.1 ms | 446 MiB |
| `sealed/open` | 940 ms | 24.0 ms | 18.0 / 68.8 ms | 450 MiB |
| `sealed/noncommercial` | 899 ms | 37.9 ms | 19.2 / 48.6 ms | 401 MiB |

### Gaps and limits

- No published set with clear terms has chat between native speakers. ErAConD is
  second-language speakers who type to a bot. EWT is native-style web text.
- There are no lowercase clean controls. The annotators add capitals, so a
  lowercase sentence never counts as clean. Only 36 of the 300 controls use
  informal words.
- EWT marks errors inside words only, and a GitHub commit fixes one thing in a
  line. Their references can keep other errors, commas and lowercase letters. So
  some "extra" and case-only edits there are good ones.
- Annotators differ. A correct fix that no annotator chose counts as wrong, for
  example `no one` where the reference has `no-one`.
- All `dev` labels were read before the freeze. Two wrong ones were dropped, and
  other problems became filters for both splits. `sealed` labels were not read, so
  a few can be wrong. No label changed after the freeze.
- Some models may have seen this text in training. All sources are public, and
  EWT, JFLEG and Tatoeba are widely used.
- With 155 items, one split cannot show a small difference between engines.
