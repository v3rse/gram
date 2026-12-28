# Default to Local AI for Corrections

This decision supersedes the default engine and picker in [ADR 0002](0002-guarded-taggers-for-corrections.md) and [ADR 0005](0005-optional-diff-guarded-llm-corrections.md). The diff and Protected text checks still apply. [ADR 0012](0012-remove-proofbird.md) removes the remaining Proofbird runtime and installer.

## Decision

Fix, Review and Quiet hints use Local AI by default. Local Rewrite shares the selected Qwen3.5 tier and runtime. Existing profiles with `engine = "fast"` load as `local_llm`. The independent `local_model = "fast"` setting still selects Qwen3.5-0.8B.

## Why

One model choice covers local Corrections and Rewrite. Users can trade speed and memory for accuracy without configuring two engines. A legacy engine setting must never opt a writer into a remote service.

## Consequences

The model requires a separate download. Setup saves the tier and waits for explicit consent. Users can skip the download and try Practice offline. Practice and Live spelling use the in-memory spelling engine. Try it uses the same engine.

If files are missing, an explicit local action offers the download again. Fix and Review require a fresh trigger after installation so a delayed download cannot cause an unexpected edit. Quiet hints never start a download. Development builds also offer **Bring your own AI** for Corrections.
