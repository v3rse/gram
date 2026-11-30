# Issue tracker: Linear

Issues and specs for this repo live in Linear, team `GRAM`. Agents reach Linear through T3 Code's issue tools (the T3 project is linked to Linear), not a CLI or a separate Linear MCP.

## Tools

- Create: `create_issue` (title, body, labels; triage labels come from `triage-labels.md`)
- Read: `read_issue` (by key such as `GRAM-12`, or by URL)
- Comment: `comment_on_issue`
- Change state: `set_issue_state` (`read_issue` lists the valid states)
- Link every issue you work on or file to the thread with `link_issue`

## Conventions

- One issue per ticket; never a single combined tickets issue.
- A feature spec is a parent issue; implementation tickets are its sub-issues, referenced by key in the spec body.
- Conversation history goes in issue comments, not edits to the body.

## When a skill says "publish to the issue tracker"

Create a Linear issue in team `GRAM` with `create_issue`, then `link_issue` it.

## When a skill says "fetch the relevant ticket"

Call `read_issue` with the key or URL the user gives.

## PRs as a request surface

Off.
