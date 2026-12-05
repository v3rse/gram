#!/usr/bin/env bash
# Checks that a change is safe to publish in this public repository.
#
# Usage: scripts/check-public-hygiene.sh [<base-ref>]
#
# It checks three things:
#   1. gitleaks finds no secrets in the commits after <base-ref> (or in all
#      history when no base is given) and in the working tree.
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
  gitleaks dir --no-banner --redact . || fail "gitleaks found a secret in the working tree"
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
