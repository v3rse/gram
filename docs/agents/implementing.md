# Implementing gram

Rules for building gram from the spec and its tickets. Read this before running `/implement-spec` or `/implement`. They add to those skills; where they differ, follow this file.

## Orchestration in T3 Code

Run every subagent through T3 Code's `delegate_task`, never a background native agent. Call `orchestrator_capabilities` once at the start, and again after any provider error, to confirm the models below still exist.

| Role | First choice | Notes |
|---|---|---|
| Explorer (optional) | `opencode` `deepseek-v4-flash` | Notes go outside the repo, in a folder every subagent can read |
| Implementer, one per ticket | `codex` `gpt-6.2-sol`, `reasoningEffort: high`, `isolation: worktree` | Escalate a ticket that fails twice to `gpt-6.2-astra` |
| Ticket reviewer | `claudeAgent` `claude-sonnet-5-5`, `effort: high` | Reviews each ticket's diff before it merges (see below) |
| Merger | `claudeAgent` `claude-haiku-5-5` | Merges a reviewed ticket branch into the integration branch |
| Final code review | `claudeAgent` `claude-sonnet-5-5`, `effort: high`, with `/code-review` | Escalate to `claude-opus-5-5` for a large or risky diff |
| Fixer | `codex` `gpt-6.2-sol`, `reasoningEffort: high` | Fixes all final-review findings in one run |

The reviewer is always from a different model family than the implementer.

**Review every ticket, not only the end.** After an implementer reports done, a ticket reviewer checks its diff against the ticket and the spec. Findings go back to a new implementer run for that ticket. Cap this at two rounds; then stop that ticket, comment on it, and leave it for the user. The final `/code-review` over the integration branch still runs.

**Communicate by pointers.** Give each subagent the ticket key, the spec (GRAM-23), the relevant ADRs and the integration branch name. Don't paste their contents.

## Usage limits

When a run fails because a provider is out of quota or rate-limited:

1. Retry the same ticket on the next provider in its chain:
   * Implementer and fixer: `codex` → `claudeAgent` `claude-sonnet-5-5` → `opencode` Go models (`opencode-go/deepseek-v4-pro`, `opencode-go/glm-5.4`).
   * Reviewer, explorer and merger: `claudeAgent` → `opencode` `opencode-go/deepseek-v4-pro` or `opencode-go/glm-5.4` → `codex`.
2. Keep the reviewer in a different family from that ticket's implementer. If a Claude model implemented the ticket, review it with `codex` or an OpenCode Go model.
3. Never use `cursor` (Grok Build) or Grok models, even as a fallback. `muse` stays out of the chains while its billing is broken. OpenCode Go's limit is account-wide, so don't run more than two OpenCode jobs at once.
4. A run that dies at a quota limit may be resumed by T3 on its own after the reset. Before starting a replacement on another provider, cancel the dead run with `task_cancel`, so one check doesn't produce two verdicts.
5. If every provider in a chain is out, stop starting new work. Let running subagents finish, post a status comment on the spec (GRAM-23) listing done, in-flight and waiting tickets, and schedule a resume with `schedule_task` a few hours later.
6. Never fall back to a model the user hasn't listed, and never lower reasoning effort to save quota.

## The desktop

Tests may use the live Omarchy desktop when a ticket needs it. The user is not watching, so these rules hold without exception:

* **One agent on the desktop at a time.** Hold the lock for the whole live run: `flock /run/user/$UID/gram-desktop.lock <command>`.
* **Work on a fresh, empty workspace** and only in windows you launched (fixture apps, throwaway browser profiles with `--password-store=basic`). Close them and return to the original workspace afterwards.
* **Don't observe the user.** Never screenshot, read, query over AT-SPI, or send input to a window you didn't launch. `grim` captures only your own workspace. Never send keys (`hl.dsp.send_shortcut`, `wtype`) without an explicit `window = "address:…"` that belongs to your fixture.
* **Don't change the user's setup.** No edits to dotfiles or `~/.config/hypr`, no display-scale or monitor changes, no restarting or replacing `omarchy-fcitx5.service`, no restarting the user's apps. Load gram's fcitx5 add-on only in a private nested session, as the spikes do.
* If something asks for a password or keyring unlock, stop that step and note it on the ticket.
* Leave tickets labelled `ready-for-human` (such as the live acceptance run) for the user.

Hyprland on this machine uses Lua config: dispatch with `hyprctl dispatch 'hl.dsp.focus({ window = "address:0x…" })'`.

## Git

* One integration branch for the spec. Implementers work in their own worktrees and branches.
* Never push to `main`, never merge into `main`, never force-push. The user merges the integration branch.
* Push the integration branch and open a draft PR after the first merge, so progress is visible.
