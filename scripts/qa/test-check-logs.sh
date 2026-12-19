#!/usr/bin/env bash
# No daemon or desktop. The inputs below are synthetic and stay in a private directory.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
source "$here/../lib/check-logs.sh"
source "$here/../lib/chromium-undo.sh"

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export XDG_STATE_HOME="$scratch/state"
mkdir -p "$XDG_STATE_HOME/gram"
state_log="$XDG_STATE_HOME/gram/gram.log"
secret='SYNTHETIC_PRIVATE_TEXT'
fail() { printf '%s\n' "$*" >&2; exit 1; }
expect_failure() {
    if ("$@") >"$scratch/failure" 2>&1; then
        fail "Expected $1 to fail."
    fi
    ! grep -Fq "$secret" "$scratch/failure" || fail "$1 printed fixture text."
}

printf '%s\n' 'surface: busy' > "$scratch/gram.log"
printf '%s\n' '2026-12-19T00:00:00Z TRACE read flow=fix result=started' > "$state_log"
printf '%s\n' 'Cannot access this field' > "$scratch/reply"
qa_assert_no_field_text -e "$secret" "$scratch/reply"
for log in "$state_log" "$scratch/gram.log" "$scratch/reply"; do
    cp "$log" "$scratch/clean"
    printf '%s\n' "$secret" >> "$log"
    expect_failure qa_assert_no_field_text -e "$secret" "$scratch/reply"
    grep -Fq 'Field text appeared' "$scratch/failure"
    mv "$scratch/clean" "$log"
done
mv "$state_log" "$scratch/clean"
expect_failure qa_assert_no_field_text -e "$secret" "$scratch/reply"
grep -Fq 'Could not scan' "$scratch/failure"
mv "$scratch/clean" "$state_log"

printf 'surface: off in %s\n%s\n' "$secret" "$secret" >> "$scratch/gram.log"
printf '2026-12-19T00:00:01Z DEBUG read flow=fix app=%s text=%s\n' "$secret" "$secret" >> "$state_log"
printf '%s\n' 'method call time=1.0 sender=:1.2 -> destination=org.gram.Addon serial=1 path=/org/gram/Addon; interface=org.gram.Addon3; member=GuardedCommit' \
    "   string \"$secret\"" > "$scratch/addon-bus"
for ((i = 0; i < 100; i++)); do
    printf '%s\n' 'method call time=2.0 sender=:1.3 -> destination=org.gram.Addon serial=2 path=/org/gram/Addon; interface=org.freedesktop.DBus.Introspectable; member=Introspect' \
        'method return time=3.0 sender=:1.2 -> destination=:1.3 serial=3 reply_serial=2' \
        "   string \"<node>$secret</node>\"" >> "$scratch/addon-bus"
done
qa_log_tails 20 > "$scratch/diagnostics" 2>&1
qa_addon_bus_tail 10 >> "$scratch/diagnostics" 2>&1
grep -Fq 'TRACE read flow=fix result=started' "$scratch/diagnostics"
grep -Fxq 'surface: busy' "$scratch/diagnostics"
grep -Fq 'GuardedCommit' "$scratch/diagnostics"
! grep -Eq "$secret|<node>|Introspect" "$scratch/diagnostics" || fail 'Diagnostics printed private data.'

# Stub keyboard and polling with deterministic events from a delayed Undo.
wait_held() { :; }
held() { printf '%s\n' 7; }
ps_owns() { return 0; }
ctrl_z() { : > "$scratch/key-sent"; }
hang_guard=300
gram_pid=1
printf '%s\n' 'surface: 1 fixed' 'surface: idle' > "$scratch/gram.log"
mark_undo
printf '%s\n' 'surface: idle' 'surface: 2 fixed' 'surface: idle' >> "$scratch/gram.log"
sleep() { fail 'An expired Undo entered the wait loop.'; }
expect_failure gram_undo short 2
grep -Fq 'undo window closed before Ctrl+Z' "$scratch/failure"
[[ ! -e $scratch/key-sent ]] || fail 'Ctrl+Z reached the app after the window closed.'

mark_undo
printf '%s\n' 'surface: idle' 'surface: 2 fixed' >> "$scratch/gram.log"
state_result='2026-12-19T00:00:02Z INFO replace flow=fix count=2 result=ok'
printf '%s\n' "$state_result" >> "$state_log"
sleep() {
    [[ -e $scratch/key-sent ]] || fail 'Waited before sending Ctrl+Z.'
    printf '%s\n' '2026-12-19T00:00:03Z INFO replace flow=fix count=2 result=ok' >> "$state_log"
    printf '%s\n' 'surface: 2 fixed' 'surface: idle' >> "$scratch/gram.log"
}
gram_undo short 2

mark_undo
printf '%s\n' 'surface: 2 fixed' >> "$scratch/gram.log"
sleep() { printf '%s\n' 'surface: idle' >> "$scratch/gram.log"; }
expect_failure gram_undo short 2
grep -Fq 'without undoing 2 Corrections' "$scratch/failure"

printf '%s\n' 'Check log and Undo fixtures passed.'
