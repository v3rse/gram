# Rewrite with a Provider

With no `[rewrite]` settings, Rewrite uses the **local** Provider: Qwen3.5-0.8B on a
`llama-server` that gram runs on your machine. See [Local Provider](#local-provider). To use
another Provider, choose it as follows.

Choose a Provider and model in `$XDG_CONFIG_HOME/gram/config.toml`, or in
`~/.config/gram/config.toml` when `XDG_CONFIG_HOME` is unset.

```toml
[rewrite]
provider = "llama_cpp"
endpoint = "http://127.0.0.1:8080/v1"
model = "your-model-name"
```

Set `model` to the name your Provider accepts. Omit `endpoint` to use the
default, or set it to the base URL or the full Chat Completions URL. Remote
endpoints require HTTPS. Local endpoints can use HTTP with a loopback address
or `localhost`.

| `provider` | Default endpoint | API key in the daemon's environment |
| --- | --- | --- |
| `openai` | `https://api.openai.com/v1` | `GRAM_OPENAI_API_KEY` |
| `google` | `https://generativelanguage.googleapis.com/v1beta/openai` | `GRAM_GOOGLE_API_KEY` |
| `openrouter` | `https://openrouter.ai/api/v1` | `GRAM_OPENROUTER_API_KEY` |
| `ollama` | `http://127.0.0.1:11434/v1` | `GRAM_OLLAMA_API_KEY` (optional) |
| `llama_cpp` | `http://127.0.0.1:8080/v1` | `GRAM_LLAMA_CPP_API_KEY` (optional) |
| `anthropic` | `https://api.anthropic.com/v1` | `GRAM_ANTHROPIC_API_KEY` |
| `opencode` | the running OpenCode (found by gram) | none |

`anthropic` uses Anthropic's Messages API with an API key. Set `model` to a
model your key can use. Sign-in with a Claude, ChatGPT or Gemini subscription
is not supported.

gram turns thinking off so the first text arrives sooner, but only where the
model accepts it. The models differ:

| Model | What gram sends |
| --- | --- |
| Haiku 5.5, Opus 5, Sonnet 5 | `thinking: {"type": "disabled"}` |
| Sonnet 5.5 | `thinking: {"type": "between_tools"}` (it rejects `disabled` with HTTP 400) |
| Opus 5.5, Fable 5.x, Mythos 5.x | no `thinking` field (they reject `disabled`; they think at the default effort) |
| Any other model | no `thinking` field |

A model that thinks anyway sends `thinking` blocks before its text. gram skips
them and shows only the first `text` block. Thinking counts against
`max_tokens` (16,000), so a model that thinks at length can still delay the
first text. A Correction request sends a smaller cap; see
[Correction requests](#correction-requests). The `anthropic` Provider has not run against the live API yet: no
key was available. That check is pending.

`opencode` sends the Rewrite to an OpenCode that is already running. gram never
starts OpenCode. It finds the local service in
`$XDG_STATE_HOME/opencode/service.json` (or `~/.local/state/opencode/service.json`),
which must be a regular file (not a symlink) that you own and that nobody else
can read. gram talks only to a loopback address (it dials `127.0.0.1` for
`localhost`). A file can outlive the OpenCode that wrote it, and its port or PID
can be reused. So before gram sends the passage it calls `GET /api/info` and
checks that the service reports the same `pid` as the file. If it does not, gram
sends nothing and the Rewrite fails as unavailable. The service password goes to
that identity check, so it reaches whatever listens on the loopback address.
Set `model` to `provider/model`, for example `opencode-go/deepseek-v4-pro`. If
you leave `model` out, OpenCode uses its own default, which may be a model that
trains on your text. OpenCode answers in one piece, so the card shows the text
only when the Rewrite is complete. The Rewrite goes to whatever model you pick
there, under that provider's terms. A live Rewrite through the running OpenCode
took 3.4 s (`cargo run -p gram --example gram38_live opencode`).

The daemon reads the settings at the start of each Rewrite request. A key
placed in the TOML file has no effect. Set the key in Settings → Rewrite, or
with `GRAM_<PROVIDER>_API_KEY` in the daemon's environment. The environment
variable wins and Settings shows it as read-only. A key entered in Settings is
stored in the system keyring (Secret Service on Linux; login Keychain generic
password under service `io.github.v3rse.gram` on macOS). The page says "stored
in your system keyring". If that keyring has no password (detected for
gnome-keyring on Linux), the page says so in one line. If no keyring is
available, gram says so and stores the key in a file of mode `0600` next to
`config.toml` (`host::paths::secrets_path`). Keys are never written to a log.

The Rewrite shortcut runs `gram trigger rewrite`. Setup writes its bind to gram's own `hypr/gram.lua` (default `Super+Alt+.`, see [config.md](config.md#shortcuts-hotkeys)). A bind written by hand looks like this:

```lua
hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("gram trigger rewrite"), { description = "gram rewrite" })
```

Keep the description: gram finds the bind by it to show the key in its error capsule.

The card previews your selection
or the field text, up to 4,000 UTF-8 bytes. Tab or the same shortcut
cycles the Tone. If the preview takes multiple pages, Shift+Enter advances to
the next page once the current page is visible. Enter replaces the text once
the card shows the last page of the completed Rewrite. Esc closes the card.
Ctrl+Z restores the original for four seconds after a replacement; the capsule
says `Rewritten · Ctrl+Z undo` while gram holds that key. If gram cannot
catch it, the capsule says only `Rewritten`.
In Chromium editors with separate paragraph blocks, accept a Rewrite within one
paragraph at a time. gram refuses a replacement that would overwrite a block break or insert a newline.

The first Rewrite ever uses Concise. Later ones start with the Tone you used
last. gram stores it for all apps in `$XDG_STATE_HOME/gram/last-tone` (or
`~/.local/state/gram/last-tone`). A new Tone starts from your original text.

If the Provider fails, the error capsule says why: unavailable, timed out,
authentication failed, rate-limited, or invalid output. gram never tries another
Provider. Provider output skips the Protected-text guard; you see all of it
before Enter writes it.

For providers that require a key, a locked keyring prompts you to unlock it and
try again. If the keyring is unavailable and no file fallback key exists, the
capsule reports that the keyring is unavailable. These notices are distinct from
a missing key. Ollama and llama.cpp can run without a key when the keyring is
locked or unavailable; a key supplied through the environment still takes precedence.

gram holds the Enter, Tab and Esc keys only while the card is on screen: for
30 seconds of streaming, then 60 seconds for you to decide. After that the keys
go back to the app, even if the daemon hangs.

## Local Provider

`provider = "local"` is the default. Nothing is downloaded until you agree.

**First Rewrite.** If the model is not on disk, the card asks: "Download Qwen3.5-0.8B (about
570 MB) to rewrite on this computer?" Enter downloads and Esc cancels. Only Enter and Esc act on
this card (Tab does nothing), and Enter counts only after the card is on screen. The card says
to choose another Provider in Settings → Rewrite. With another Provider chosen, gram never
asks and never downloads.

**Download.** `crates/gram/src/provider/local/assets.rs` resolves runtime pins per target triple.
On `x86_64-unknown-linux-gnu`, gram fetches two files over HTTPS: the pinned Qwen3.5-0.8B Q4_K_M GGUF (532,517,120
bytes) from Hugging Face and the pinned llama.cpp b12867 Vulkan release archive (37,437,143
bytes) from GitHub (about 570 MB total). On `aarch64-apple-darwin`, gram fetches the same GGUF and
the [pinned llama.cpp b12867 macOS arm64 archive](correction-assets.md#release-inputs)
(16,968,447 bytes, about 549 MB total with the model). Targets without a pin
offer no download. You can start the download from **Settings → Rewrite**
(or **Settings → General** when **Local LLM** is selected) or by pressing Enter on the first
Rewrite card. Each file is written to a temporary file and checked against its size and SHA-256
before it is moved into place, and the archive is unpacked only after its check. A mismatch shows
"Model download failed its SHA-256 check" and discards the file.

Downloads run in the daemon background so focusing another field or closing Settings only detaches
the view—progress continues in Settings, and pressing the Rewrite key again re-attaches directly
to the live progress card. Pressing Esc on the downloading card or clicking **Cancel** in Settings
aborts the transfer and removes temporary files. When a download finishes while the Rewrite card
is attached, gram runs the Rewrite you asked for without another key press. A file that is already
in place is kept, so a second try fetches only what is missing.

On Linux, files live under `$XDG_DATA_HOME/gram/rewrite/` (default
`~/.local/share/gram/rewrite/`). On macOS, they live under
`~/Library/Application Support/gram/rewrite/`. Each keeps the model in
`models/<revision>/` and the runtime in `runtime/llama-b12867-vulkan/` or
`runtime/llama-b12867-macos-arm64/` for its platform. The files stay across
gram upgrades and outside the app bundle.

**The server.** gram starts `llama-server` with thinking and its web interface disabled.
It uses Vulkan on Linux or Metal on macOS when the GPU is available. Otherwise, it
uses six CPU threads. It accepts connections through a Unix socket. On Linux, the
socket is under `$XDG_RUNTIME_DIR`. On macOS, it is in a temporary `gram-llama-*`
folder under `~/Library/Application Support/gram/run/`. gram checks the
model's SHA-256 and runtime manifest each time it starts the server, and removes files that fail,
so the next Rewrite asks again. Process supervision lives behind a cfg-gated platform seam
(`crates/gram/src/host/process/`): Linux uses `prctl(PR_SET_PDEATHSIG, SIGKILL)` on a
dedicated spawn thread, and macOS runs a small supervisor (`gram __supervise-llama`) that watches
both `kqueue` `EVFILT_PROC` (`NOTE_EXIT`) on the parent PID and a `CLOEXEC` control pipe so
`llama-server` never outlives `gram` on normal quit, crash, or `SIGKILL`.

**Speculative decoding.** The server runs with n-gram speculation (`--spec-type ngram-simple`,
lookup size 3, draft size 16). It looks for the last 3 tokens in the text already in the context
and drafts the 16 tokens that followed them. The model checks every drafted token before it
keeps it, so the output is the same as without speculation; only the time changes. Rewrites and
Local LLM Corrections share this server. A Correction copies most of its input and gains the
most; a Rewrite copies less and gains less. See
[Local server speculation](correction-benchmark.md#local-server-speculation) for the numbers.

- **At login.** Once the model is downloaded, the daemon loads it as it starts, so the first
  Rewrite does not wait for the load.
- **Idle.** After 15 minutes with no Rewrite the server stops and its memory is freed. The next
  Rewrite starts it again (about 3 s). Change the time in Settings → Rewrite, or with
  `idle_minutes` under `[rewrite]`; `0` keeps it loaded. The same page shows whether the
  model is on disk and how large it is, and can delete it.
- **Crash.** If `llama-server` dies, the Rewrite in flight shows "Rewrite provider unavailable".
  The daemon keeps running, and the next Rewrite starts a new server.

**Timing.** On the benchmark laptop (AMD Renoir iGPU, Vulkan, power-saver profile), warm, six
passages of 100 to 130 words, 30 runs: first text p95 0.57 s, done p95 3.3 s. The budget is 1.2 s
and 6 s. The same run on 6 CPU threads missed the first-text budget (p95 about 2 s).
`cargo test -p gram --test local_real -- --ignored --nocapture real_timing` repeats it (see the
file's header for the data folder).

## Correction requests

The Local LLM and Rewrite provider tiers cap output. The base cap is
`64 + ceil((input UTF-8 bytes + ASCII digits) / 2)` tokens. This allows roughly
twice the expected English output and gives short passages extra room. A digit
counts twice because a model can spend one token on each.

* **Local `llama-server`** (the Local LLM tier, and the Rewrite provider tier
  set to `local`) receives the base cap as `max_tokens`.
* **Anthropic and OpenAI-compatible requests** (`anthropic`, `openai`,
  `google`, `openrouter`, `ollama` and `llama_cpp`) receive the base cap plus
  8,192 tokens. Anthropic and OpenAI count thinking against the cap, and some
  models always think. Without this room, the answer is cut short. OpenAI
  receives `max_completion_tokens`. The others receive `max_tokens`.
* The [OpenCode stateless endpoint](https://opencode.ai/docs/api) has no request
  token limit. Its existing timeout and response size limits apply.

If the provider rate-limits Fix or Review, the capsule shows
**"Correction rate-limited"**. After a rate-limited Always-on check, gram skips
checks for 30 seconds and resumes on a later typing pause. The wait belongs to
the Correction engine and, for the Rewrite provider tier, to the provider, model
and endpoint. Each of them has its own 30 seconds. If you change to another one,
it does not wait. If you change back before the 30 seconds end, gram still
waits.

### What LLM Corrections leave as written

A model often changes text that is already right. gram puts these changes back
before Fix, Review or Always-on sees them. A real fix in the same sentence still
applies. The rules cover the Local LLM and Rewrite provider tiers. They have no
setting, and they do not change the Fast engine.

| Kept as written | Example | Still corrected |
| --- | --- | --- |
| US or British spelling, in both directions | `colour` and `color`, `organise` and `organize` | `humourous` → `humorous`, `surprize` → `surprise` |
| Singular or plural agreement after a collective noun, in both directions | `The team are ready` and `The team is ready` | `The team members is` → `are`, `Each team are` → `is` |
| A word repeated on purpose | `I know that that is true`, `very very good` | `the the` → `the`, `It is is` → `It is` |
| Lower case in chat | `lol that was fun`, `ok cool` | `i think we should go` → `I think we should go` |

* **Spelling** uses a fixed list of word pairs and endings. A pair that is also a
  common mix-up, such as `check` and `cheque`, stays as written.
* **Collective nouns** come from a fixed list (`team`, `staff`, `family` and
  others). The noun must be the subject, so `The members of the team is` and
  `The man leading the team are` are still corrected. `its` and `their` stay too
  when they follow such a subject. Names of groups, such as a company or a sports
  club, are not covered.
* **Repeats** come from a fixed list (`that`, `had`, `very`, `really` and others).
  Any other doubled word counts as a typing slip. gram therefore also keeps an
  accidental `that that`.
* **Chat casing** covers a line that has no capital letters and at least one
  informal word, such as `lol`, `ok` or `btw`. The whole line keeps its lower
  case, including `i`. In any other line, only the informal word itself keeps its
  lower case.

The rules are in `crates/gram-core/src/llm_correction/writer_forms.rs`.

### Negation and intent guard

Automatic Corrections never add, remove, or swap a negation (`crates/gram-core/src/negation.rs`).

- **Covered engines:** **Fast** (`CorrectionPipeline`, including **Hex** when enabled), **Local LLM**, and **Rewrite provider** (`diff_llm_corrections`). **Rewrite** is not filtered because the user previews the entire replacement before pressing Enter.
- **Fix, Review, and Always-on:** All three flows share the same guard inside `CorrectionPipeline` and `diff_llm_corrections`. **Fix** never applies a negation-changing edit automatically, **Always-on** never counts a refused edit in `"N to fix"`, and **Review** refuses them too rather than surfacing ambiguous polarity flips.
- **Covered negations:** `not`, `n't` contractions (including `'`, `’`, `‘`, `ʼ`, `´`, missing or misplaced apostrophes like `dont`/`cant`/`do'nt`, split forms like `don t`/`don;t`, and stacked clitics like `couldn't've`), `cannot`, `never`, `no`, `nor`, `neither`, `none`, `nothing` (including `nothing's`), `nobody` (including `nobody's`), `without` (including split `with out`), `hardly`, `nowhere`, and clear near-miss non-word typos of these words (`nto`, `nott`, `nver`, `nevar`, `couldent`, `havnt`, `dosent`, `wihout`, and similar). (Backticks remain hard-protected as Markdown syntax by `ProtectedText`.)
- **What stays allowed:** Restoring missing apostrophes or fixing non-word negation typos (`dont` → `don't`, `cant` → `can't`, `nto` → `not`, `nver` → `never`, `couldent` → `couldn't`, `wihout` → `without`), preposition fixes for `ont` → `on`/`onto` and `nto` → `into`/`onto`, fixing spelling or agreement while keeping the same negation (`canot` → `cannot`, `noone` → `no one`, `don't` ↔ `do not`, `don't` → `doesn't`, `nobody's` → `nobody is`, `Neither Ada or Bob` → `nor`), fixes adjacent to a negation (`do not deply` → `do not deploy`), and safe fixes elsewhere in the same sentence when a negation edit is dropped.
- **Double negatives and dependent verbs:** Edits that remove or rewrite one side of a double negative (`don't have no` → `don't have any` or `have no`, `don't never go` → `never goes`) are refused and never applied automatically. When a negation edit is refused, dependent verb-form changes in the same clause—including coordinated verbs (`cook or clean` → `cooks or cleans`)—are dropped too so gram does not leave behind a new grammar error, while fixes after a new subject (`but he do` → `does`), subordinate clause (`what he want` → `wants`), or independent spelling fixes (`mony` → `money`) still apply.
- **What the guard cannot catch:**
  - Morphological negations (`un-`, `in-`, `im-`, `il-`, `ir-`, `dis-`, `non-`, `-less`, such as `possible` ↔ `impossible`) and unlisted restrictive words (`seldom`, `rarely`, `barely`, `scarcely`, `less` ↔ `more`).
  - Scope or modal shifts that keep the same negation family (`must not` ↔ `should not`), or reordering a negation within a single contiguous edit hunk.
  - Novel misspellings of negation words outside the covered near-miss rules: an edit deleting or dropping negation from an unrecognized misspelling can still pass.
  - Sarcasm or rhetorical meaning without a lexical negation change.
  - In `Fast` (`CorrectionPipeline`), edits stream in order, so a verb-form change emitted before a later refused negation edit cannot be retroactively dropped.
- **What the guard refuses conservatively:**
  - Double-negative resolution (`don't have no` → `don't have any`).
  - Edits involving real positive words that match negation homographs (`cant`, `wont`) or cross-family swaps (`This is no correct` → `not correct`, `There is know way` → `no way`).
  - Novel multi-character or real-word-adjacent negation typos outside the covered near-miss rules (`I don know` → `I don't know`, `nevermind` → `never mind`).
  - Multi-clause collective-noun restoration in `writer_forms.rs` stops `other_half` at clause boundaries and other verbs; when a relative-clause verb sits between a collective verb and `not`, `writer_forms` leaves the verb alone while the negation guard still prevents `not` from being dropped.
