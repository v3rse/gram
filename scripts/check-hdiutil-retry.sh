#!/usr/bin/env bash
# Check scripts/hdiutil-retry.sh with a fake `hdiutil` and `sleep` on the PATH. Needs no Mac.
set -euo pipefail

repo=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"

# The fake fails its first $FAKE_FAILURES calls with $FAKE_ERROR, then succeeds.
cat >"$tmp/bin/hdiutil" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$FAKE_DIR/calls"
if [ "$(grep -c . "$FAKE_DIR/calls")" -le "$FAKE_FAILURES" ]; then
    printf '%s\n' "$FAKE_ERROR" >&2
    exit "$FAKE_STATUS"
fi
printf 'created\n'
EOF
cat >"$tmp/bin/sleep" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$1" >>"$FAKE_DIR/sleeps"
EOF
chmod +x "$tmp/bin/hdiutil" "$tmp/bin/sleep"

fail() {
    printf 'check-hdiutil-retry: %s: %s\n' "$name" "$1" >&2
    cat "$tmp/out" "$tmp/err" >&2
    exit 1
}

# run <name> <failures> <error> <expected status> <expected calls>
run() {
    name=$1
    : >"$tmp/calls"
    : >"$tmp/sleeps"
    status=0
    PATH="$tmp/bin:$PATH" FAKE_DIR="$tmp" FAKE_FAILURES=$2 FAKE_ERROR=$3 FAKE_STATUS=7 \
        GITHUB_ACTIONS=true "$repo/scripts/hdiutil-retry.sh" create -volname "a b" out.dmg \
        >"$tmp/out" 2>"$tmp/err" || status=$?
    [ "$status" -eq "$4" ] || fail "exit status $status, expected $4"
    calls=$(grep -c . "$tmp/calls" || true)
    [ "$calls" -eq "$5" ] || fail "$calls calls, expected $5"
    [ "$(sort -u "$tmp/calls")" = "create -volname a b out.dmg" ] || fail "arguments changed"
    sleeps=$(grep -cx 5 "$tmp/sleeps" || true)
    [ "$sleeps" -eq $(($5 - 1)) ] || fail "$sleeps waits, expected $(($5 - 1))"
    warnings=$(grep -c '^::warning::hdiutil-retry: create reported Resource busy' "$tmp/err" || true)
    [ "$warnings" -eq $(($5 - 1)) ] || fail "$warnings retry warnings, expected $(($5 - 1))"
    [ "$2" -eq 0 ] || grep -qxF "$3" "$tmp/err" || fail "the hdiutil error is not shown"
}

busy='hdiutil: create failed - Resource busy'

run "succeeds at once" 0 "" 0 1
run "busy once, then fine" 1 "$busy" 0 2
grep -qx created "$tmp/out" || fail "stdout is lost"
run "busy three times, then fine" 3 "$busy" 0 4
run "always busy" 99 "$busy" 7 4
grep -q 'still busy after 3 retries' "$tmp/err" || fail "no message when giving up"
run "another error" 99 "hdiutil: create failed - No space left on device" 7 1
run "busy in other words" 99 "cp: out.dmg: Resource busy" 7 1
run "busy from another verb" 99 "hdiutil: attach failed - Resource busy" 7 1

printf 'check-hdiutil-retry: all cases passed\n'
