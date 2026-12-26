# Hex on-device Correction spike

Issue [#104](https://github.com/v3rse/gram/issues/104) tested Hex's typing model
as a veto on Fast and checked whether its dictation tagger could make
Corrections. Both models ran on Linux CPU. The Rust benchmark runs headlessly
through gram's Correction router.

Drop the cleanup tagger and the tested typing guard. The cleanup tagger
lacks spelling and grammar replacement labels. Keep the typing model as a
candidate for a re-ranking experiment. The guard prevented one trap edit
at 2.3 to 2.4 times Fast's warm p95 and could only remove existing edits.

## What Hex ships

### HexTypingLM-38M v1

Hex ships a 37.4M-parameter causal language model trained from scratch. Its
Core ML export takes two int32 arrays of shape `[1,32]`, named `input_ids`
and `attention_mask`. It returns FP16 `logits` of shape `[1,32,48128]`.
Each row has one score for each possible next token in its byte-level BPE
vocabulary. The model has no edit labels. Hex generates word candidates
elsewhere, then sums next-token log probabilities for each candidate and its
right context. It uses the newest left context that fits, a start token and
right padding. [Release](https://github.com/anomalyco/hex/releases/tag/ios-typing-lm-v1) ·
[Hex scoring code](https://github.com/anomalyco/hex/blob/b09efa75e0becc094ecad1067b54ea73dd21279e/ios/HEXShared/FullKeyboard/NeuralLM/KeyboardNeuralLM.swift#L563-L635)

The archive's `LICENSES.md` lists FineWeb, FineWeb-Edu and FineWeb-2 under
ODC-By 1.0, and the human-written parts of OpenAssistant 1/2 and Aya under
Apache-2.0. Hex reports no base model or teacher. The metadata describes the
weights as `ODC-By-1.0 / Apache-2.0 clean-room (see LICENSES.md)`. The archives
contain no separate license grant for the weights. The source repository
licenses the code under MIT. ODC-By covers the FineWeb databases. Rights
in the individual pages are outside that grant.
[Hex acknowledgements](https://github.com/anomalyco/hex/blob/b09efa75e0becc094ecad1067b54ea73dd21279e/ios/docs/acknowledgements.md#L118-L130) ·
[FineWeb-2 data card](https://huggingface.co/datasets/HuggingFaceFW/fineweb-2) ·
[ODC-By 1.0 §2](https://opendatacommons.org/licenses/by/1-0/)

The public Hex tree and the release offered no source checkpoint or ONNX
export for these weights. The preparation script reads the FP16 Core ML
graph and maps its operations to ONNX. It stores the FP16 weights as FP32
numbers and widens the two integer inputs to int64. Inference uses FP32 on
Linux. The script tests causal masking and the relative odds of two known
continuations. Core ML output parity remains unmeasured.

### Cleanup tagger v3.1

The Linux archive contains INT8 ONNX weights, a tokenizer and `runtime.json`.
Both archives lack a license file and a model card. Hex's release names
Apache-2.0 for the cleanup model. The specified Ettin encoder base checkpoint
and its three published dataset mixes carry MIT labels. The mixes include
Wikipedia and Stack Exchange, so the MIT labels alone do not establish that
the individual sources meet gram's training rule. Hex does not list the
data or terms for its own fine-tuning in the archives or runtime guide.
[Cleanup release](https://github.com/anomalyco/hex/releases/tag/model-cleanup-tagger-3) ·
[Ettin model card](https://huggingface.co/jhu-clsp/ettin-encoder-32m) ·
[Ettin pre-training data](https://huggingface.co/datasets/jhu-clsp/ettin-pretraining-data) ·
[Extension data](https://huggingface.co/datasets/jhu-clsp/ettin-extension-data) ·
[Decay data](https://huggingface.co/datasets/jhu-clsp/ettin-decay-data)

Hex's Linux code runs the ONNX graph with Tract. It tokenizes spoken text
with speech-model and style prefix tokens. The model takes int64
`input_ids` and `attention_mask`, both `[1,T]`. Hex takes the first token
score per word and decodes overlapping windows. The five float outputs are
listed below. [Hex runtime contract](https://github.com/anomalyco/hex/blob/b09efa75e0becc094ecad1067b54ea73dd21279e/docs/cleanup-v3-runtime.md) ·
[Hex Linux code](https://github.com/anomalyco/hex/blob/b09efa75e0becc094ecad1067b54ea73dd21279e/src/dictation/cleanup/v2/v3/runtime.rs)

| Output | Width | Labels and use |
| --- | ---: | --- |
| `action_logits` | 15 | Keep text or mark opening phrases, fillers, restarts, abandoned words and correction cues for removal. A conditional random field (CRF) picks a sequence of compatible labels. |
| `left_punct_proj` and `right_punct_proj` | 64 each | The decoder pairs adjacent surviving words to keep or strip punctuation, or set a comma, period, question mark, exclamation mark, colon, new line, or bullet. |
| `case_logits` | 4 | Keep case, capitalize or lowercase the first letter, or use all caps. |
| `span_logits` | 11 | Outside or beginning/inside a number, email, URL, code, or unit. Hex can normalize these spoken forms. |

The action labels are `KEEP`, `B_OPENER`, `I_OPENER`, `S_FILLER`,
`B_FILLER`, `I_FILLER`, `E_FILLER`, `S_RESTART`, `B_RESTART`,
`I_RESTART`, `E_RESTART`, `B_REPARANDUM`, `I_REPARANDUM`, `B_CUE`,
and `I_CUE`. Prefixes `B`, `I`, `E`, and `S` mark the beginning,
inside, end, or sole item of a span.

The Python smoke test ran the ONNX graph on Linux CPU and returned finite
values with all five expected shapes. That test used ONNX Runtime. It did
not run Hex's Tract decoder. The labels cannot propose a grammatical
replacement or fix a misspelled word, and deleting speech disfluencies is
outside the Correction task. The benchmark stopped at this point for the
cleanup model.

## Benchmark method

The `hex` engine starts from the same guarded edits as Fast. It compares
each whole-word replacement with the original word. It scores the candidate
and up to four following tokens in the same context. It vetoes the edit if
the original leads by at least 3 natural log units, a ratio of about 20
to 1. The guard can remove a proposed edit and has no way to add one. The
threshold is fixed for this run.

The Rust benchmark measures a veto over edits Fast already accepted.
It leaves open whether the typing model can choose a better edit from
several candidates, including candidates Fast currently declines.

All three paths run the same 15 corpus samples, 42 probes and 30 traps.
The [existing scorer](../crates/gram-spelling/tests/support/correction_score.rs)
counts correct and wrong changes in the 38 seeded edits. Probe scoring
requires an exact match to the reference. The harness also counts changes
to three clean samples and 16 Protected text fixtures. Rejected outputs
count as unchanged and appear separately in the log.

Each engine runs in a fresh test process. Cold load measures initialization
with the files already on disk. It includes local asset verification and
server startup for Local LLM. Fast and Hex use assets verified during
preparation. The first check is timed separately. Warm timings are wall
time to collect and apply all edits, in a repeated loop over the six email
and long samples. The harness runs five passes after the full corpus pass.
The p50 is the median. The p95 is the time that at least 95% of checks met.
Linux reports peak resident memory per process in `VmHWM`. Local LLM has
a separate peak for the `llama-server` process.

Fast and Hex run in Rust with ONNX Runtime 1.32.0 on CPU. Local LLM uses the
existing Qwen3.5-0.8B Q4_K_M weights, `llama-server` b12867 and gram's
Correction prompt (the old one, replaced in
[#109](correction-benchmark.md#local-llm-correction-prompt-109)) and diff
guard. Vulkan devices are disabled. The runs use six CPU inference threads per
model.

## Corpus results

| Engine | Seeded catches / 38 | Wrong seeded edits | Exact probes / 42 | Wrong probe changes | Traps changed / 30 | Clean samples changed / 3 | Protected literals changed / 16 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Fast (Proofbird + Harper) | 23 | 2 | 27 | 0 | 1 | 0 | 0 |
| Fast + Hex typing guard | 23 | 2 | 27 | 0 | 0 | 0 | 0 |
| Local LLM (old prompt, before #109) | 24 | 1 | 20 | 0 | 0 | 0 | 0 |

## Timing and memory

| Engine | Warm p50 (ms) | Warm p95 (ms) | Cold load (ms) | First check (ms) | Peak RSS (MiB) | 1 min load, start to end |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Fast (Proofbird + Harper) | 169 | 237 | 1,115 | 91 | 438 | 5.74 to 6.50 |
| Fast + Hex typing guard | 400 | 574 | 1,887 | 169 | 713 | 6.50 to 8.03 |
| Local LLM (old prompt, before #109) | 4,459 | 5,733 | 2,329 | 1,047 | 13 gram + 1,083 server | 8.43 to 9.48 |

The host was x86-64 Linux with 12 logical CPUs. Its ACPI profile reported
`low-power` and AC was offline for all runs. Load includes all host
processes, including the benchmark. The runs used the same filesystem
and kept its page cache in place. The two Local LLM memory figures are
independent process peaks. No requests were rejected.

In a second run with Hex first, both engines scored the same as before.
Warm p95 was 625 ms for Hex at a load of 8.34 to 9.50. It was 273 ms for
Fast at a load of 9.50 to 8.75. The power profile and AC state were the same.

This FP32 conversion added about 275 MiB and 338 ms at p95 for one avoided
trap edit, `lol` → `Lol`. The conversion stores the tied embedding and
output weights separately. The memory and latency figures apply to this
export. Hex also ships an INT8 variant.

The avoided edit scores 3.98 natural log units in favor of keeping the
original. The review found no other scored Fast edit that favored keeping
the original. Margins from 0 to about 3.9 therefore give the same edit set
on this corpus. The guard stayed under the 1 s paragraph budget.
Local LLM fixed one more seeded error and matched seven fewer probes.
Its warm p95 exceeded the paragraph budget.

## Follow-up for candidate re-ranking

The reviewer supplied the reference word for 27 single-word errors that
Fast missed. The typing model preferred all 27 reference words. This is
an upper bound for that candidate set, since a real engine must find those
words. A separate Python trial with simple inflections and one-edit spelling
variants found seven more seeded errors and four more probes. It also made
two wrong edits, one on a trap. The trial tuned its cutoff on this corpus,
and scoring every word took 55 seconds across the corpus.

A follow-up can rank the spelling candidates that Harper already returns,
including the ones Fast declines. Measure new catches and wrong edits on
held-out text, and compare the warm p95 and memory of an INT8 export.

The [context re-ranking spike](context-correction-spike.md) (#106) did this. It was not built.

## What this means for #12

Neither model can replace Proofbird. [#12](https://github.com/v3rse/gram/issues/12)
is optional accuracy work under [ADR 0010](adr/0010-published-correction-licenses.md).
The typing model needs another engine to propose edits. Its list of dataset
revisions, filters, and excluded sources is a useful example for a training
data record. The cleanup tagger inherits an encoder trained on Wikipedia,
and its own fine-tuning sources are undisclosed. It has no word-replacement
labels.

## Reproduce

Use the pinned Proofbird preparation script and the Hex preparation script.
The Hex script checks the released archives and the converted ONNX file.
It takes a cache directory outside the checkout. The model weights stay
there. The feature is for this spike. Default CI does not compile or test it.

```sh
scratch=$(mktemp -d)
mkdir -m 700 "$scratch/run"
export XDG_RUNTIME_DIR="$scratch/run"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus"
export ORT_DISABLE_TELEMETRY=1
GRAM_PROOFBIRD_DIR=$(uv run scripts/prepare-proofbird.py) &&
GRAM_ONNX_RUNTIME=$(uv run scripts/prepare-proofbird.py --runtime) &&
GRAM_HEX_SPIKE_DIR=$(uv run scripts/prepare-hex-spike.py "$scratch/hex") &&
export GRAM_PROOFBIRD_DIR GRAM_ONNX_RUNTIME GRAM_HEX_SPIKE_DIR
```

For the Local LLM row, copy the provisioned `rewrite` subdirectory of gram's
data directory into a private directory. The pinned Qwen and server assets
can come from the normal [Local Provider setup](rewrite.md#local-provider).

```sh
mkdir "$scratch/local"
cp -a --reflink=auto "${XDG_DATA_HOME:-$HOME/.local/share}/gram/rewrite" "$scratch/local/"
export GRAM_BENCH_LOCAL_DATA="$scratch/local"
export GGML_VK_VISIBLE_DEVICES=
for engine in fast hex local_llm; do
  GRAM_BENCH_ENGINE="$engine" cargo test --locked --release -p gram --bin gram \
    --features hex-spike hex_correction_benchmark -- --ignored --nocapture || break
done
```

| Release asset | SHA-256 |
| --- | --- |
| `HexTypingLM-38M-v1.zip` | `a428076dae2b1ff6a5e1cbe666f4476e99f0f20fb18a828ba007f904c855b593` |
| `HexTypingLM-38M-v1-fp16.zip` | `0e305a0231f344c31b68a06c29a582238e9c19a96b97f27f9ed21a2e3d4ba9a6` |
| `HexCleanupTagger-3-onnx.zip` | `e8e468e3e36b45a0c62f6aab136a49ecb0de451e43690f02bffe5303140c42ce` |
| `HexCleanupTagger-3-macos.zip` | `7fe0c6d2d0330ad0ed7ceaf82c518cef4c04b12b28dfd12490a7dca9cdc1f603` |
| Derived `typing.onnx` | `e51c7cd63f1f0ced37259d0cfdf235da60dabacf0cea81b3a8df07b348bf3faf` |
