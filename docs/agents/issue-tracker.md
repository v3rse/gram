# Issue tracker: Linear

Issues and specs for this repo live in Linear, team `GRAM`. Agents reach Linear through T3 Code's issue tools (the T3 project is linked to Linear), not a CLI or a separate Linear MCP. These tools cannot edit an issue body, set a parent, or add native blocking links, so this file uses body lines and comments for those.

## Conventions

- **Create an issue**: `create_issue` (title, body, labels, assignees). Triage label names come from `triage-labels.md`. Then `link_issue` it to the thread.
- **Read an issue**: `read_issue` with the key (`GRAM-12`) or URL. It returns body, state, labels, assignees, comments and the valid states.
- **List issues**: `list_issues` with `query` and `state` (`open`, `closed`, `all`).
- **Sub-issue of a parent**: put `Part of GRAM-<n>` as the first line of the child body, and comment the child's key on the parent. You can convert it to a native Linear sub-issue in the Linear UI later.
- **Blocking**: put `Blocked by: GRAM-<n>, GRAM-<n>` near the top of the child body. A ticket is unblocked when every listed blocker is in a completed or cancelled state.
- **Comment**: `comment_on_issue`.
- **Change state**: `set_issue_state`. Use a state name that `read_issue` lists.
- **Close**: post the explanation with `comment_on_issue`, then `set_issue_state` to the team's completed state (`Done`), or `Canceled` for won't-do.
- **Edit a body**: not possible with these tools. Add a comment that states the change instead.

File issues only into team `GRAM`.

## Pull requests as a triage surface

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs as feature requests; `/triage` reads this flag.)_

## When a skill says "publish to the issue tracker"

Create a Linear issue in team `GRAM` with `create_issue`, then `link_issue` it.

## When a skill says "fetch the relevant ticket"

Read it with `read_issue`, as above.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a single issue with **child** issues as tickets.

- **Map**: a single issue labelled `wayfinder:map`. Its body holds the Notes / Decisions-so-far / Fog sections.
- **Child ticket**: an issue with `Part of GRAM-<map>` as the first body line, labelled `wayfinder:<type>` (`research`/`prototype`/`grilling`/`task`). Comment the child's key on the map so the map lists its children in order.
- **Blocking**: see **Blocking** under Conventions.
- **Frontier query**: read the map and its comments to get the children in map order. Pick the first child that is not started, not claimed, and has no open blocker.
- **Claim**: `set_issue_state` to `In Progress`. This is the session's first write.
- **Resolve**: `comment_on_issue` with the answer, then `set_issue_state` to `Done`, then comment a context pointer (gist + key) on the map under the heading "Decision". Comments on the map hold the Decisions-so-far after the body is created.
