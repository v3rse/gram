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
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/atspi-calls.sh"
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
<div id=msgs aria-live=polite></div>
<script>
const a = document.getElementById('a');
const msgs = document.getElementById('msgs');
a.focus();
window.addEventListener('keydown', (e) => {
  if (e.key === 'F2') {
    e.preventDefault();
    setTimeout(() => {
      a.textContent = '';
      const reply = document.createElement('p');
      msgs.appendChild(reply);
      let n = 0;
      const iv = setInterval(() => {
        reply.textContent += 'word ';
        if (++n >= 30) clearInterval(iv);
      }, 100);
    }, 900);
  }
});
</script>
HTML

mkdir -p "$XDG_CONFIG_HOME/gram"
printf '[always_on]\nenabled = true\npause_ms = 700\n' >"$XDG_CONFIG_HOME/gram/config.toml"
export RUST_LOG=trace GRAM_TRACE_SURFACES=1
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram

# One monitor, in full format, records every method call with its arguments. Every check
# below reads it from a mark taken before its step launches a fixture.
ac_start "$scratch/calls" "$gram_pid"
ps_spawn stdbuf -oL dbus-monitor --profile --address "$AT_SPI_BUS_ADDRESS" \
    "type='signal',member='StateChanged'" "type='signal',member='TextChanged'" \
    >"$scratch/signals" 2>&1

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

# functional KIND LAUNCHER...: run LAUNCHER to open the main fixture, then check it.
functional() {
    local kind=$1 mark first_call calls warm main_pid
    printf '== %s ==\n' "$kind"
    first_call=$(ac_mark)
    "${@:2}"
    main_pid=$fixture_pid
    launch_gtk label
    other_pid=$fixture_pid
    focus_pid "$main_pid"
    mark=$(lines)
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
    mark=$(lines)
    focus_pid "$main_pid"
    if [[ $kind == Chromium ]]; then
        expect_surface '2 to fix · Super+.' "$mark" 4
        mark=$(lines)
        press F2
        sleep 0.9
        expect_surface idle "$mark" 2
        echo 'Clearing the Chromium field from script hides the capsule.'
    fi

    calls=$(ac_calls "$first_call")
    [[ -n $calls ]] || fail 'No gram call was recorded; the call filter is broken.'
    if awk -F '\t' '$2 ~ /^(SetTextContents|InsertText|DeleteText|SetSelection|CopyText|PasteText)$/ { found = 1 }
        END { exit !found }' <<<"$calls"; then
        fail 'gram wrote through AT-SPI while only Always-on was on.'
    fi
    echo 'No write or clipboard call reached the field.'
    if rg -Fq -e 'teh dog' -e 'teh cat' "$scratch/gram.log"; then
        fail 'Field text appeared in gram output.'
    fi
    ps_stop "$other_pid"
    fixture_pid=$main_pid
}

privacy() {
    local mode=$1 first_call focused mark calls own
    first_call=$(ac_mark)
    launch_gtk "$mode"
    focused=$(ac_mark)
    mark=$(lines)
    type_text 'teh dog'
    sleep 2.5
    if grep '^surface: ' "$scratch/gram.log" | tail -n "+$((mark + 1))" | rg -q 'to fix'; then
        fail "Always-on showed a result in the $mode fixture."
    fi
    # See scripts/lib/atspi-calls.sh for the rule: no text reads, and no property call
    # except Get(Accessible, Parent). The first read covers the fixture from its launch,
    # the second every call once it has focus.
    calls=$(ac_calls "$first_call" "$fixture_pid")
    ac_check_private "$calls" "the $mode fixture"
    own=$calls
    # gram must have looked at the password field, so a pass is not an empty recording.
    # A Blocklisted app stops before any node is read, so the blocked fixture gets none.
    if [[ $mode == password ]]; then
        awk -F '\t' '$2 == "GetRole" { found = 1 } END { exit !found }' <<<"$own" ||
            fail 'gram did not inspect the password fixture.'
    fi
    calls=$(ac_calls "$focused")
    ac_check_private "$calls" "the $mode fixture"
    if awk -F '\t' '$1 == "org.freedesktop.DBus.Properties" { found = 1 } END { exit !found }' <<<"$own"$'\n'"$calls"; then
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
        functional GTK3 launch_gtk plain
        close_fixture
        privacy password
        privacy blocked
        functional Chromium launch_chromium
        close_fixture
        ;;
esac
case $stage in cpu | cpu-gtk | all) cpu ;; esac
kill -0 "$gram_pid" || fail 'gram stopped during the run.'
echo 'Always-on live check finished.'
