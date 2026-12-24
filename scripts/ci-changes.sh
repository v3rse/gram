#!/usr/bin/env bash
# Docs alone skip the builds. Site changes keep the Linux checks and can
# skip the Mac build. Unknown changes run all applicable checks.
set -euo pipefail

run_everything() {
  printf 'ci-changes: %s; running every applicable job\n' "$1" >&2
  printf 'code=true\nmacos=true\nsite=true\n'
  exit 0
}

base="${1:-}"
if [[ ! "$base" =~ ^[0-9a-f]{40}$ ]] || ! git merge-base --is-ancestor "$base" HEAD 2>/dev/null; then
  run_everything 'no usable ancestor'
fi

files=$(mktemp)
trap 'rm -f "$files"' EXIT
# List both paths of moves, even when Git would not detect a rename.
if ! git diff --name-status -z --no-renames --no-ext-diff "$base" HEAD -- > "$files"; then
  run_everything 'git diff failed'
fi

code=false
macos=false
site=false
added=false
deleted=false
while IFS= read -r -d '' status; do
  IFS= read -r -d '' file || run_everything 'incomplete git diff'
  case "$status" in
    A) added=true ;;
    D) deleted=true ;;
    M) ;;
    *) run_everything 'unexpected change type' ;;
  esac
  case "$file" in
    docs/*|.github/ISSUE_TEMPLATE/*|.github/pull_request_template.md) ;;
    site/*) code=true; site=true ;;
    */*) code=true; macos=true ;;
    *.md) ;;
    *) code=true; macos=true ;;
  esac
done < "$files"

# A site diff with both additions and deletions can contain a move.
if [[ "$site" == true && "$added" == true && "$deleted" == true ]]; then
  macos=true
fi

printf 'code=%s\nmacos=%s\nsite=%s\n' "$code" "$macos" "$site"
