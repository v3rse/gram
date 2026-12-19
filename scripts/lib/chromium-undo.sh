# shellcheck shell=bash
# Mark the trace before Fix. An Idle from the prior operation is possible before
# the new Applied capsule. Only a surface after that capsule can end this Undo.
mark_undo() {
    undo_before=$(held Undo)
    undo_trace_start=$(wc -l < "$scratch/gram.log")
}

undo_surface_status() {
    tail -n "+$((undo_trace_start + 1))" "$scratch/gram.log" | awk '
        /^surface: [0-9]+ fixed( |$)/ { applied = 1; next }
        applied && /^surface: / && !ended { ended = ($0 == "surface: idle" ? "idle" : "other") }
        END { print (ended ? ended : (applied ? "applied" : "missing")) }
    '
}

undo_last_replace() {
    grep -E " INFO replace flow=fix count=$1 result=ok$" "$XDG_STATE_HOME/gram/gram.log" | tail -n 1
}

# Press Ctrl+Z only while the capsule is up. Wait for the end of the Undo before
# checking the field, which can look partly restored while Undo is still running.
gram_undo() {
    local kind=$1 count=$2 last_replace new_replace status deadline
    wait_held Undo "$undo_before"
    last_replace=$(undo_last_replace "$count" || true)
    [[ $(undo_surface_status) == applied ]] || fail "$kind: the undo window closed before Ctrl+Z."
    deadline=$((SECONDS + hang_guard))
    ctrl_z
    status=$(undo_surface_status)
    while [[ $status == applied ]]; do
        ps_owns "$gram_pid" || fail "$kind: the gram daemon stopped during its undo."
        (( SECONDS < deadline )) || fail "$kind: gram never said that its undo was over."
        sleep 0.1
        status=$(undo_surface_status)
    done
    [[ $status == idle ]] || fail "$kind: gram did not finish undoing $count Corrections."
    # A timeout also goes idle. A new successful replace proves gram did the Undo.
    new_replace=$(undo_last_replace "$count" || true)
    [[ -n $new_replace && $new_replace != "$last_replace" ]] ||
        fail "$kind: gram went idle without undoing $count Corrections. Did Ctrl+Z reach the app instead?"
}
