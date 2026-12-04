#!/usr/bin/env bash
# From an Omarchy session, stage gram and its Correction assets as described in
# docs/correction-assets.md. Then run scripts/check-privacy.sh <path-to-gram>.
# Needs GTK3 headers, Hyprland, a private headless parent compositor (see
# scripts/lib/private-session.sh), wtype, at-spi2-core, dbus, busctl, jq, rg and cc.
# KeePassXC is optional: without it, a GTK stand-in with KeePassXC's app id is used
# and the script says so.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# It runs a private session that cannot reach yours, so nothing opens on your desktop.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

model_path=gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        { echo '-- reply'; cat "$scratch/reply"; echo '-- gram.log (tail)'; tail -20 "$scratch/gram.log"; } >&2 2>/dev/null || true
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/release/gram}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked --release -p gram.'
    model=$(realpath -- "${GRAM_PROOFBIRD_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/$model_path}")
    [[ -d $model ]] || fail 'Install the Correction assets first.'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$model"
fi
shift
scratch=$1
gram=$2
model=$3
ps_begin "$scratch"

# The daemon reads the model through the private data dir, from the staged copy.
mkdir -p "$XDG_DATA_HOME/${model_path%/*}"
ln -sfn "$model" "$XDG_DATA_HOME/$model_path"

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

cc -x c - -o "$scratch/gram-privacy-gtk" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <string.h>
#include <gtk/gtk.h>

static void check_correction(GtkEditable *editable, gpointer unused) {
    if (strcmp(gtk_entry_get_text(GTK_ENTRY(editable)), "We were waiting. Fix the quick fox.") == 0) {
        char *marker = g_build_filename(g_get_user_runtime_dir(), "fixed", NULL);
        g_file_set_contents(marker, "", 0, NULL);
        g_free(marker);
    }
}

int main(int argc, char **argv) {
    int blocked = argc > 1 && strcmp(argv[1], "blocked") == 0;
    if (blocked) g_set_prgname("org.keepassxc.KeePassXC");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram privacy fixture");
    GtkWidget *entry = gtk_entry_new();
    gtk_entry_set_visibility(GTK_ENTRY(entry), argc == 1 || strcmp(argv[1], "password") != 0);
    gtk_entry_set_text(GTK_ENTRY(entry), "We was waiting. Fix teh quick fox.");
    g_signal_connect(entry, "changed", G_CALLBACK(check_correction), NULL);
    gtk_container_add(GTK_CONTAINER(window), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    gtk_main();
    return 0;
}
C

export RUST_LOG=trace
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=30 org.gram.Gram || fail 'The daemon did not start.'

sender=$(busctl --address="$AT_SPI_BUS_ADDRESS" --no-pager --no-legend list |
    awk -v pid="$gram_pid" '$1 ~ /^:/ && $2 == pid { print $1 }')
[[ $sender =~ ^:[0-9]+\.[0-9]+$ ]] || fail 'Cannot identify gram on the private accessibility bus.'
ps_spawn stdbuf -oL dbus-monitor --profile --address "$AT_SPI_BUS_ADDRESS" \
    "type='method_call',sender='$sender'" \
    "type='method_call',interface='org.freedesktop.DBus',member='GetId'" \
    >"$scratch/calls" 2>"$scratch/monitor.log"
monitor_pid=$PS_PID
for attempt in {1..50}; do
    [[ -s $scratch/calls ]] && break
    kill -0 "$monitor_pid" || fail 'Accessibility monitor exited.'
    sleep 0.1
done

# The marker comes after the trigger's calls. Wait until the monitor has consumed
# it before treating an absence of recorded calls as evidence.
flush_monitor() {
    local previous seen
    previous=$(awk -F '\t' '$1 == "mc" && $8 == "GetId" { n++ } END { print n+0 }' "$scratch/calls")
    gdbus call --address "$AT_SPI_BUS_ADDRESS" --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetId >/dev/null
    for attempt in {1..50}; do
        seen=$(awk -F '\t' '$1 == "mc" && $8 == "GetId" { n++ } END { print n+0 }' "$scratch/calls")
        (( seen > previous )) && return 0
        sleep 0.1
    done
    fail 'The accessibility monitor missed the marker call.'
}

wait_for_window() {
    for attempt in {1..100}; do
        if ps_hyprctl -j activewindow | jq -e --argjson pid "$1" '.pid == $pid' >/dev/null; then
            return
        fi
        sleep 0.1
    done
    fail 'The fixture never acquired focus in the private compositor.'
}

trigger() {
    wait_for_window "$1"
    local status=0
    "$gram" trigger fix >"$scratch/reply" 2>&1 || status=$?
    flush_monitor
    if rg -Fq -e 'teh' -e 'quick fox' "$scratch/gram.log" "$scratch/reply"; then
        fail 'Fixture text appeared in gram output.'
    fi
    return "$status"
}

check_normal_entry() {
    local plain_pid
    rm -f -- "$XDG_RUNTIME_DIR/fixed"
    ps_spawn "$scratch/gram-privacy-gtk"
    plain_pid=$PS_PID
    trigger "$plain_pid" || fail 'The normal GTK entry could not be corrected.'
    [[ $(<"$scratch/reply") == '2 fixed' && -f $XDG_RUNTIME_DIR/fixed ]] ||
        fail 'The normal GTK entry did not get both the grammar and spelling Corrections.'
}

check_normal_entry
rm -- "$XDG_DATA_HOME/$model_path"
check_normal_entry
[[ ! -e $XDG_CACHE_HOME/Microsoft/DeveloperTools/.onnxruntime ]] ||
    fail 'ONNX Runtime created a telemetry cache.'
rg -q $'\tGetText$' "$scratch/calls" || fail 'The monitor missed the normal GTK read.'

ps_spawn "$scratch/gram-privacy-gtk" password
password_pid=$PS_PID
first_line=$(wc -l <"$scratch/calls")
if trigger "$password_pid" || [[ $(<"$scratch/reply") != 'Cannot access this field' ]]; then
    fail 'gram did not refuse the GTK password entry.'
fi
# Only metadata calls (role, state and children) are expected for the password entry.
tail -n "+$((first_line + 1))" "$scratch/calls" | rg $'\tGetRole$' >/dev/null ||
    fail 'gram did not inspect the GTK password fixture.'
if tail -n "+$((first_line + 1))" "$scratch/calls" |
    rg 'org\.a11y\.atspi\.(Text|EditableText|Value)|org\.freedesktop\.DBus\.Properties' >/dev/null; then
    fail 'gram requested text or properties while the password entry was focused.'
fi

printf '%s\n' 'GTK password entry refused without text reads. Grammar and spelling passed twice with the same loaded engines.'
if command -v keepassxc >/dev/null; then
    blocked_label=KeePassXC
    ps_spawn env QT_QPA_PLATFORM=wayland keepassxc >"$scratch/keepassxc.log" 2>&1
else
    blocked_label='KeePassXC stand-in (KeePassXC not installed)'
    ps_spawn "$scratch/gram-privacy-gtk" blocked
fi
keepass_pid=$PS_PID
wait_for_window "$keepass_pid"
class=$(ps_hyprctl -j activewindow | jq -er --argjson pid "$keepass_pid" 'select(.pid == $pid) | .class')
first_line=$(wc -l <"$scratch/calls")
if trigger "$keepass_pid" || [[ $(<"$scratch/reply") != "off in ${class##*.}" ]]; then
    fail 'KeePassXC did not produce its Blocklist notice.'
fi
if tail -n "+$((first_line + 1))" "$scratch/calls" |
    awk -F '\t' -v sender="$sender" '$1 == "mc" && $4 == sender { found=1 } END { exit !found }'; then
    fail 'gram made an accessibility call while KeePassXC was focused.'
fi
kill -0 "$monitor_pid" || fail 'The accessibility monitor stopped during the run.'
printf '%s\n' "$blocked_label refused with its Blocklist notice and no accessibility calls."
