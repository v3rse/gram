# Evaluate Rewrite on matched passages

This evaluation asks whether a writer can send a Rewrite answer as written.
It runs Concise, Friendly and Formal on the same passages.
Reviewers rate meaning and readability before they see the requested tone or provider.
The report includes those ratings and the time each answer took.

Everything here is a Cargo example, `rewrite_eval`, in `crates/gram/examples/rewrite_eval/`. Its tests run with the workspace tests. Nothing in the default path contacts a remote service, reads typed text or touches the desktop.

## Quick start (offline)

```sh
scratch=$(mktemp -d)
cargo run -p gram --example rewrite_eval --locked --offline -- run --provider echo --out "$scratch/baseline"
cargo run -p gram --example rewrite_eval --locked --offline -- blind --run "$scratch/baseline"
cargo run -p gram --example rewrite_eval --locked --offline -- report --run "$scratch/baseline"
```

`--provider echo` returns every passage unchanged. This baseline shows which sources already fit the requested tone and which still need work.
With dependencies already cached, `--offline` makes Cargo use the cache.
Run the same two commands to make and report a baseline again. Use a fresh output directory.

| Command | What it does |
| --- | --- |
| `run` | Sends every passage with every tone, one request at a time, and writes `manifest.json` and `records.jsonl`. It never overwrites an existing run. |
| `blind` | Writes `blind/`: the answers in shuffled order with the source and the meaning to keep, but no tone and no provider. Also writes `ratings.template.jsonl` and, apart, `key.json`. |
| `report` | Counts completion, latency and deterministic checks. With `--ratings` and a complete rating file, it adds the blind ratings joined to the requested tones. |
| `pair` | Pairs two runs of the same passages and tones. Shows the requested tone and two anonymous answers in random order, and ties identical answers. |
| `pair-report` | Joins the paired ratings to the key. |

## Opt-in local run

`--provider local` uses the installed Qwen3.5-0.8B model and the production Rewrite prompts.
It uses the production decoding settings and talks to `llama-server` over a private Unix socket.
The example copies the installed assets into a temporary directory before the provider checks their integrity.
It removes the copies when it exits. Use a private directory on a disk with room for the model and runtime.

```sh
scratch=$(mktemp -d ./rewrite-eval.XXXXXX)
mkdir -m 700 "$scratch/run"
DBUS_SESSION_BUS_ADDRESS="unix:path=$scratch/nobus" XDG_RUNTIME_DIR="$scratch/run" \
  cargo run --release -p gram --example rewrite_eval --locked --offline -- run --provider local \
  --data "${XDG_DATA_HOME:-$HOME/.local/share}/gram" --runtime-dir "$scratch/run" \
  --out "$scratch/candidate" --prompt-label "$(git rev-parse HEAD)"
```

The model and runtime must already be installed. If either is missing or damaged, the run stops.
Use Linux for the local provider. If you compare latency, run both candidates on the same quiet machine.
Save or remove the run directory before you commit.

### Repeat the paragraph regression cases

Add `--set paragraphs` to the `run` command for ten passages and 30 answers.
Cases A to C vary the errors in the same two paragraphs. Check that the people jump when they work where they stay.
The second paragraph must still say that the writer spent all day thinking about Christmas.
Check both clauses, spelling, capitals and punctuation in each Tone. Compare the three voices side by side.
The other cases cover an email, a chat message, a clean update, code and a URL, a short question, a delivery and a negated deadline.
The records contain the Provider text before the card restores the writer’s quote style.

## Judge the result

1. **Run** the frozen candidate on the `development` set while you build, and on the `confirmation` set only once the candidate, prompts and settings are frozen.
2. Open `blind/blind.md` and fill in `blind/ratings.template.jsonl`. Leave `key.json` closed. For `meaning`, choose `ok`, `lost`, `invented`, `changed` or `unsure`. Use the “must keep” list and accept any wording that preserves the meaning. For `readability`, use 1 for hard to follow, 3 for understandable and 5 for clear on the first read. Record the `tone_heard` as `concise`, `friendly`, `formal`, `neutral` or `unclear`. Mark `sendable` true only if you can send the answer as written.
3. Use `report --run DIR --ratings FILE` to see the requested tones and aggregate scores. The command requires complete ratings unless you pass `--allow-partial`. Check whether Concise removes filler, Friendly keeps refusals and limits, and Formal stays clear and respectful.
4. Use `pair --baseline DIR --candidate DIR --out DIR` to compare two runs on the same passages. Rate each answer's meaning and sendability in `pair-ratings.template.jsonl`. Set `choice` to `a`, `b`, `both`, `original` or `neither`. Then use `pair-report --pair DIR --ratings FILE`. A critical meaning failure overrides a preference for that answer. Change one factor at a time. The report lists differences in model, prompt and settings.

### The primary number and its denominator

The headline figure is **sendable unchanged, of all requested rewrites**.
An answer counts as sendable only if the reviewer also marks its meaning `ok`.
The denominator includes every passage times every tone.
Failed, incomplete, empty, missing, conflicting and unrated answers count against the result.

| Kind | Meaning |
| --- | --- |
| Failed | An error before any text. |
| Incomplete | Some text, then an error or the deadline. Never rated as sendable. |
| Empty | The stream ended without text. |
| Missing | No record for that passage and tone. |
| Conflicting | Several different records for one passage and tone. Not scored. |
| Identical duplicates | Matching text, status and error count once. The report uses the first record's timing. |

The report counts records for unknown passages or tones outside the grid.

### Latency

For each tone the report gives the count, median and maximum times in milliseconds.
First text counts complete and incomplete answers that showed text. Completion counts only complete answers.
Both exclude conflicting cells. The local run starts the server before timing requests.

## Deterministic checks

These are **leads for a reviewer, never a verdict**. A fluent answer can pass all of them and still lose a condition, and a flag can be a harmless rewording. Reviewer ratings stay in their own section.

| Flag | Raised when |
| --- | --- |
| `lost_literal` | An identifier, command, amount or quoted text from the fixture is not in the answer exactly. |
| `anchor_missing` | None of a retained meaning's accepted wordings appears. Several wordings are allowed. |
| `forbidden_pattern` | A wording that reverses the meaning appears, such as a refusal turned into an acceptance. |
| `hedge_words_dropped` | Fewer "might", "if", "unless", "only" and similar words than the source (English). |
| `promise_words_added` | More "I will", "we promise", "guarantee" and similar than the source (English). |
| `placeholder`, `wrapper` | A template slot such as `[INSERT_ID]`, or a preamble, code fence or surrounding quotes. |
| `language_drift` | A non-English passage lost its language markers or gained English function words. |
| `line_breaks_changed` | The sequence of line separators or the positions of blank lines changed. |
| `error_left` | A known mistake listed in the fixture’s `errors` still appears in the answer. |
| `list_flattened` | Fewer list lines than the source. |
| Concise: `longer_than_source`, `filler_left` | The answer is longer, or keeps phrases the fixture marks as filler. |
| Friendly: `added_apology`, `added_pleasantry`, `exclamation_surplus`, `padded` | Unrequested apology, greeting or sign-off, extra exclamation marks, or padding. |
| Formal: `jargon`, `informal_marks`, `inflated` | Stiff legal wording, contractions or slang, or inflation. |

Unchanged output is neither a pass nor a failure by itself. A source that already fits a tone (`fits_tones`) is a positive control: returning it as written is right, and editing it is counted as a needless edit. A source that needs the tone and comes back unchanged is counted as **not transformed**, separately.

## Fixtures

The sets contain synthetic, redistributable passages. They cover conditional offers, refusals, changed deadlines, numbers, quoted instructions, technical identifiers, lists, passages in other languages, filler, a casual register, and passages that are already good.

| Set | File | Use |
| --- | --- | --- |
| `development` | `fixtures/development.json` | Building and debugging. Tune against it freely. |
| `paragraphs` | `fixtures/paragraphs.json` | Regression cases for paragraph breaks, error correction and tone. Use for development. |
| `confirmation` | `fixtures/confirmation.json` | Fresh passages for a frozen candidate. Once a result guides a change, retire those passages and write new ones. |

The tests make sure that development and confirmation share no task ID or five-word sequence.
Each task records `retain` (the meaning to keep and accepted wordings), `literals` and `forbidden` wordings.
Use `filler`, `list_items` and `language_markers` where they apply.
Tests check the expected patterns against each original passage.
Use fictional writing and names. Use reserved example domains such as `example.test`.

## What a run pins

`manifest.json` records the fixture set and its SHA-256, the provider, the deadline and the seed.
A local manifest also records the model revision and filename, the prompt label and source hash, the decoding setting, and hashes of the runtime manifest and launcher source.
`report`, `blind` and `pair` require the fixtures that produced the run.
The same seed and run produce the same sheet. Keep the run, sheet and ratings together.

## Limits

The passages are a small synthetic challenge set. They show specific failures and compare candidates. They cannot estimate how often a failure happens in normal use, and they do not establish product parity. Judge each language with a fluent reader. The deterministic checks do not replace that judgement. The Rune card and keyboard interaction are not part of this evaluation.
