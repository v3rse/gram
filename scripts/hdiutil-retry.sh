#!/usr/bin/env bash
# Run `hdiutil` and retry only "Resource busy", which macOS CI runners report now and then
# while another process still holds the disk image. Any other error fails at once.
#
# Usage: scripts/hdiutil-retry.sh <verb> [arguments...]
set -uo pipefail

retries=3
wait_seconds=5

[ $# -ge 1 ] || {
    printf 'usage: hdiutil-retry.sh <verb> [arguments...]\n' >&2
    exit 2
}

errors=$(mktemp) || exit 1
trap 'rm -f "$errors"' EXIT

# GitHub Actions shows these lines as warnings on the run.
prefix=
[ "${GITHUB_ACTIONS:-}" != true ] || prefix='::warning::'

attempt=0
while :; do
    status=0
    hdiutil "$@" 2>"$errors" || status=$?
    cat "$errors" >&2
    [ "$status" -ne 0 ] || exit 0
    grep -qx "hdiutil: $1 failed - Resource busy" "$errors" || exit "$status"
    if [ "$attempt" -ge "$retries" ]; then
        printf 'hdiutil-retry: %s is still busy after %d retries; giving up.\n' "$1" "$retries" >&2
        exit "$status"
    fi
    attempt=$((attempt + 1))
    printf '%shdiutil-retry: %s reported Resource busy; retry %d of %d in %d s.\n' \
        "$prefix" "$1" "$attempt" "$retries" "$wait_seconds" >&2
    sleep "$wait_seconds"
done
