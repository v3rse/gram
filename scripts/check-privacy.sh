#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/onboarding.md, section 5).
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
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/check-logs.sh"
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/atspi-calls.sh"

model_path=gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        qa_log_tails 20 >&2 2>/dev/null || true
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
ps_stage_local_model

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

export GRAM_LOG=trace
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=30 org.gram.Gram || fail 'The daemon did not start.'
ac_start "$scratch/calls" "$gram_pid"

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
    qa_assert_no_field_text -e 'teh' -e 'quick fox' "$scratch/reply"
    return "$status"
}

# Each step takes its first mark before it launches its fixture, so a call made when
# the fixture first gets focus is checked too. See scripts/lib/atspi-calls.sh.
check_normal_entry() {
    local plain_pid first_call calls
    rm -f -- "$XDG_RUNTIME_DIR/fixed"
    first_call=$(ac_mark)
    ps_spawn "$scratch/gram-privacy-gtk"
    plain_pid=$PS_PID
    trigger "$plain_pid" || fail 'The normal GTK entry could not be corrected.'
    [[ $(<"$scratch/reply") == '2 fixed' && -f $XDG_RUNTIME_DIR/fixed ]] ||
        fail 'The normal GTK entry did not get both the grammar and spelling Corrections.'
    grep -Eq ' TRACE read flow=fix result=started$' "$XDG_STATE_HOME/gram/gram.log" ||
        fail 'The normal GTK entry produced no read trace in the state log.'
    calls=$(ac_calls "$first_call" "$plain_pid")
    awk -F '\t' '$2 == "GetText" { found = 1 } END { exit !found }' <<<"$calls" ||
        fail 'The monitor missed the normal GTK read.'
}

check_normal_entry
rm -- "$XDG_DATA_HOME/$model_path"
check_normal_entry
[[ ! -e $XDG_CACHE_HOME/Microsoft/DeveloperTools/.onnxruntime ]] ||
    fail 'ONNX Runtime created a telemetry cache.'

first_call=$(ac_mark)
ps_spawn "$scratch/gram-privacy-gtk" password
password_pid=$PS_PID
wait_for_window "$password_pid"
focused=$(ac_mark)
if trigger "$password_pid" || [[ $(<"$scratch/reply") != 'Cannot access this field' ]]; then
    fail 'gram did not refuse the GTK password entry.'
fi
# Only metadata calls (role, state, children and the Accessible.Parent property) may
# reach the password entry.
calls=$(ac_calls "$first_call" "$password_pid")
awk -F '\t' '$2 == "GetRole" { found = 1 } END { exit !found }' <<<"$calls" ||
    fail 'gram did not inspect the GTK password fixture.'
ac_check_private "$calls" 'the GTK password entry'
own=$calls
calls=$(ac_calls "$focused")
ac_check_private "$calls" 'the GTK password entry'
if awk -F '\t' '$1 == "org.freedesktop.DBus.Properties" { found = 1 } END { exit !found }' <<<"$own"$'\n'"$calls"; then
    printf '%s\n' 'GTK password entry refused without text reads; its only property read was Accessible.Parent.'
else
    printf '%s\n' 'GTK password entry refused without text reads or property reads.'
fi
printf '%s\n' 'Grammar and spelling passed twice with the same loaded engines.'

first_call=$(ac_mark)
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
focused=$(ac_mark)
if trigger "$keepass_pid" || [[ $(<"$scratch/reply") != "off in ${class##*.}" ]]; then
    fail 'KeePassXC did not produce its Blocklist notice.'
fi
# A Blocklisted app stops before any node is read, so this is stricter than
# ac_check_private. The first read runs from before the launch to now, so gram may make
# no call to the app at any time in this step. Once it has focus, gram may only set up
# the event watch that dismisses its notice, and call no application.
calls=$(ac_calls "$first_call" "$keepass_pid")
if [[ -n $calls ]]; then
    fail 'gram made an accessibility call to KeePassXC.'
fi
calls=$(ac_calls "$focused")
ac_check_setup_only "$calls" 'KeePassXC'
printf '%s\n' "$blocked_label refused with its Blocklist notice; gram made no call to it."
