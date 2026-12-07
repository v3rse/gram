# shellcheck shell=bash
# Records gram's AT-SPI method calls in a private session and checks them against the
# privacy rule that scripts/check-privacy.sh and scripts/check-always-on.sh share.
# Source it after private-session.sh. It needs AT_SPI_BUS_ADDRESS (set by
# ps_start_a11y) and a `fail` function in the calling script.
#
#   ac_start "$scratch/calls" "$gram_pid"   # once, after the daemon is on the bus
#   mark=$(ac_mark)                          # before the fixture is launched
#   ...launch the fixture...
#   focused=$(ac_mark)                       # once the fixture has focus
#   ...trigger gram...
#   calls=$(ac_calls "$mark" "$fixture_pid") # a plain assignment, never in an if or a pipe
#   ac_check_private "$calls" 'the GTK password entry'
#   calls=$(ac_calls "$focused")
#   ac_check_private "$calls" 'the GTK password entry'
#
# Each check reads the recording twice. From the mark before the launch, it reads the
# calls gram sent to the fixture's own process, so a read made when the fixture first
# gets focus is caught. That window can also hold gram's last calls to the fixture of
# the step before, which is not private. From the mark once the fixture has focus, it
# reads every call gram made, to any destination.
#
# The rule for a password field or a Blocklisted app:
#  * no call on org.a11y.atspi.Text, EditableText or Value;
#  * no org.freedesktop.DBus.Properties call except Get("org.a11y.atspi.Accessible",
#    "Parent"). gram reads Parent to walk from the focused node up to its window and
#    learn whether a password field is an ancestor. That is tree structure, not content;
#  * no call without an interface, because it cannot be checked.
#
# An empty recording must never pass. So every read first checks that the monitor is
# alive, then sends a marker call with a unique name and waits until the monitor has
# written it. Every call gram made before the marker is then in the file.

AC_CALLS=
AC_MONITOR_PID=
AC_GRAM_PID=

# gram's connections to the private accessibility bus, one unique name per line. gram
# has one connection for lookups and one per event watch. Every name seen is kept in a
# file, so a connection that closed before a read still counts as gram's. Names are
# sampled at each read, so this assumes gram keeps a connection open at least until the
# next read. Its lookup connection lives as long as the daemon, and a watch's connection
# as long as the watch.
ac_senders() {
    local now
    now=$(busctl --address="$AT_SPI_BUS_ADDRESS" --no-pager --no-legend list |
        awk -v pid="$AC_GRAM_PID" '$1 ~ /^:/ && $2 == pid { print $1 }') || return 1
    [[ -z $now ]] || printf '%s\n' "$now" >>"$AC_CALLS.senders"
    sort -u "$AC_CALLS.senders" 2>/dev/null
}

# Send one marker call and print its name. The name is unique for each call, also in
# subshells, so a marker can never be mistaken for an earlier one.
ac_send_marker() {
    local name="org.gram.CheckMark.p${BASHPID}t${EPOCHREALTIME//[.,]/_}"
    gdbus call --address "$AT_SPI_BUS_ADDRESS" --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner \
        "$name" >/dev/null || return 1
    printf '%s\n' "$name"
}

# ac_recorded NAME: the monitor has written the marker NAME.
ac_recorded() { grep -qxF "   string \"$1\"" "$AC_CALLS"; }

# Wait until the monitor has written a new marker. Fails the script if it has not.
ac_flush() {
    local name attempt
    ps_owns "$AC_MONITOR_PID" ||
        fail 'The call monitor died; its recording cannot be trusted.'
    name=$(ac_send_marker) || fail 'Cannot send the marker call on the accessibility bus.'
    for attempt in {1..50}; do
        ac_recorded "$name" && return 0
        sleep 0.1
    done
    fail 'The call monitor missed its marker call; its recording cannot be trusted.'
}

# ac_start FILE GRAM_PID: record every method call on the private accessibility bus to
# FILE, in full format with arguments, and wait until the monitor records.
ac_start() {
    local name attempt
    AC_CALLS=$1
    AC_GRAM_PID=$2
    : >"$AC_CALLS.senders"
    [[ $(ac_senders | head -1) =~ ^:[0-9]+\.[0-9]+$ ]] ||
        fail 'Cannot identify gram on the private accessibility bus.'
    ps_spawn stdbuf -oL dbus-monitor --address "$AT_SPI_BUS_ADDRESS" \
        "type='method_call'" >"$AC_CALLS" 2>"$AC_CALLS.log"
    AC_MONITOR_PID=$PS_PID
    # The monitor needs a moment to register; until then markers go unrecorded.
    for attempt in {1..50}; do
        ps_owns "$AC_MONITOR_PID" || fail 'The call monitor exited at start.'
        name=$(ac_send_marker) || fail 'Cannot send the marker call on the accessibility bus.'
        sleep 0.1
        ac_recorded "$name" && return 0
    done
    fail 'The call monitor never recorded its marker call.'
}

# The number of calls recorded so far. It counts records, not lines, so a mark can never
# fall inside a call's arguments. A call still in flight when the mark is taken lands
# after it, so a mark can only include more calls, never fewer.
ac_mark() {
    awk '/^method call / { n++ } END { print n + 0 }' "$AC_CALLS"
}

# ac_names PID: the unique names that PID and its descendants own on the bus. AT-SPI
# addresses applications by unique name, so a call to the fixture uses one of these.
ac_names() {
    local pids
    pids=$(ps_tree "$1" | cut -d: -f1) || return 1
    busctl --address="$AT_SPI_BUS_ADDRESS" --no-pager --no-legend list |
        PIDS=$pids awk 'BEGIN { n = split(ENVIRON["PIDS"], list, "\n"); for (i = 1; i <= n; i++) ours[list[i]] = 1 }
            $1 ~ /^:/ && ($2 in ours) { print $1 }'
}

# ac_calls MARK [PID]: gram's method calls after the first MARK records, one per line, as
# "<interface>\t<member>\t<first string argument>\t<second string argument>". With PID,
# only the calls sent to a connection of PID or its descendants. Every failure in here
# must stop the script, so call it only as a plain assignment.
ac_calls() {
    local senders targets=
    ac_flush
    senders=$(ac_senders) || fail 'Cannot list gram on the private accessibility bus.'
    [[ -n $senders ]] || fail 'gram left the private accessibility bus.'
    if [[ -n ${2:-} ]]; then
        targets=$(ac_names "$2") || fail "Cannot list process $2 on the private accessibility bus."
        [[ -n $targets ]] || fail "Process $2 is not on the private accessibility bus."
    fi
    SENDERS=$senders TARGETS=$targets awk -v skip="$1" '
        function flush() { if (keep) print iface "\t" member "\t" arg[1] "\t" arg[2]; keep = 0 }
        BEGIN {
            n = split(ENVIRON["SENDERS"], list, "\n"); for (i = 1; i <= n; i++) mine[list[i]] = 1
            any = ENVIRON["TARGETS"] == ""
            n = split(ENVIRON["TARGETS"], list, "\n"); for (i = 1; i <= n; i++) theirs[list[i]] = 1
        }
        /^(method call|method return|error|signal) / {
            flush(); arg[1] = arg[2] = ""; nargs = 0
            if ($0 !~ /^method call /) next
            if (++total <= skip) next
            sender = destination = iface = member = ""
            for (i = 1; i <= NF; i++) {
                field = $i; sub(/;$/, "", field)
                if (field ~ /^sender=/) sender = substr(field, 8)
                if (field ~ /^destination=/) destination = substr(field, 13)
                if (field ~ /^interface=/) iface = substr(field, 11)
                if (field ~ /^member=/) member = substr(field, 8)
            }
            keep = (sender in mine) && (any || (destination in theirs))
            next
        }
        # Top-level string arguments only; nested ones are indented further.
        keep && /^   string "/ {
            if (++nargs <= 2) { v = $0; sub(/^   string "/, "", v); sub(/"$/, "", v); arg[nargs] = v }
        }
        END { flush() }' "$AC_CALLS"
}

# ac_check_setup_only CALLS WHAT: fail unless every call in CALLS sets up an event watch.
# When gram shows a notice, it opens a connection and registers for text, caret and
# focus events, so it can dismiss the notice. Those calls go to the bus daemon and the
# accessibility registry and read nothing. Any other call, to any application, fails.
ac_check_setup_only() {
    local calls=$1 what=$2 bad
    bad=$(awk -F '\t' 'length($0) && !(($1 == "org.freedesktop.DBus" && $2 ~ /^(Hello|AddMatch|RemoveMatch)$/) ||
        ($1 == "org.a11y.atspi.Registry" && $2 ~ /^(RegisterEvent|DeregisterEvent)$/) ||
        ($1 == "org.a11y.atspi.Socket" && $2 == "Embed"))' <<<"$calls")
    if [[ -n $bad ]]; then
        printf '%s\n' "$bad" >&2
        fail "gram made an accessibility call other than event-watch setup while $what was focused."
    fi
}

# ac_check_private CALLS WHAT: fail unless CALLS (from ac_calls) keep the rule above.
# WHAT names the focused fixture in the failure message.
ac_check_private() {
    local calls=$1 what=$2 bad
    bad=$(awk -F '\t' 'length($0) && ($1 == "" || $1 ~ /^org\.a11y\.atspi\.(Text|EditableText|Value)/)' <<<"$calls")
    if [[ -n $bad ]]; then
        printf '%s\n' "$bad" >&2
        fail "gram read text through AT-SPI, or made a call it cannot check, while $what was focused."
    fi
    bad=$(awk -F '\t' '$1 == "org.freedesktop.DBus.Properties" &&
        !($2 == "Get" && $3 == "org.a11y.atspi.Accessible" && $4 == "Parent")' <<<"$calls")
    if [[ -n $bad ]]; then
        printf '%s\n' "$bad" >&2
        fail "gram made a property call other than Accessible.Parent while $what was focused."
    fi
}
