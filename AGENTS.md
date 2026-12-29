# gram

gram helps people correct or rewrite text in a desktop app. The tester uses Local AI. Development builds also support external providers. Settings and writing pop-ups share the orb, accent colors and compact controls.

## Agent skills

### Issue tracker

Use [GitHub Issues](https://github.com/v3rse/gram/issues) and the [milestone and issue conventions](docs/agents/issue-tracker.md).

### Triage labels

Use the [GitHub triage labels](docs/agents/triage-labels.md).

### Implementing

For every task, follow the [contributor entry points](docs/onboarding.md#1-read-first-5-minutes), including isolated testing and desktop safety. Use its task map to find the relevant build, platform, architecture and decision guides.

If `AGENTS.local.md` exists next to this file, read it too. It holds a maintainer's local workflow notes and is never committed.

### Optional reference

[Human contributor handbook](docs/human-onboarding/README.md) · [Field guide](docs/human-onboarding/04-where-the-bodies-are-buried.md)

Agents, skip the handbook and its diagrams at startup and open only the relevant section when you need a playbook or a trap lookup.

### Git and pull requests

- One issue, one short-lived branch, one small PR to `main`. The PR body says `Closes #N`.
- Never push to `main` and never force-push a shared branch. CI must be green before merge.
- Agent-written PRs open as drafts, without auto-merge. A reviewer from a different model family than the author, or the maintainer, reviews each one. Once a review approves the latest commit: post one comment on the PR that sums up the review (reviewer, rounds, verdict, blocking findings and their fixes, deferred items), mark the PR ready, and turn on auto-merge; CI then decides the merge. Before you push to a PR that has auto-merge on, turn auto-merge off (`gh pr merge --disable-auto`) and get the new commit reviewed. If the review rounds run out with a fix nobody reviewed, keep the PR a draft and unmerged; the maintainer decides.
- Commits and PR titles carry no AI attribution: no `Co-Authored-By` trailers for agents and no "Generated with" lines. A squash merge takes its message from the PR title and the commit messages, never the PR description.
- Every PR description ends with a **Who did the work** section. Name each role that happened (written, reviewed, fixed, proof, merged), the model, and the tool that ran it. Say so when a person did a step. Name only models and tools, never quotas, fallbacks or machine details. See `.github/pull_request_template.md`.

### Building in public

This repository is public. Before you commit, check that the change holds nothing private:

- No secrets, tokens, or personal email addresses. Use the GitHub `noreply` address.
- No absolute home paths (`/home/<name>/…`) in code, tests, or docs. Use `$HOME`, `~`, or a placeholder user.
- No personal tool files or private planning notes. Local agent files (`AGENTS.local.md`, `CLAUDE.local.md`, `.claude/`, `.agents/`) are git-ignored; keep them that way.

Run `scripts/check-public-hygiene.sh` before you push. CI runs it on every PR.

### Domain docs

Follow the [glossary and decision rules](docs/agents/domain.md).

### Documentation maintenance (required)

Documentation must not drift from the code. Whenever your change modifies user-facing behavior, architecture, developer workflows, or operational invariants, **update the matching docs in the same PR** before marking the work ready for review:

| What changed | Docs you must update |
| --- | --- |
| Workspace crates, platform boundaries, runtime paths or core flows | [Architecture](docs/architecture.md) |
| CLI commands, default shortcuts or guide navigation | [Documentation hub](docs/README.md) and the affected guide |
| Installation, platform support or first-run commands | [Quick Start](README.md#quick-start) and the affected setup guide |
| Prerequisites, scripts, CI, tests or developer pitfalls | [Developer onboarding](docs/onboarding.md) and any affected Quick Start steps |
| Window, placement, input regions or tray lifecycle | [Shell](docs/shell.md) |
| Settings, keys or defaults | [Configuration](docs/config.md) and [timing inventory](docs/defaults-inventory.md) for tunable limits |
| Correction rules, providers or models | [Fix and Review](docs/review.md), [Rewrite](docs/rewrite.md), [Correction benchmarks](docs/correction-benchmark.md) or [Rewrite evaluation](docs/rewrite-evaluation.md), as applicable |
| Text access or key capture | The affected guide for [Linux](docs/linux-writes.md), [macOS](docs/macos-writes.md), [Chromium and Electron](docs/chromium-electron.md) or [fcitx5 D-Bus](docs/addon-dbus.md) |
| Packaging, releases or live acceptance | [Assets](docs/correction-assets.md), [updates](docs/updates.md) or the relevant [Linux](docs/acceptance-checklist.md) or [Mac](docs/macos-acceptance.md) checklist |
| New or renamed domain concepts | [Glossary](GLOSSARY.md) |
| Significant decisions that are hard to reverse | Add a numbered record in [docs/adr/](docs/adr/) and link it in the [decision index](docs/architecture.md#architectural-decisions-adrs). Keep earlier records intact. |
| Agent workflow, git rules or desktop rules | Update this file, the relevant [agent guide](docs/agents/) and [developer onboarding](docs/onboarding.md). |

Reviewers must treat missing doc updates for the changes above as review findings, not optional follow-ups.
