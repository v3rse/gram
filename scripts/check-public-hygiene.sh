#!/usr/bin/env bash
# Checks that a change is safe to publish in this public repository.
#
# Usage: scripts/check-public-hygiene.sh [<base-ref>]
#
# It checks three things:
#   1. gitleaks finds no secrets in the commits after <base-ref> (or in all
#      history when no base is given), in the staged changes, and in the
#      working-tree copies of tracked files and of untracked files that git
#      does not ignore. Ignored build output such as target/ is not scanned.
#   2. No tracked file holds a real home path. Test fixtures may use the
#      placeholder users listed in ALLOWED_HOME_USERS.
#   3. No commit after <base-ref> carries an AI attribution trailer or a
#      "Generated with" line.
#
# It needs gitleaks on PATH (https://github.com/gitleaks/gitleaks).
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

base="${1:-}"
if [[ -n "$base" ]] && git rev-parse --verify --quiet "$base^{commit}" >/dev/null; then
  range="$base..HEAD"
else
  range="HEAD"
fi

status=0
fail() {
  echo "hygiene: $*" >&2
  status=1
}

# 1. Secrets.
if ! command -v gitleaks >/dev/null; then
  fail "gitleaks is not installed; see https://github.com/gitleaks/gitleaks"
else
  gitleaks git --no-banner --redact --log-opts="$range" . || fail "gitleaks found a secret in $range"
  gitleaks git --no-banner --redact --staged . || fail "gitleaks found a secret in the staged changes"

  # gitleaks dir does not honour .gitignore, so copy only the files git would
  # publish (tracked, staged or untracked but not ignored) and scan the copy.
  scan_dir=$(mktemp -d)
  trap 'rm -rf "$scan_dir"' EXIT
  while IFS= read -r -d '' path; do
    # Regular files and symlinks only. A directory here is a submodule or a
    # nested repository; copying it would pull in its ignored files and .git.
    if [[ -f "$path" || -L "$path" ]]; then
      printf '%s\0' "$path"
    fi
  done < <(git ls-files -z --cached --others --exclude-standard) |
    tar --null -T - -cf - | tar -xf - -C "$scan_dir"
  # Scan from inside the copy so that paths stay repo-relative and gitleaks
  # loads the copied .gitleaks.toml and .gitleaksignore, as the git scans do.
  (cd "$scan_dir" && gitleaks dir --no-banner --redact .) ||
    fail "gitleaks found a secret in the working tree"
fi

# 2. Home paths. Placeholder users in tests are allowed.
ALLOWED_HOME_USERS='user|u|ada|bea|my|runner|example|you|name'
if hits=$(git grep -nIE '/(home|Users)/[A-Za-z0-9._-]+' -- . ':!scripts/check-public-hygiene.sh' |
  grep -vE "/(home|Users)/($ALLOWED_HOME_USERS)([^A-Za-z0-9._-]|$)"); then
  echo "$hits" >&2
  fail "tracked files hold a real home path; use \$HOME, ~ or a placeholder user"
fi

# 3. AI attribution in commit messages.
pattern='^(co-authored-by:.*(claude|anthropic|openai|codex|copilot|cursor|gemini|noreply@anthropic)|.*generated with .*(claude|codex|copilot|cursor|ai))'
while read -r sha; do
  if git show -s --format=%B "$sha" | grep -qiE "$pattern"; then
    fail "commit $(git show -s --format='%h %s' "$sha") carries an AI attribution line"
  fi
done < <(git rev-list --no-merges "$range")

if [[ $status -eq 0 ]]; then
  echo "hygiene: ok ($range)"
fi
exit $status
