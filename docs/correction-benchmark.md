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
