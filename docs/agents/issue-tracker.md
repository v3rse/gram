# Issue tracker: GitHub Issues

Issues for this repo live in GitHub Issues on `v3rse/gram`. Use the `gh` CLI, or your tool's GitHub issue tools if it has them.

## Milestones

- **MVP**: the Linux / Wayland tester release.
- **macOS**: the macOS tester release. Issue #2 holds the plan and its sub-issues.
- **v1.0**: the public launch, with broader desktop support. Issue #22 is the release gate.

Put every issue in a milestone, unless it is only an idea. Label ideas `idea`.

## Conventions

- **Create an issue**: `gh issue create --title … --body-file … --label … --milestone …`. Triage label names come from `triage-labels.md`.
- **Read an issue**: `gh issue view <n> --comments`.
- **List issues**: `gh issue list --milestone MVP --state open`.
- **Sub-issue of a parent**: put `Part of #<n>` as the first line of the child body, and add the child to the parent's task list.
- **Blocking**: put `Blocked by: #<n>, #<n>` near the top of the child body. An issue is unblocked when every listed blocker is closed.
- **Comment**: `gh issue comment <n> --body-file …`.
- **Edit a body**: `gh issue edit <n> --body-file …`.
- **Close**: a merged PR that says `Closes #<n>` closes the issue. To close without a PR, comment the reason, then `gh issue close <n>` (add `--reason "not planned"` for won't-do).

Break a large issue into sub-issues before coding, so each PR stays small.

## Pull requests

One issue, one short-lived branch, one small PR to `main`. The PR body says `Closes #<n>`. Don't collect several issues on a long-lived integration branch.

**PRs as a request surface: no.** _(Set to `yes` if this repo treats external PRs as feature requests; `/triage` reads this flag.)_

## When a skill says "publish to the issue tracker"

Create a GitHub issue with `gh issue create`, in the right milestone.

## When a skill says "fetch the relevant ticket"

Read it with `gh issue view <n> --comments`.

## Wayfinding operations

Used by `/wayfinder`. The **map** is a single issue with **child** issues as tickets.

- **Map**: a single issue labelled `wayfinder:map`. Its body holds the Notes / Decisions-so-far / Fog sections.
- **Child ticket**: an issue with `Part of #<map>` as the first body line, labelled `wayfinder:<type>` (`research`/`prototype`/`grilling`/`task`). Add it to the map's task list in order.
- **Blocking**: see **Blocking** under Conventions.
- **Frontier query**: read the map's task list. Pick the first open child that has no assignee and no open blocker.
- **Claim**: assign yourself (`gh issue edit <n> --add-assignee @me`). This is the session's first write.
- **Resolve**: comment the answer, close the child, then comment a short pointer (gist + issue number) on the map under the heading "Decision".
