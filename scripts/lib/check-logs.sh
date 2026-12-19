# shellcheck shell=bash
# The private desktop checks keep raw files under $scratch. Only copy known metadata
# into failure output, even when the bug under test puts field text in a log.

# Pass grep -e arguments and any extra files, such as a saved CLI reply.
qa_assert_no_field_text() {
    local status=0
    grep -aF "$@" "$scratch/gram.log" "$XDG_STATE_HOME/gram/gram.log" >/dev/null 2>&1 || status=$?
    case $status in
        0) fail 'Field text appeared in gram output.' ;;
        1) return 0 ;;
        *) fail 'Could not scan gram output for field text.' ;;
    esac
}

qa_log_tails() {
    local lines=$1
    if [[ -f $scratch/gram.log ]]; then
        printf '%s\n' '-- daemon output (tail)'
        awk '
            /^surface: (idle|busy|Nothing to fix|No text field here|Undo skipped\. Text changed\.|Undo partly applied\.|Undo could not be verified\.)$/ { print; next }
            /^surface: [0-9]+ fixed( |$)/ { print $1, $2, $3; next }
            /^surface: [0-9]+ to fix( |$)/ { print $1, $2, $3, $4; next }
            /^surface: Review [0-9]+\/[0-9]+$/ { print; next }
            /^surface: / { print "surface: other"; next }
            /^capture: held \[(Undo|Escape|Accept|Skip)(, (Undo|Escape|Accept|Skip))*\]$/ { print; next }
            /^capture: held / { print "capture: held"; next }
            /^gram test: Fix snapshot ready$/ { print }
        ' "$scratch/gram.log" | tail -n "$lines"
    fi
    if [[ -f $scratch/state/gram/gram.log ]]; then
        printf '%s\n' '-- state/gram.log (tail)'
        awk '
            $1 ~ /^[0-9]+-[0-9]+-[0-9]+T[0-9:.+-]+Z?$/ &&
            $2 ~ /^(TRACE|DEBUG|INFO|WARN|ERROR)$/ &&
            $3 ~ /^(trigger|read|replace|refused|error|setup|provider|download|update)$/ {
                printf "%s %s %s", $1, $2, $3
                for (i = 4; i <= NF; i++) {
                    if ($i ~ /^(count|bytes)=[0-9]+$/ || $i ~ /^duration=[0-9]+(\.[0-9]+)?(us|ms|s)$/ ||
                        $i ~ /^flow=(fix|review|rewrite|always_on)$/ ||
                        $i ~ /^step=(startup|correction_assets|tone_memory|autostart|sounds|tray|accessibility|input-method|keys)$/ ||
                        $i ~ /^result=(started|ok|failed|partial|unconfirmed|blocked|needs_fix)$/) printf " %s", $i
                }
                print ""
            }
        ' "$scratch/state/gram/gram.log" | tail -n "$lines"
    fi
}

qa_addon_bus_tail() {
    [[ -f $scratch/addon-bus ]] || return 0
    printf '%s\n' '-- addon-bus (tail)'
    # dbus-monitor prints payloads on separate lines. Keep only named add-on calls
    # and signals before taking the tail, so introspection replies cannot bury them.
    awk '
        /^(method call|signal) / && /; interface=org\.gram\.Addon3; member=/ {
            for (i = 1; i <= NF; i++) {
                if ($i ~ /^member=(Version|CanCatch|FocusedContext|FocusedId|Arm|ArmIn|BeginWrite|WriteRevision|GuardedCommit|Disarm|KeyCaught|Disarmed)$/)
                    print (($1 == "signal") ? "signal" : "method call"), $i
            }
        }
    ' "$scratch/addon-bus" | tail -n "$1"
}
