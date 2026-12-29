# gram

A desktop app that replaces Grammarly. It helps you improve what you type in any text field without getting in your way. Bring your own AI subscription, or download a model and run it locally. Settings and Writing pop-ups share gram’s orb, accent colors and compact controls.

## Agent skills

### Issue tracker

Issues live in GitHub Issues on `v3rse/gram`, grouped by milestone (`MVP`, `macOS`, `v1.0`). See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`, applied as GitHub labels. See `docs/agents/triage-labels.md`.

### Implementing

For every task, follow the [contributor entry points](docs/onboarding.md#1-read-first-5-minutes), including isolated testing and desktop safety. Use its task map to find the relevant build, platform, architecture and decision guides.

If `AGENTS.local.md` exists next to this file, read it too. It holds a maintainer's local workflow notes and is never committed.

### Optional reference

[Human contributor handbook](docs/human-onboarding/README.md) · [Field guide](docs/human-onboarding/04-where-the-bodies-are-buried.md)

Agents, skip the handbook at startup and open only the relevant section when you need a playbook or a trap lookup.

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

Single-context: one `GLOSSARY.md` + `docs/adr/` at the repo root. See `docs/agents/domain.md`.

### Documentation maintenance (required)

Documentation must not drift from the code. Whenever your change modifies user-facing behavior, architecture, developer workflows, or operational invariants, **update the matching docs in the same PR** before marking the work ready for review:

| What changed | Docs you must update |
| --- | --- |
| Workspace crates, seams, runtime paths, or core flows | `docs/architecture.md` and `README.md` |
| CLI subcommands, default hotkeys, installation, or platform support | `README.md` and `docs/onboarding.md` |
| Prerequisites, build/lint/test commands, scripts, or dev gotchas | `docs/onboarding.md` (and `README.md` if in Quick Start / Commands) |
| `config.toml` keys, Rewrite providers, Review rules, AT-SPI/Chromium writes, fcitx5 D-Bus protocol, assets, or updates | The matching guide in `docs/` (`config.md`, `rewrite.md`, `review.md`, `linux-writes.md`, `chromium-electron.md`, `addon-dbus.md`, `correction-assets.md`, `updates.md`) |
| New or renamed domain concepts | `GLOSSARY.md` |
| Significant, hard-to-reverse technical decisions (or superseding an old one) | Add a new numbered ADR in `docs/adr/` (`NNNN-short-title.md`) and link it in `README.md` and `docs/architecture.md` |
| Agent workflow, git rules, or desktop rules | `AGENTS.md`, `docs/agents/*.md`, and `docs/onboarding.md` |

Reviewers must treat missing doc updates for the changes above as review findings, not optional follow-ups.
