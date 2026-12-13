# Optional diff-guarded LLM tiers for Corrections

- Status: accepted (2026-12-04)
- Ticket: GRAM-65 "Add Correction model tier picker: fast local tagger vs accurate LLM"
- Amends: [ADR 0002](0002-guarded-taggers-for-corrections.md)

## Decision

The default Correction pass stays unchanged from ADR 0002: **Fast** (Proofbird GECToR + Harper spell check), offline, sub-second, with zero LLM involvement.

Users who prefer higher grammar and spelling recall over latency may now opt into two additional tiers via `Settings → General → Correction engine` (stored in `[corrections] engine` in `config.toml`):

1. **`fast`** (default): Proofbird GECToR + Harper spell check.
2. **`local_llm`**: gram's local `Qwen3.5-0.8B` (`llama-server`) with greedy decoding (`temperature: 0.0`), offline.
3. **`provider`**: whichever Provider is configured on `Settings → Rewrite` (remote API or local OpenAI-compatible server).

Both LLM tiers (`local_llm` and `provider`) cap input at 4,000 UTF-8 bytes per request (matching Rewrite).

Every LLM-backed Correction runs through `diff_llm_corrections` in `gram-core` before any edit reaches Review or Apply-and-undo:

- **Minimal diff:** token-level Myers diff converts the copy-edited passage into fine-grained, whole-word `Correction` spans.
- **Protection & syntax guard:** every edit is checked against `ProtectedText` (URLs, emails, code, Markdown, numbers, proper names, and user Dictionary entries) and checked across its surrounding whitespace-delimited token span so an LLM cannot introduce digits, URLs/domains/emails (even from fragments like `evil` → `evil.com` or `bob at acme.com` → `bob@acme.com`), or Markdown/table/wrapper syntax. Sentence-initial TitleCase edits are allowed only for an explicit unambiguous typo/contraction table, never on names or one-word signature lines.
- **Writer's own forms (#112):** US/British spelling, agreement with a collective noun, deliberate repeats and chat casing stay as written. These changes are put back in the model's answer before the final diff, so a real fix next to one still applies. [Correction requests](../rewrite.md#what-llm-corrections-leave-as-written) lists the rules and limits.
- **Negation and intent guard (#173):** Shared with `CorrectionPipeline` (Fast) via `negation.rs`. Any edit that adds, removes, or swaps `not`, `n't` contractions (with straight/curly or missing apostrophe), `cannot`, `never`, `no`, `nor`, `neither`, `none`, `nothing`, `nobody`, `without`, or `hardly`—including edits that resolve double negatives (`don't have no` → `don't have any`)—is dropped while safe edits elsewhere in the sentence still apply. See [Negation and intent guard](../rewrite.md#negation-and-intent-guard) for covered flows and limits.
- **Line-break preservation:** hunks that add, remove, or collapse newlines, or reflow words across a line break, are dropped.
- **Drift & wrapper rejection:** empty output, stray `<passage>`/code-fence wrappers, added outer quotes (`"…"`, `'…'`, `«…»`), meta-preambles, common boundary notes/labels (outer insertions, parentheticals, or delimited trailing notes), Q&A answers, refusals, and wholesale rewrites return `CorrectionError::InvalidOutput` so nothing is applied silently. Multi-word rephrasing runs (> 5 words) are dropped unless high character similarity confirms dense typos.

## Why

- **Testers hit the tagger's recall ceiling.** ADR 0002 predicted a ~60% catch rate on real writing. Users running gram on sentences with combined agreement, compound, and spelling errors (or already paying for a fast cloud LLM or running local `Qwen3.5-0.8B`) asked to trade latency for accuracy without switching to Rewrite (which rephrases style).
- **Opt-in keeps ADR 0002's defaults intact.** Out of the box, gram remains offline, fast (~60–250 ms), and never sends text anywhere on Fix or Always-on.
- **Diff + protection guards close the Apply-and-undo trust gap.** Rather than replacing the field with raw LLM output, `diff_llm_corrections` enforces the same protection boundaries as the tagger pipeline and rejects conversational/chatty drift.
- **Explicit disclosure for Always-on.** When `provider` is paired with a remote Rewrite provider, Settings discloses on both `General` and `Always-on` that text is sent to that provider on pauses when Always-on is enabled.

## Consequences

- `fast` stays the default and remains the required baseline for gram's own clean-data tagger before public release.
- `local_llm` reuses the existing local `llama-server` and `Qwen3.5-0.8B` weights without downloading a second model, and warms up at login when chosen.
- `provider` avoids forcing `temperature: 0.0` on remote OpenAI/Google/OpenRouter endpoints so reasoning models that reject `temperature: 0` remain compatible, while local `llama-server`/`Ollama`/`llama.cpp` endpoints decode greedily.
