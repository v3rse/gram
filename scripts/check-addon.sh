#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/development.md, section 5).
# Live check for gram's fcitx5 add-on and Apply-and-undo (GRAM-29).
#
# From an Omarchy session:
#   cargo build --locked -p gram
#   cmake -S addon -B target/addon -G Ninja && cmake --build target/addon
#   scripts/check-addon.sh target/debug/gram target/addon
#
# Needs GTK3 headers, fcitx5, Hyprland, a private headless parent compositor (see
# scripts/lib/private-session.sh), wtype, grim, at-spi2-core, dbus, gdbus, jq and cc.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# It runs a private session that cannot reach yours, with its own D-Bus, accessibility
# bus and fcitx5, so nothing opens on your desktop and your fcitx5 is never touched.
# Set GRAM_CHECK_SHOT=<file.png> to keep a screenshot of the change-list card.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/check-logs.sh"

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        qa_log_tails 20 >&2 2>/dev/null || true
        qa_addon_bus_tail 15 >&2 2>/dev/null || true
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    addon=$(realpath -- "${2:-target/addon}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    [[ -f $addon/libgramaddon.so && -f $addon/gram.conf ]] ||
        fail 'Build the add-on first: cmake -S addon -B target/addon -G Ninja && cmake --build target/addon.'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$addon"
fi
shift
scratch=$1
gram=$2
addon=$3
ps_begin "$scratch"
ps_stage_local_model

# A stopped daemon must never be left that way, even when the run fails.
paused_daemon=
addon_cleanup() {
    if [[ -n $paused_daemon ]]; then
        kill -CONT "$paused_daemon" 2>/dev/null || true
    fi
    ps_cleanup
}
trap addon_cleanup EXIT

# The add-on loads from the private data dir, through an absolute Library path.
mkdir -p "$XDG_DATA_HOME/fcitx5/addon"
cp "$addon/gram.conf" "$XDG_DATA_HOME/fcitx5/addon/gram.conf"

cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
-- What Setup installs later (GRAM-41): surfaces appear without the compositor's fade.
hl.layer_rule({ name = "gram_status", match = { namespace = "gram-status" }, no_anim = true })
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
# GTK reports no focus without a keyboard.
ps_start_keyboard
ps_start_a11y

ps_spawn fcitx5 --disable clipboard,notificationitem,superwhisper >"$scratch/fcitx5.log" 2>&1
gdbus wait --session --timeout=15 org.gram.Addon ||
    fail 'fcitx5 did not load the gram add-on.'
# Record the add-on traffic in the private directory. Failure output uses headers only.
ps_spawn stdbuf -oL dbus-monitor --session "destination='org.gram.Addon'" "interface='org.gram.Addon3'" \
    >"$scratch/addon-bus" 2>&1

cc -x c - -o "$scratch/gram-addon-gtk" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <stdio.h>
#include <string.h>
#include <gtk/gtk.h>

// Logs every text change and every key the app itself receives.
static FILE *texts, *keys;

static void changed(GtkEditable *entry, gpointer unused) {
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
}

static gboolean key_press(GtkWidget *window, GdkEventKey *event, gpointer unused) {
    const char *name = gdk_keyval_name(event->keyval);
    if (name && !strcmp(name, "Shift_L")) return FALSE;
    fprintf(keys, "%s%s\n", (event->state & GDK_CONTROL_MASK) ? "ctrl+" : "", name ? name : "?");
    fflush(keys);
    return FALSE;
}

int main(int argc, char **argv) {
    texts = fopen(argv[1], "w");
    keys = fopen(argv[2], "w");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram addon fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 600, 200);
    GtkWidget *entry = gtk_entry_new();
    gtk_widget_set_valign(entry, GTK_ALIGN_CENTER);
    gtk_entry_set_text(GTK_ENTRY(entry), "teh dog and recieve it");
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
    g_signal_connect(entry, "changed", G_CALLBACK(changed), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(key_press), NULL);
    gtk_container_add(GTK_CONTAINER(window), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    gtk_main();
    return 0;
}
C

export GRAM_LOG=trace
ps_spawn env GRAM_TRACE_SURFACES=1 "$gram" daemon >"$scratch/gram.log" 2>&1
daemon_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram

fixture_pid=
new_fixture() {
    [[ -z $fixture_pid ]] || ps_stop "$fixture_pid"
    ps_spawn "$scratch/gram-addon-gtk" "$scratch/texts" "$scratch/keys"
    fixture_pid=$PS_PID
    for attempt in {1..100}; do
        if ps_hyprctl -j activewindow | jq -e --argjson pid "$fixture_pid" '.pid == $pid' >/dev/null 2>&1; then
            break
        fi
        sleep 0.1
    done
    ps_hyprctl -j activewindow | jq -e --argjson pid "$fixture_pid" '.pid == $pid' >/dev/null 2>&1 ||
        fail 'The fixture never acquired focus in the private compositor.'
    # fcitx5 must have the field's input context before keys can be caught.
    for attempt in {1..100}; do
        if gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
            --method org.gram.Addon3.CanCatch 2>"$scratch/addon-error" | rg -q 'true'; then
            return
        fi
        sleep 0.1
    done
    fail 'The add-on never saw a focused input context in the fixture.'
}

last_text() { tail -n 1 "$scratch/texts"; }
text_count() { wc -l < "$scratch/texts"; }
# The compositor drops the first key of each new virtual keyboard, so every call starts
# with a throwaway Shift tap that the fixture's key log ignores.
keys() { wtype -k Shift_L -s 150 "$@"; sleep 0.4; }
ctrl_z() { keys -M ctrl -k z -m ctrl; }
fix() {
    undo_before=$(held Undo)
    "$gram" trigger fix >"$scratch/reply" 2>&1 || fail 'Fix failed.'
}
wait_for_text() {
    for attempt in {1..30}; do
        [[ $(last_text) == "$1" ]] && return
        sleep 0.1
    done
    fail 'The add-on fixture did not reach the expected field state.'
}
# The daemon prints "capture: held [..]" only once the add-on has armed those keys.
held() { # held KEY: how often gram has armed a set that holds KEY
    local count
    count=$(rg -c "^capture: held .*\b$1\b" "$scratch/gram.log" || true)
    echo "${count:-0}"
}
wait_held() { # wait_held KEY BEFORE: gram armed KEY again since BEFORE
    for _ in {1..200}; do
        (( $(held "$1") > $2 )) && return
        sleep 0.02
    done
    fail "gram never held $1."
}
wait_for_undo_arm() { wait_held Undo "$undo_before"; }

fixed='The dog and receive it'
original='teh dog and recieve it'

# The add-on version matches the file the daemon was built against.
new_fixture
version=$(gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
    --method org.gram.Addon3.Version 2>"$scratch/addon-error" | cut -d "'" -f2)
[[ $version == "$(<"$(dirname "$0")/../addon/VERSION")" ]] ||
    fail 'Unexpected add-on version.'

# 0. Optional screenshot of the card. Rendering is slow on a loaded machine, so wait
# for it; the flash lasts 4 s.
if [[ -n ${GRAM_CHECK_SHOT:-} ]]; then
    fix
    wait_for_text "$fixed"
    sleep 2.2
    grim "$GRAM_CHECK_SHOT"
    sleep 2
    new_fixture
fi

# 1. Another bus client cannot clear or replace the daemon's key capture.
fix
wait_for_text "$fixed"
wait_for_undo_arm
reply=$(gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
    --method org.gram.Addon3.Arm '[]' 0 2>"$scratch/addon-error")
[[ $reply == "((false, 'unauthorized caller'),)" ]] || fail 'An unauthorized Arm did not return the expected refusal.'
echo 'An unauthorized Arm was refused.'
reply=$(gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
    --method org.gram.Addon3.FocusedContext 2>"$scratch/addon-error")
[[ $reply == "((false, 'unauthorized caller', false, false, uint32 0, uint32 0),)" ]] ||
    fail 'An unauthorized FocusedContext did not return the expected refusal.'

# 2. Ctrl+Z inside the window puts the original back in one step; the app never sees the key.
before=$(text_count)
ctrl_z
wait_for_text "$original"
(( $(text_count) - before == 1 )) || fail 'Undo took more than one write.'
! rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z reached the app inside the undo window.'
echo 'Ctrl+Z inside 4 s restored the original in one step and stayed out of the app.'

# 3. After the deadline, Ctrl+Z reaches the app even if the daemon cannot disarm.
new_fixture
fix
wait_for_text "$fixed"
wait_for_undo_arm
paused_daemon=$daemon_pid
kill -STOP "$paused_daemon"
ctrl_z
! rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z reached the app before the add-on deadline.'
sleep 4
ctrl_z
rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z did not reach the app while the daemon was paused.'
[[ $(last_text) == "$fixed" ]] || fail 'gram changed the text after the undo window.'
kill -CONT "$paused_daemon"
paused_daemon=
echo 'Ctrl+Z after 4 s reached the app with the daemon paused.'

# 4. Esc closes the flash without undoing and without reaching the app.
new_fixture
fix
wait_for_text "$fixed"
wait_for_undo_arm
keys -k Escape
! rg -q 'Escape' "$scratch/keys" || fail 'Esc reached the app while the flash was open.'
[[ $(last_text) == "$fixed" ]] || fail 'Esc changed the text.'
ctrl_z
rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z was still caught after Esc closed the flash.'
[[ $(last_text) == "$fixed" ]] || fail 'Ctrl+Z after Esc changed the text.'
echo 'Esc closed the flash, stayed out of the app, and released Ctrl+Z.'

# 5. Outside a gram surface every key passes through.
new_fixture
ctrl_z
keys -k Escape
rg -q 'ctrl\+z' "$scratch/keys" && rg -q 'Escape' "$scratch/keys" ||
    fail 'Keys did not reach the app with no gram surface open.'
echo 'With no surface open, Ctrl+Z and Esc reached the app.'

# 6. Undo refuses when the field no longer holds gram's text.
new_fixture
fix
wait_for_text "$fixed"
wait_for_undo_arm
keys -k End -k x
typed=$(last_text)
[[ $typed == "${fixed}x" ]] || fail 'The fixture did not take typing.'
ctrl_z
! rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z reached the app while gram refused undo.'
[[ $(last_text) == "$typed" ]] || fail 'Undo overwrote text typed after the Apply.'
echo 'Undo did nothing after the user typed.'
