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

## Model spikes

- [Hex on-device models (#104)](hex-correction-spike.md) tests a typing-model guard on Fast and documents why the cleanup tagger does not fit Correction.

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
