#!/usr/bin/env bash
# Prints `code=true` unless every file changed since BASE is docs only.
# Used by CI to skip the build jobs for docs-only changes. When in doubt
# (no base, unknown base), it prints `code=true` so the build jobs run.
#
# Docs only means: docs/, the top-level *.md files, the issue templates
# and the PR template. Markdown under crates/ is test input, so it counts
# as code. Renames list both paths, so moving code into docs/ still counts
# as a code change.
set -euo pipefail

base="${1:-}"
if [[ -z "$base" || "$base" =~ ^0+$ ]] || ! git cat-file -e "$base^{commit}" 2>/dev/null; then
  echo "ci-changes: no usable base; running every job" >&2
  echo "code=true"
  exit 0
fi

if ! files=$(git diff --name-only --no-renames "$base" HEAD); then
  echo "ci-changes: git diff failed; running every job" >&2
  echo "code=true"
  exit 0
fi

code=false
while IFS= read -r file; do
  [[ -z "$file" ]] && continue
  case "$file" in
    docs/*|.github/ISSUE_TEMPLATE/*|.github/pull_request_template.md) ;;
    */*) code=true ;;
    *.md) ;;
    *) code=true ;;
  esac
  if [[ "$code" == true ]]; then
    echo "ci-changes: $file needs the build jobs" >&2
    break
  fi
done <<< "$files"

echo "code=$code"
