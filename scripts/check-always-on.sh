#!/usr/bin/env bash
# Live check for Always-on (GRAM-31): events, indicator lifetime, no writes, privacy, CPU.
# Usage: scripts/check-always-on.sh [gram binary] [functional|cpu|cpu-gtk|all]
#   Build first: cargo build --locked -p gram   (cargo build --release -p gram for CPU)
# Needs GTK3 headers, Chromium, Hyprland, a private headless parent compositor (see
# scripts/lib/private-session.sh), wtype, grim, at-spi2-core, dbus, busctl, jq, rg,
# python3 with PIL and cc. Chromium runs with a disposable profile (--password-store=basic).
# The Correction assets must be staged: set GRAM_PROOFBIRD_DIR to the Proofbird directory
# (see docs/correction-assets.md). It is required, because the private session has its own
# XDG_DATA_HOME and links this directory in. Without it the daemon cannot correct and the
# first step fails.
# It takes the shared desktop lock itself and runs a private session that cannot reach
# yours, so nothing opens on your desktop and no window of yours is touched.
# It never changes the power profile; it records it so you can read the numbers in context.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
[[ -n ${GRAM_XTRACE:-} ]] && set -x

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        { echo '-- gram.log (tail)'; tail -20 "$scratch/gram.log"; } >&2 2>/dev/null || true
        grim "${GRAM_SCRATCH:-$HOME/Projects/gram-scratch}/ao-fail.png" 2>/dev/null || true
        cp "$scratch/signals" "${GRAM_SCRATCH:-$HOME/Projects/gram-scratch}/ao-signals.txt" 2>/dev/null || true
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    stage=${2:-all}
    [[ -x $gram ]] || fail 'Build gram first.'
    power=$(powerprofilesctl get 2>/dev/null || echo unknown)
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$stage" "$power"
fi
shift
scratch=$1
gram=$2
stage=$3
power=$4
ps_begin "$scratch"

# Browser profiles are large: keep them out of /tmp's RAM disk. ps_cleanup owns
# gram's children; the profiles go when the run ends.
bulk=$(mktemp -d "${GRAM_SCRATCH:-$HOME/Projects/gram-scratch}/ao.XXXXXX")
trap 'rm -rf -- "$bulk" >/dev/null 2>&1 || true; ps_cleanup' EXIT

cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y

# The compositor shows gram's warm light as about (248, 221, 165).
# Fixtures. GTK3: two entries (SIGUSR1/SIGUSR2 move focus between them); "label" has no field;
# "password" hides its text; "blocked" takes KeePassXC's app id.
cc -x c - -o "$scratch/gram-ao-gtk" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <signal.h>
#include <string.h>
#include <glib-unix.h>
#include <gtk/gtk.h>

static gboolean focus_widget(gpointer widget) {
    gtk_widget_grab_focus(GTK_WIDGET(widget));
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "plain";
    if (strcmp(mode, "blocked") == 0) g_set_prgname("org.keepassxc.KeePassXC");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram always-on fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 640, 240);
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    gtk_container_add(GTK_CONTAINER(window), box);
    if (strcmp(mode, "label") == 0) {
        gtk_box_pack_start(GTK_BOX(box), gtk_label_new("No text field here"), TRUE, TRUE, 0);
        gtk_widget_show_all(window);
    } else {
        GtkWidget *first = gtk_entry_new();
        GtkWidget *second = gtk_entry_new();
        gtk_entry_set_visibility(GTK_ENTRY(first), strcmp(mode, "password") != 0);
        gtk_box_pack_start(GTK_BOX(box), first, FALSE, FALSE, 0);
        gtk_box_pack_start(GTK_BOX(box), second, FALSE, FALSE, 0);
        gtk_widget_show_all(window);
        gtk_widget_grab_focus(first);
        // SIGUSR1 moves focus to the second entry, SIGUSR2 back to the first.
        g_unix_signal_add(SIGUSR1, focus_widget, second);
        g_unix_signal_add(SIGUSR2, focus_widget, first);
    }
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_main();
    return 0;
}
C

cat > "$bulk/editor.html" <<'HTML'
<!doctype html><meta charset=utf-8><title>gram always-on editor</title>
<style>div{width:560px;height:80px;border:1px solid #888;margin:12px;font:16px sans-serif}</style>
<div id=a contenteditable tabindex=0 role=textbox aria-multiline=true></div>
<div id=b contenteditable tabindex=0 role=textbox aria-multiline=true></div>
<script>document.getElementById('a').focus()</script>
HTML

mkdir -p "$XDG_CONFIG_HOME/gram"
printf '[always_on]\nenabled = true\npause_ms = 700\n' >"$XDG_CONFIG_HOME/gram/config.toml"
export RUST_LOG=trace GRAM_TRACE_SURFACES=1
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram

# gram has one accessibility connection for lookups and one per event watch, so every
# method call is recorded and filtered to gram's connections when it is read.
gram_senders() {
    busctl --address="$AT_SPI_BUS_ADDRESS" --no-pager --no-legend list |
        awk -v pid="$gram_pid" '$1 ~ /^:/ && $2 == pid { print $1 }'
}
[[ $(gram_senders | head -1) =~ ^:[0-9]+\.[0-9]+$ ]] ||
    fail 'Cannot identify gram on the private accessibility bus.'
ps_spawn stdbuf -oL dbus-monitor --profile --address "$AT_SPI_BUS_ADDRESS" \
    "type='method_call'" >"$scratch/calls" 2>"$scratch/monitor.log"
calls_pid=$PS_PID
# The profile format has no arguments, so property reads are recorded a second time in
# full: one record per call, with the interface and property it names.
ps_spawn stdbuf -oL dbus-monitor --address "$AT_SPI_BUS_ADDRESS" \
    "type='method_call',interface='org.freedesktop.DBus.Properties'" \
    >"$scratch/properties" 2>>"$scratch/monitor.log"
properties_pid=$PS_PID
# A dead monitor records nothing, and an empty recording looks like a clean run. Call this
# at the top level (a fail inside $(...) or a pipe only ends that subshell) before trusting
# what either recording says.
monitors_alive() {
    kill -0 "$calls_pid" 2>/dev/null || fail 'The call monitor died; its recording cannot be trusted.'
    kill -0 "$properties_pid" 2>/dev/null || fail 'The property monitor died; its recording cannot be trusted.'
}
# gram's method calls after line $1 of the recording.
gram_calls() {
    local senders
    monitors_alive
    senders=$(gram_senders)
    [[ -n $senders ]] || fail 'gram left the private accessibility bus.'
    tail -n "+$(($1 + 1))" "$scratch/calls" | grep -wF -f <(printf '%s\n' "$senders") || true
}
ps_spawn stdbuf -oL dbus-monitor --profile --address "$AT_SPI_BUS_ADDRESS" \
    "type='signal',member='StateChanged'" "type='signal',member='TextChanged'" \
    >"$scratch/signals" 2>&1
sleep 0.5

# gram's property reads after line $1 of the property recording, as
# "<member> <interface> <property>" lines (the property is empty for GetAll).
gram_property_reads() {
    local senders
    monitors_alive
    senders=$(gram_senders)
    [[ -n $senders ]] || fail 'gram left the private accessibility bus.'
    tail -n "+$(($1 + 1))" "$scratch/properties" | senders=$senders awk '
        BEGIN { n = split(ENVIRON["senders"], list, "\n"); for (i = 1; i <= n; i++) mine[list[i]] = 1 }
        function flush() { if (member != "") print member, args[1], args[2] }
        /^(method call|method return|error|signal) / {
            flush(); member = ""; args[1] = args[2] = ""; seen = 0
            sender = member_name = ""
            if ($0 !~ /^method call /) next
            for (i = 1; i <= NF; i++) {
                if ($i ~ /^sender=/) sender = substr($i, 8)
                if ($i ~ /^member=/) member_name = substr($i, 8)
            }
            if (sender in mine) member = member_name
            next
        }
        member != "" && /^ *string "/ { seen++; if (seen <= 2) { v = $0; sub(/^ *string "/, "", v); sub(/"$/, "", v); args[seen] = v } }
        END { flush() }'
}

# Every Properties call gram made after the two marks (lines of the call recording and of
# the property recording) must also be in the full property recording, so a property read
# cannot slip past the allowlist by being missed there. Call it at the top level.
check_properties_recorded() {
    local seen recorded attempt
    monitors_alive
    seen=$(gram_calls "$1" | grep -c 'org\.freedesktop\.DBus\.Properties' || true)
    # The two monitors are separate connections, so the property recording can trail by a
    # moment. Give it a few seconds to catch up before calling a call missed.
    for attempt in {1..30}; do
        recorded=$(gram_property_reads "$2" | wc -l)
        ((recorded >= seen)) && return 0
        sleep 0.1
    done
    fail "gram made $seen property calls but the property recording holds only $recorded."
}

wait_for_window() {
    for attempt in {1..150}; do
        if ps_hyprctl -j activewindow | jq -e --argjson pid "$1" '.pid == $pid' >/dev/null; then
            sleep "${2:-1}"
            return
        fi
        sleep 0.1
    done
    fail 'A fixture never acquired focus in the private compositor.'
}

lines() { grep -c '^surface: ' "$scratch/gram.log" || true; }

# Wait until a surface line matching $1 appears after line $2, within $3 seconds.
wait_surface() {
    local deadline=$((SECONDS + $3))
    while ((SECONDS < deadline)); do
        if grep '^surface: ' "$scratch/gram.log" | tail -n "+$(($2 + 1))" | grep -qxF "surface: $1"; then
            return 0
        fi
        sleep 0.1
    done
    return 1
}

expect_surface() { wait_surface "$@" || fail "Expected 'surface: $1' within $3 s."; }

expect_no_surface() {
    sleep "$3"
    if grep '^surface: ' "$scratch/gram.log" | tail -n "+$(($2 + 1))" | grep -qxF "surface: $1"; then
        fail "Did not expect 'surface: $1'."
    fi
}

warm_pixels() {
    grim "$scratch/shot.png" && python3 - "$scratch/shot.png" <<'PY'
import sys
from PIL import Image
data = Image.open(sys.argv[1]).convert("RGB").tobytes()
count = sum(
    1
    for i in range(0, len(data), 3)
    if data[i] > 220 and 165 < data[i + 1] < 205 and 80 < data[i + 2] < 115
)
print(count)
PY
}

launch_gtk() {
    ps_spawn "$scratch/gram-ao-gtk" "$1"
    fixture_pid=$PS_PID
    wait_for_window "$fixture_pid" 1
}

launch_chromium() {
    ps_spawn env ACCESSIBILITY_ENABLED=1 chromium --ozone-platform=wayland --force-renderer-accessibility \
        --password-store=basic --user-data-dir="$bulk/profile" --no-first-run \
        --no-default-browser-check --disable-extensions --disable-sync \
        --disable-background-networking --app="file://$bulk/editor.html" \
        >"$bulk/chromium.log" 2>&1
    fixture_pid=$PS_PID
    wait_for_window "$fixture_pid" 4
}

# Move compositor focus to a window of the private session, by its process id.
focus_pid() {
    local address
    address=$(ps_hyprctl -j clients | jq -r --argjson pid "$1" '[.[] | select(.pid == $pid)][0].address // empty')
    [[ -n $address ]] || fail "No window for process $1."
    ps_hyprctl dispatch "hl.dsp.focus({ window = \"address:$address\" })" >/dev/null
    sleep 1.5
}

close_fixture() {
    ps_stop "$fixture_pid"
    sleep 1
}

# Key presses with a real hold time: a bare `wtype -k` can be too quick for some toolkits.
press() {
    case $1 in
        shift+Tab) wtype -M shift -s 60 -P Tab -s 120 -p Tab -s 60 -m shift ;;
        *) wtype -P "$1" -s 120 -p "$1" ;;
    esac
}

type_text() { wtype -d "${2:-90}" "$1"; }

functional() {
    local kind=$1 mark first_call first_property warm main_pid=$fixture_pid
    printf '== %s ==\n' "$kind"
    launch_gtk label
    other_pid=$fixture_pid
    focus_pid "$main_pid"
    mark=$(lines)
    first_property=$(wc -l <"$scratch/properties")
    first_call=$(wc -l <"$scratch/calls")
    type_text 'teh dog'
    expect_surface '1 to fix · Super+.' "$mark" 4
    echo 'Typing then pausing shows "1 to fix · Super+."'

    # Hyprland's own start-up warnings sit where the capsule goes; clear them first.
    ps_hyprctl dismissnotify >/dev/null 2>&1 || true
    sleep 2
    warm=$(warm_pixels)
    if ((warm < 12)); then
        cp "$scratch/shot.png" "${GRAM_SCRATCH:-$HOME/Projects/gram-scratch}/ao-fail.png"
        fail "The warm capsule was not painted ($warm warm pixels)."
    fi
    echo "The capsule is on screen ($warm warm pixels)."

    mark=$(lines)
    if [[ $kind == GTK3 ]]; then kill -USR1 "$main_pid"; else focus_pid "$other_pid"; fi
    expect_surface idle "$mark" 2
    echo 'Moving focus away from the field clears it.'
    expect_no_surface '1 to fix · Super+.' "$mark" 2

    mark=$(lines)
    if [[ $kind == GTK3 ]]; then kill -USR2 "$main_pid"; else focus_pid "$main_pid"; fi
    expect_surface '1 to fix · Super+.' "$mark" 4
    echo 'Coming back to the field re-checks it.'

    mark=$(lines)
    # Re-focusing a GTK entry selects its text, so typing replaces it.
    if [[ $kind == GTK3 ]]; then type_text 'teh dog teh cat'; else type_text '. teh cat'; fi
    expect_surface '2 to fix · Super+.' "$mark" 4
    echo 'Typing more re-checks after the pause.'

    mark=$(lines)
    focus_pid "$other_pid"
    expect_surface idle "$mark" 2
    echo 'Switching to another window clears it.'
    focus_pid "$main_pid"

    [[ -n $(gram_calls "$first_call") ]] || fail 'No gram call was recorded; the call filter is broken.'
    if gram_calls "$first_call" |
        rg -q 'SetTextContents|InsertText|DeleteText|SetSelection|CopyText|PasteText'; then
        fail 'gram wrote through AT-SPI while only Always-on was on.'
    fi
    echo 'No write or clipboard call reached the field.'
    check_properties_recorded "$first_call" "$first_property"
    [[ -n $(gram_property_reads "$first_property") ]] ||
        fail 'No gram property read was recorded; the property filter is broken.'
    if rg -Fq -e 'teh dog' -e 'teh cat' "$scratch/gram.log"; then
        fail 'Field text appeared in gram output.'
    fi
    ps_stop "$other_pid"
    fixture_pid=$main_pid
}

privacy() {
    local mode=$1 first_line first_property mark reads
    launch_gtk "$mode"
    # The property mark goes first, so a call that lands between the two marks is still
    # in the property recording.
    first_property=$(wc -l <"$scratch/properties")
    first_line=$(wc -l <"$scratch/calls")
    mark=$(lines)
    type_text 'teh dog'
    sleep 2.5
    if grep '^surface: ' "$scratch/gram.log" | tail -n "+$((mark + 1))" | rg -q 'to fix'; then
        fail "Always-on showed a result in the $mode fixture."
    fi
    if gram_calls "$first_line" |
        rg 'org\.a11y\.atspi\.(Text|EditableText|Value)' >/dev/null; then
        fail "gram read text through AT-SPI while the $mode fixture was focused."
    fi
    # The one property gram may read is Accessible.Parent: it walks up from the focused
    # node to the window to learn whether a password field is an ancestor. That is tree
    # structure, not content. Any other property (Text.CharacterCount, Accessible.Name,
    # a GetAll, a Set) is a read of the field or a write, and fails.
    # Neither monitor may have died, and every Properties call in the call recording must
    # be in the property recording: an empty list then means gram read no property.
    check_properties_recorded "$first_line" "$first_property"
    reads=$(gram_property_reads "$first_property" | sort -u)
    if [[ -n $reads && $reads != 'Get org.a11y.atspi.Accessible Parent' ]]; then
        printf '%s\n' "$reads" >&2
        fail "gram read properties other than Accessible.Parent while the $mode fixture was focused."
    fi
    if [[ -n $reads ]]; then
        echo "Always-on never read the $mode field's text; its only property read was Accessible.Parent."
    else
        echo "Always-on never read the $mode field's text or any property."
    fi
    close_fixture
}

# Ticks per thread name, so a reading can be traced to the watch, the checker or drawing.
thread_ticks() {
    for stat in /proc/"$1"/task/*/stat; do
        # The name sits in parentheses and may hold spaces; fields 14 and 15 follow it.
        sed -E 's/^[0-9]+ \((.*)\) . (.*)$/\1 \2/' "$stat" 2>/dev/null |
            awk '{ n = NF; print $1, $(13) + $(14) }'
    done | awk '{ t[$1] += $2 } END { for (k in t) print k, t[k] }' | sort
}

cpu_ticks() { awk '{ print $14 + $15 }' "/proc/$1/stat"; }
busy_jiffies() { awk '/^cpu / { print $2 + $3 + $4 + $7 + $8 + $9, $2 + $3 + $4 + $5 + $6 + $7 + $8 + $9 }' /proc/stat; }

# measure <label> <seconds> [command run in the background during the sample]
measure() {
    local label=$1 seconds=$2 driver=${3:-} t0 t1 c0 c1 b0 b1 w0 w1 tick
    tick=$(getconf CLK_TCK)
    read -r b0 w0 < <(busy_jiffies)
    c0=$(cpu_ticks "$gram_pid")
    thread_ticks "$gram_pid" >"$scratch/threads0"
    local surfaces0
    surfaces0=$(lines)
    t0=$EPOCHREALTIME
    if [[ -n $driver ]]; then $driver & local driver_pid=$!; fi
    sleep "$seconds"
    [[ -z ${driver_pid:-} ]] || { wait "$driver_pid" 2>/dev/null || true; }
    c1=$(cpu_ticks "$gram_pid")
    t1=$EPOCHREALTIME
    read -r b1 w1 < <(busy_jiffies)
    thread_ticks "$gram_pid" >"$scratch/threads1"
    printf '    %d surface updates during the sample\n' "$(($(lines) - surfaces0))"
    if ((c1 - c0 > 20)); then
        awk 'NR == FNR { before[$1] = $2; next }
            $2 - before[$1] > 3 { printf "    thread %-16s %d ticks\n", $1, $2 - before[$1] }' \
            "$scratch/threads0" "$scratch/threads1"
    fi
    awk -v label="$label" -v c0="$c0" -v c1="$c1" -v t0="$t0" -v t1="$t1" -v tick="$tick" \
        -v b0="$b0" -v b1="$b1" -v w0="$w0" -v w1="$w1" 'BEGIN {
        wall = t1 - t0
        printf "CPU %-34s gram %.2f%% of one core (%d ticks in %.0f s); whole system %.1f%% busy\n",
            label, (c1 - c0) / tick / wall * 100, c1 - c0, wall, (b1 - b0) / (w1 - w0) * 100 }'
}

# About 60 words a minute: bursts of 30 characters, a 1.2 s pause between bursts.
typing_for() {
    local end=$((SECONDS + $1))
    while ((SECONDS < end)); do
        wtype -d 200 'teh quick fox jumps over teh dog'
        sleep 1.2
    done
}

quiet_system() {
    local b0 w0 b1 w1 load
    for attempt in {1..30}; do
        read -r b0 w0 < <(busy_jiffies)
        sleep 2
        read -r b1 w1 < <(busy_jiffies)
        load=$(awk -v b0="$b0" -v b1="$b1" -v w0="$w0" -v w1="$w1" 'BEGIN { printf "%d", (b1 - b0) / (w1 - w0) * 100 }')
        ((load < 12)) && return
    done
    echo "Warning: the system stayed busy ($load%); readings include that background." >&2
}

cpu() {
    printf '== CPU (power profile: %s) ==\n' "$power"
    quiet_system
    measure 'daemon alone, no window' 20
    launch_gtk label
    quiet_system
    measure 'GTK3, focused window with no field' 30
    close_fixture
    launch_gtk plain
    quiet_system
    measure 'GTK3 entry, idle in field' 30
    measure 'GTK3 entry, typing (60 s)' 60 'typing_for 60'
    close_fixture
    [[ $stage == cpu-gtk ]] && return
    launch_chromium
    quiet_system
    measure 'Chromium editor, idle in field' 30
    measure 'Chromium editor, typing (60 s)' 60 'typing_for 60'
    close_fixture
}

case $stage in
    functional | all)
        launch_gtk plain
        functional GTK3
        close_fixture
        privacy password
        privacy blocked
        launch_chromium
        functional Chromium
        close_fixture
        ;;
esac
case $stage in cpu | cpu-gtk | all) cpu ;; esac
kill -0 "$gram_pid" || fail 'gram stopped during the run.'
echo 'Always-on live check finished.'
