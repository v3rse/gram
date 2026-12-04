# gram

A desktop app that replaces Grammarly. It helps you improve what you type in any text field without getting in your way. Bring your own AI subscription, or download a model and run it locally. Visual style follows the Hex STT aesthetic.

## Agent skills

### Issue tracker

Issues live in Linear (team `GRAM`), reached through T3 Code's issue tools. See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`, applied as Linear labels. See `docs/agents/triage-labels.md`.

### Implementing

Before building anything, read [`docs/onboarding.md`](docs/onboarding.md), [`docs/architecture.md`](docs/architecture.md), and [`docs/agents/implementing.md`](docs/agents/implementing.md): prerequisites, isolated testing, architecture seams, which model does each job through T3 Code's delegation, what to do when a provider runs out of quota, and the rules for using the live desktop.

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
| Agent workflow, delegation, or desktop rules | `AGENTS.md` and `docs/agents/*.md` |

Reviewers must treat missing doc updates for the changes above as review findings, not optional follow-ups.
