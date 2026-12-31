# Rewrite

Select a passage and use the [Rewrite shortcut](config.md#shortcuts-hotkeys) or `gram trigger rewrite`. For alternative models, see [Local Provider](#local-provider) or [development builds](#development-builds-with-all-providers).

The tester runs [the local model](#local-provider) on your computer.
Choose **Download model** after Welcome or in Settings → Models → Local model. You can also accept a download offer in a text field.
On macOS, you can also choose **Download model** in **Help & Troubleshooting**.
[Instant spelling-only Fix](config.md#labs), Practice and Live spelling work without model files.
The tester contains no external clients, including clients for Ollama, llama.cpp endpoints and OpenCode on this computer.
It leaves saved keys alone and ignores provider key variables. Update checks and requested downloads still use the network.

## Preview and accept

Near the left edge, gram can hide the orb to fit the Rewrite card. The status
capsule stays clear of the Tone choices when the orb is hidden.

The card previews your selection or the field text, up to 4,000 UTF-8 bytes.
Click Concise, Friendly or Formal to switch Tone, even while the preview streams.
The Rewrite shortcut also cycles through the Tones. Each new request uses the
original text. Click Next page to continue, Accept on the last page, or Dismiss
to close the card. Only the tabs and buttons take clicks. The editor keeps focus.

All three Tones ask the model to fix spelling, grammar, punctuation and confused words such as `their` and `they’re`.
The prompt asks for the original language, facts, intent, sentence order, paragraph breaks and blank lines.
It calls out negatives, conditions and deadlines.

- Concise cuts filler and keeps the meaning of each clause.
- Friendly uses a warm, conversational voice and natural contractions.
- Formal uses clear professional language and spells out contractions.

Friendly and Formal aim for about the original length. No Tone asks for new greetings or sign-offs.
Read the preview before you accept. The model can still miss a mistake or change the meaning.

On macOS, some web editors show a blank line but report one line break.
For the first 32 single breaks between nonblank lines, gram uses
[character positions](macos-writes.md#multiline-rewrite-and-undo) to identify
blank lines. Local Rewrite keeps those blank lines in the preview and paste.
If positions are unavailable, gram keeps the breaks the editor reports.

The completed preview keeps the quote style of your passage. For example,
if you wrote `we’re`, a new `I've` becomes `I’ve`. When the passage mixes
styles, gram restores the marks it can match. The text you accept uses
the same style as the completed preview.

When the card shows key hints, press Tab to cycle the Tone or Shift+Enter
to turn the page. Press Enter to accept the completed preview on its last page.
Press Esc to dismiss the card. On macOS, use Return for Enter.
If gram cannot capture keys, the editor receives them and the controls still work.

Wait for the key hints before pressing Return. Without capture, Return goes to
the editor and can send a message. Use the buttons when the hints disappear.
On Linux and macOS, gram keeps a pending Tab across Tone changes and preview
completion. If capture stops, gram hides the hints and checks focus before
it tries again. You can still use the buttons during that retry. The retry
keeps the original preview deadline.
If gram is still checking focus when the last page appears, the first Enter
it captures afterward accepts the preview.
If gram cannot tell whether you pressed Enter before the last page appeared,
it leaves the draft unchanged. Wait for the key hints and press Enter again.
The request has 30 seconds to stream, then the preview gives you 60
seconds to decide. After that the keys go back to the app, even if the daemon hangs.

gram checks that the original field, text and selection still match before it
applies the Rewrite. For four seconds after a replacement, Ctrl+Z on Linux or
Cmd+Z on macOS restores the original if the capsule shows the undo key.
On macOS, the editor adapter can also apply a changed paragraph layout from an external Provider in [multiline web editors](macos-writes.md#web-editor-selections).
If the editor changes a straight quote to a smart quote as gram types,
gram uses the editor’s text for the remaining keys and Undo.
If the write stops partway through, gram shows “Rewrite stopped. Use the
editor’s Undo.” Check the draft before sending it. Only a complete Rewrite
gets one Undo from gram.
On Linux, you can accept several paragraphs together in Chromium and Electron
editors that expose [separate paragraph blocks](linux-writes.md#chromium-paragraphs).
The preview must keep the same line breaks and blank lines.
If gram says “Operation unavailable here”, try one paragraph at a time.

The first Rewrite ever uses Concise. Later ones start with the Tone you used
last. gram stores it for all apps in `$XDG_STATE_HOME/gram/last-tone` (or
`~/.local/state/gram/last-tone`). A new Tone starts from your original text.

If the Provider fails, the error capsule says why: unavailable, timed out,
authentication failed, rate-limited, or invalid output. gram never tries another
Provider. Provider output skips the Protected-text guard; you see all of it
before you accept it.

## Local Provider

`provider = "local"` is the default. Nothing is downloaded until you agree.

Use the arrow keys to choose a tier during setup or under Settings → Models → Local model.
Local Rewrite and Local AI Corrections share the selection. Choosing a tier saves the choice without starting a download.

| Tier | `[rewrite] local_model` | Model | Model download | Tradeoff |
| --- | --- | --- | ---: | --- |
| Fast (default) | `"fast"` | [Qwen3.5-0.8B](https://huggingface.co/unsloth/Qwen3.5-0.8B-GGUF/tree/6ab461498e2023f6e3c1baea90a8f0fe38ab64d0) | 532,517,120 bytes | Quickest replies and lowest memory use |
| Balanced | `"balanced"` | [Qwen3.5-2B](https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/tree/f6d5376be1edb4d416d56da11e5397a961aca8ae) | 1,280,835,840 bytes | A balance of speed and accuracy |
| Accurate | `"accurate"` | [Qwen3.5-4B](https://huggingface.co/unsloth/Qwen3.5-4B-GGUF/tree/e87f176479d0855a907a41277aca2f8ee7a09523) | 2,740,937,888 bytes | Favors accuracy, with the highest memory use and longest waits |

All three use Apache-2.0 Q4_K_M GGUF files from Unsloth on Hugging Face.
Changing tiers stops the previous server and cancels any unfinished download. Completed files stay on disk.
A tier change also invalidates pending launches and outstanding responses. Only the current download can publish files or progress.
If the selected model is missing, choose **Download model**. gram waits for that model and never uses a different tier as a fallback.
When setup shows Ready, choose Continue. Settings shows **Ready** for installed tiers and the total size of all models and the shared runtime.
**Delete all models** stops the server and removes all three catalog files and the shared runtime. It keeps your selection.
If gram cannot start a download or delete the files, Settings shows the error on the page where you tried the action.

**Mac setup.** **Choose your model** shows the size of the missing files, about 550 MB for Fast with the runtime.
Choose **Skip** to practice offline. The last step confirms your Fix shortcut and assistance choice.
If you start a download, you can finish setup while it runs. Use **Cancel** to stop it.
Help shows progress, offers a retry after failure and shows when the model is installed.
In development builds, setup leaves other selected providers alone.

**First Fix, Review or Rewrite with Local AI.** If the model is missing, the card shows the model name and
download size. Click **Download** or **Cancel**.
If the field supports key capture, press Enter to download or Esc to cancel.
The card accepts consent after it appears on screen. In a build with all providers,
you can choose another Provider in Settings → Models.

**Download.** `LocalAssets` in `crates/gram/src/provider/local/assets.rs` resolves runtime pins per target triple and the GGUF for `gram_core::LocalModelTier`.
The download includes the selected model and any missing runtime files. All tiers use the same llama.cpp b12867 runtime from GitHub.
Linux x86-64 uses the Vulkan archive (37,437,143 bytes).
Apple Silicon uses the [macOS arm64 archive](correction-assets.md#release-inputs) (16,968,447 bytes).
Targets without a pin offer no download. gram downloads files over HTTPS.
Each file is written to a temporary file and checked against its size and SHA-256
before it is moved into place, and the archive is unpacked only after its check. A mismatch shows
"Model download failed its SHA-256 check" and discards the file.

Downloads run in the daemon background so focusing another field or closing Settings only detaches
the view—progress continues in Settings, and triggering another local action reattaches directly
to the live progress card. To stop the transfer and remove temporary files,
click **Cancel** on the progress card or in Settings. If the progress card
shows the Esc hint, press Esc to cancel there. When a download finishes while the Rewrite card
is attached, gram runs the Rewrite you asked for without another key press. A file that is already
in place is kept, so a second try fetches only what is missing.
After a download for Fix or Review, press the shortcut again to check the current text.

On Linux, files live under `$XDG_DATA_HOME/gram/rewrite/` (default
`~/.local/share/gram/rewrite/`). On macOS, they live under
`~/Library/Application Support/gram/rewrite/`. Each keeps the model in
`models/<first 12 revision characters>/<model>-Q4_K_M.gguf` and the runtime in `runtime/llama-b12867-vulkan/` or
`runtime/llama-b12867-macos-arm64/` for its platform. The files stay across
gram upgrades and outside the app bundle.

**The server.** gram starts `llama-server` with thinking (`--reasoning off`) and its web interface disabled.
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

**Speculative decoding.** This [Labs experiment](config.md#labs) is off by default.
When enabled, gram adds `--spec-type ngram-simple --spec-ngram-simple-size-n 3 --spec-ngram-simple-size-m 16` to the [b12867 server command](https://github.com/ggml-org/llama.cpp/blob/b12867/common/arg.cpp#L4237-L4300).
The server looks for the last three tokens in earlier text and drafts the next 16 tokens from that match.
The model checks each draft. Corrections often repeat more of the input than Rewrites do, so they can gain more time.
See [Local server speculation](correction-benchmark.md#local-server-speculation) for the measurements.

Local Rewrite and Local AI Corrections share one server. If you change the setting, the server stops after active requests finish.
New requests wait for active requests to finish. The next launch uses the latest flags.

- **Startup.** By default, the daemon waits for a local request. To preload the selected tier, turn on **Settings → Labs → Warm up local model at startup**.
  gram loads it in the background at startup and when you enable the switch if local Rewrite or Corrections use it.
  Warm-up skips missing files. After a download you approved, gram can load the model with either setting.
- **Idle.** After 15 minutes without a local request, the server stops and frees its memory. The next
  local request starts it again (about 3 s). Change the time in Settings → Models, or with
  `idle_minutes` under `[rewrite]`; `0` keeps it loaded. Changing this timer wakes it without resetting the last use or loading the model. The same page shows whether the
  model is on disk and how large it is, and can delete it.
- **Crash.** If `llama-server` dies, the Rewrite in flight shows "Rewrite provider unavailable".
  The daemon keeps running, and the next Rewrite starts a new server.

**Local Rewrite.** gram sends each nonblank line in order on the same server.
It copies the original line breaks, blank lines, indentation and trailing whitespace into the preview.
Some rich editors put zero-width characters or object placeholders on blank lines.
gram copies these lines into the preview without asking the model to rewrite them.
It also keeps common bullet markers followed by a space (`-`, `+`, `*` and `•`).
If the model adds a line break, gram stops the Rewrite and reports invalid text.
The model sees a few editing examples and the current line. It cannot use context from other lines.
Many short lines can take longer. The 30-second limit still covers the whole passage.
Other Providers receive the whole passage once and rely on the model to keep its layout.

**Earlier timing for Fast (0.8B).** These measurements predate the line-by-line Rewrite prompt.
On the benchmark laptop (AMD Renoir iGPU, Vulkan, power-saver profile), warm, six
passages of 100 to 130 words, 30 runs: first text p95 0.57 s, done p95 3.3 s. The budget is 1.2 s
and 6 s. The same run on 6 CPU threads missed the first-text budget (p95 about 2 s).
`cargo test -p gram --test local_real -- --ignored --nocapture real_timing` repeats it (see the
file's header for the data folder).

## Development builds with all providers

Use `cargo build --locked -p gram --no-default-features` for the following settings.

With no `[rewrite]` settings, Rewrite uses the **local** Provider: Qwen3.5-0.8B on a
`llama-server` that gram runs on your machine. See [Local Provider](#local-provider). To use
another Provider, choose it as follows.

To compare Rewrite answers on synthetic passages, see the [offline evaluation guide](rewrite-evaluation.md).

Choose a provider in Settings → Models or edit [config.toml](config.md). In Settings → General, choose Bring your own AI to use it for Corrections.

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
took 3.4 s (`cargo run -p gram --no-default-features --example gram38_live -- opencode`).

### Provider keys

The daemon reads the settings at the start of each Rewrite request. A key
placed in the TOML file has no effect. Set the key in Settings → Models, or
with `GRAM_<PROVIDER>_API_KEY` in the daemon's environment. The environment
variable wins and Settings shows it as read-only. A key entered in Settings is
stored in the system keyring (Secret Service on Linux; login Keychain generic
password under service `io.github.v3rse.gram` on macOS). The page says "stored
in your system keyring". If that keyring has no password (detected for
gnome-keyring on Linux), the page says so in one line. If no keyring is
available, gram says so and stores the key in a file named `secrets` with mode `0600` next to
`config.toml` (`host::paths::secrets_path`). Keys are never written to a log.

For Providers that require a key, Rewrite, Fix, and Review ask you to unlock a
locked keyring and try again. If the keyring is unavailable and no file fallback
key exists, Rewrite reports that the keyring is unavailable.

Ollama and llama.cpp try the request without a key if key storage fails.
If the Provider rejects authentication and the keyring was locked, the capsule
asks you to unlock it and try again. Other Provider failures keep their usual
notices. A key supplied through the environment still takes precedence.

## Correction requests

For Fix, Review and Quiet hints, gram asks the model to make only necessary spelling, grammar and punctuation fixes.
The same request asks the model to check commonly confused words in context.
Examples include `their/they're`, `were/where`, `your/you're`, `its/it's` and `to/too`.
Local AI and the configured provider use the same instructions and the same small-edit and Protected text checks.
Instant spelling-only Fix, Rewrite, Practice and Live spelling skip this check.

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

If you change the Correction engine, provider, model or endpoint during an
Always-on check, gram drops that check and checks again after you next pause.
Settings and the tray menu name the new destination at once, without waiting for
the keyring. Text that already left stays sent. A Fix or Review that is running
finishes with the settings it started with.

[Diagnostic events](config.md#diagnostic-log) distinguish dispatch from cancellation.

### The local LLM checks one sentence at a time

The Local LLM tier sends one request for each sentence, in order. The first Correction
therefore does not wait for the rest of the text. The times are in
[Local LLM sentence by sentence](correction-benchmark.md#local-llm-sentence-by-sentence).

* **What is sent.** The Correction prompt, the two sentences before this one with their
  Corrections in place, and the sentence itself. Alone, a sentence can look right when it is not:
  `I buy some bread` after `I went to the market yesterday`. With one sentence of context the
  model still missed fixes that it made with the whole text. Context over 600 bytes is left out.
  When a line break separates two sentences, gram shows the model a blank line between them.
  Fast can miss capitals after a single line break. The editor keeps its original spacing and line breaks.
  Some web editors put a single invisible character (`U+FEFF` or `U+200B`) on an otherwise empty line.
  Between sentences, gram shows the model one blank line even when several of these lines alternate with ordinary blank lines.
  The editor keeps the entire gap. Inline marks and embedded objects stay in the request.
  gram uses only the Corrections inside the sentence it asked about.
* **Spelling clues.** When a likely typo accompanies a grammar conflict, gram can simplify
  the model's task in the same request. It can remove an extra plural ending before a
  singular verb, restore a missing final `g` on a verb, or offer the model both a possessive
  and a contraction before a final verb. A casual ending alone does not trigger this.
  When a verb in `-ing` precedes a clause such as `were they are staying`, gram can also suggest `where` to the model.
  For example, it sends `their/they're working where they are staying` for `their working were they are staying`.
  The answer must keep the verb and the start of the clause, such as `working where they are`. Later words can still change.
  The clues skip Dictionary words, names with capitals inside the sentence and explicit
  elisions such as `goin'`. If the model copies both choices, gram keeps the original word.
  It rejects a stray slash, a missing choice or a lower word count on these requests.
  The model's answer is always compared with what you wrote.
* **What a sentence is.** An abbreviation (`Dr.`, `e.g.`), an initial and the number of a list item
  do not end one. A line that the editor wrapped, a list without full stops, and Protected text
  that runs past a full stop stay in one piece. A greeting or sign-off goes with the sentence
  beside it. The rules are for English and are in
  `crates/gram-core/src/llm_correction/sentences.rs`.
* **Checks.** Every answer goes through the same guards as before, and the result is checked again
  in the whole text.
* **If a sentence fails.** The others still work, and the capsule adds "Only part of this field was
  checked". If the server is gone or too slow, the run stops there. A run has 30 seconds in all.
* **Cache.** gram keeps the model's answers, so it does not ask again about a sentence that did not
  change. A changed sentence is checked again, and so are the two after it, because their
  context changed. The cache is in memory only and holds at most 64 KiB of text. It is never written to
  disk or logged. Any settings change empties it, and so does quitting gram. An answer counts only
  for the same request text, context, engine, model, prompt and Dictionary.
  Fix can reuse an answer from Quiet hints without a new `inference` event. Switching model tiers clears those answers, even if you switch back.
  gram does not know when the screen locks, so a lock does not empty it.

**For Corrections with the Rewrite provider tier**, gram sends the whole text once and does not cache the answer.
One request for each sentence repeats the prompt and the context every time. That can cost
more and reach a rate limit sooner, and gram cannot know the terms of every Provider. This also
holds when the Provider is `local`, `ollama` or `llama_cpp`. To get the first Correction sooner
on your own machine, choose **Local AI** as the Correction engine.

### What LLM Corrections leave as written

Both AI engines share the [Protected text filter](review.md#selection-and-protected-text) with spelling. If a word split or merge shifts words
between adjacent edits, gram [keeps those edits together](review.md#steps-and-dependent-corrections).

A model often changes text that is already right. gram puts these changes back
before Fix, Review or Always-on sees them. A real fix in the same sentence still
applies. The rules apply to both Correction engines. They have no setting.

| Kept as written | Example | Still corrected |
| --- | --- | --- |
| Straight or curly apostrophes and quotation marks | `it’s` and `it's`, `“yes”` and `"yes"` | `i’ve` → `I’ve`, `dont` → `don't` |
| Common contractions that the model spells out | `they're working`, `I’ve been`, `don't` | `I know where they're.` → `I know where they are.` |
| US or British spelling, in both directions | `colour` and `color`, `organise` and `organize` | `humourous` → `humorous`, `surprize` → `surprise` |
| Singular or plural agreement after a collective noun, in both directions | `The team are ready` and `The team is ready` | `The team members is` → `are`, `Each team are` → `is` |
| A word repeated on purpose | `I know that that is true`, `very very good` | `the the` → `the`, `It is is` → `It is` |
| Lower case in chat | `lol that was fun`, `ok cool` | `i think we should go` → `I think we should go` |

* **Quote style** stays as written for marks that gram can match. Fix,
  Review and Rewrite match words and punctuation across spacing changes.
  For example, `Done.i’ve` can become `Done. I’ve` without changing the
  apostrophe. Gram compares characters within each change. If a change
  is too large to match, gram still checks the rest of the passage.
* **Line breaks** stay in place during Fix and Review. Gram rejects changes
  to CR, LF, NEL, line separators and paragraph separators. Local Rewrite copies those breaks. Other Rewrite Providers can
  still change the paragraph structure.
* **Spelling** uses a fixed list of word pairs and endings. A pair that is also a
  common mix-up, such as `check` and `cheque`, stays as written.
* **Collective nouns** come from a fixed list (`team`, `staff`, `family` and
  others). The noun must be the subject, so `The members of the team is` and
  `The man leading the team are` are still corrected. `its` and `their` stay too
  when they follow such a subject.

  The guard keeps `are` in `The man who saw the team are kind` even if the model
  proposes `is`. In this sentence, `the man` is the subject of `is`. The guard
  allows a new clause after `saw`, as in `I saw the team are ready`. The guard
  also leaves the error in `Are this team ready?`. The question rule treats
  `this` like `the`, so both questions match the rule that protects the valid
  British form `Are the team ready?`.

  Group names stay outside this guard. For example, a model can change
  `Arsenal are playing` to `Arsenal is playing`. Both group names and personal
  names use capitals. Protecting agreement based on capitals alone would also
  block fixes such as `Maya are watching` to `Maya is watching`.
* **Repeats** come from a fixed list (`that`, `had`, `very`, `really` and others).
  Any other doubled word counts as a typing slip. gram therefore also keeps an
  accidental `that that`.
* **Chat casing** covers a line that has no capital letters and at least one
  informal word, such as `lol`, `ok` or `btw`. The whole line keeps its lower
  case, including `i`. In any other line, only the informal word itself keeps its
  lower case.

The rules are in `crates/gram-core/src/llm_correction/writer_forms.rs`.
