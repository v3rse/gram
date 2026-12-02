# gram

A desktop app that replaces Grammarly. It helps you improve what you type in any text field without getting in your way. Bring your own AI subscription, or download a model and run it locally. Visual style follows the Hex STT aesthetic.

## Agent skills

### Issue tracker

Issues live in Linear (team `GRAM`), reached through T3 Code's issue tools. See `docs/agents/issue-tracker.md`.

### Triage labels

Default vocabulary: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`, applied as Linear labels. See `docs/agents/triage-labels.md`.

### Implementing

Before building anything, read `docs/agents/implementing.md`: which model does each job through T3 Code's delegation, what to do when a provider runs out of quota, and the rules for using the live desktop.

### Domain docs

Single-context: one `GLOSSARY.md` + `docs/adr/` at the repo root. See `docs/agents/domain.md`.
