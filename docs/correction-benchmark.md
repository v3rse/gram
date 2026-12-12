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

## Model spikes

- [Hex on-device models (#104)](hex-correction-spike.md) tests a typing-model guard on Fast and documents why the cleanup tagger does not fit Correction.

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
