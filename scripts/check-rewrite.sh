#!/usr/bin/env bash
# Live check for GRAM-36 (Rewrite with an OpenAI-compatible Provider).
#
# From an Omarchy session:
#   cargo build --locked -p gram
#   cmake -S addon -B target/addon -G Ninja && cmake --build target/addon
#   scripts/check-rewrite.sh target/debug/gram target/addon
#
# Needs GTK3 headers, fcitx5, Hyprland, sway (the private headless parent, see
# scripts/lib/private-session.sh), wtype, grim, at-spi2-core, dbus, gdbus, jq,
# python3 and cc. The script takes the shared desktop lock itself; don't wrap it.
# It runs a private headless Hyprland with its own D-Bus, accessibility bus and
# fcitx5, so nothing opens in your session. A stub OpenAI-compatible server
# (scripts/fixtures/stub-openai.py) plays the Provider; the real-model timing run is
# `cargo run --release --example gram36_local_timing -p gram -- <endpoint>`.
# STATUS: written but not yet run end to end. On the laptop where it was written, the
# private parent (sway 1.12) offers xdg_wm_base v5 and Hyprland's nested backend needs v6,
# so the private Hyprland did not start. The stub and the Rust tests cover the same
# flow; run this once a working parent compositor is available.
# GRAM_CHECK_SHOT_DIR=<dir> keeps screenshots of the streaming orb and the card.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
: "${PS_PARENT_CMD:=env WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c /dev/null}"
export PS_PARENT_CMD

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        for log in gram.log keys texts stub.log; do
            { echo "-- $log (tail)"; tail -15 "$scratch/$log"; } >&2 2>/dev/null || true
        done
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    addon=$(realpath -- "${2:-target/addon}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    [[ -f $addon/libgramaddon.so && -f $addon/gram.conf ]] ||
        fail 'Build the add-on first: cmake -S addon -B target/addon -G Ninja && cmake --build target/addon.'
    shots=${GRAM_CHECK_SHOT_DIR:-}
    [[ -z $shots ]] || { mkdir -p "$shots"; shots=$(realpath -- "$shots"); }
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$addon" "$shots"
fi
shift
scratch=$1
gram=$2
addon=$3
shots=$4
ps_begin "$scratch"
paused=
# A stopped daemon would ignore the cleanup signal.
trap '[[ -z $paused ]] || kill -CONT "$paused" 2>/dev/null; ps_cleanup' EXIT
# The key lives only in the environment of the stub and the daemon.
key=live-check-key-not-for-logs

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
sleep 1
ps_assert_headless
# GTK reports no focus without a keyboard. A lock key keeps the other keys unmodified.
# It stays for the whole run, like ps_start_keyboard.
ps_spawn wtype -P Scroll_Lock -s 3600000 >/dev/null 2>&1
ps_start_a11y

# The add-on loads from the private data dir, through an absolute Library path.
mkdir -p "$XDG_DATA_HOME/fcitx5/addon"
cp "$addon/gram.conf" "$XDG_DATA_HOME/fcitx5/addon/gram.conf"
ps_spawn fcitx5 --disable clipboard,notificationitem,superwhisper >"$scratch/fcitx5.log" 2>&1
gdbus wait --session --timeout=15 org.gram.Addon || fail 'fcitx5 did not load the gram add-on.'

# The Provider stub and the daemon's settings.
ps_spawn env GRAM_STUB=1 python3 "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/fixtures/stub-openai.py" \
    "$scratch/stub-port" "$scratch/stub.log" "$key"
for _ in {1..50}; do [[ -s $scratch/stub-port ]] && break; sleep 0.1; done
[[ -s $scratch/stub-port ]] || fail 'The Provider stub did not start.'
mkdir -p "$XDG_CONFIG_HOME/gram"
cat > "$XDG_CONFIG_HOME/gram/config.toml" <<TOML
[rewrite]
provider = "llama_cpp"
endpoint = "http://127.0.0.1:$(<"$scratch/stub-port")/v1"
model = "stub-model"
TOML
last_tone_file=$XDG_STATE_HOME/gram/last-tone

cc -x c - -o "$scratch/gram-rewrite-gtk" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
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
    gtk_window_set_title(GTK_WINDOW(window), "gram rewrite fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 600, 200);
    GtkWidget *entry = gtk_entry_new();
    gtk_widget_set_valign(entry, GTK_ALIGN_CENTER);
    gtk_entry_set_text(GTK_ENTRY(entry), argv[3]);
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

export GRAM_TRACE_SURFACES=1 GRAM_LLAMA_CPP_API_KEY=$key
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
daemon_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram

fixture_pid=
new_fixture() {
    [[ -z $fixture_pid ]] || ps_stop "$fixture_pid"
    ps_spawn "$scratch/gram-rewrite-gtk" "$scratch/texts" "$scratch/keys" "$1"
    fixture_pid=$PS_PID
    for _ in {1..100}; do
        ps_hyprctl -j activewindow | jq -e --argjson pid "$fixture_pid" '.pid == $pid' >/dev/null 2>&1 && break
        sleep 0.1
    done
    ps_hyprctl -j activewindow | jq -e --argjson pid "$fixture_pid" '.pid == $pid' >/dev/null 2>&1 ||
        fail 'The fixture never acquired focus in the private compositor.'
    for _ in {1..100}; do
        gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
            --method org.gram.Addon3.CanCatch | rg -q 'true' && return
        sleep 0.1
    done
    fail 'The add-on never saw a focused input context in the fixture.'
}

last_text() { tail -n 1 "$scratch/texts"; }
text_count() { wc -l < "$scratch/texts"; }
# The compositor drops the first key of each new virtual keyboard, so every call starts
# with a throwaway Shift tap that the fixture's key log ignores.
keys() { wtype -k Shift_L -s 150 "$@"; sleep 0.4; }
rewrite() { "$gram" trigger rewrite >"$scratch/reply" 2>&1 || fail "Rewrite failed: $(<"$scratch/reply")"; }
surfaces() {
    local count
    count=$(rg -c "^surface: $1\$" "$scratch/gram.log" || true)
    echo "${count:-0}"
}
wait_surface() {
    # wait_surface LABEL BEFORE: LABEL appears more often than BEFORE times.
    for _ in {1..200}; do
        (( $(surfaces "$1") > $2 )) && return
        sleep 0.05
    done
    fail "No '$1' surface appeared."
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
wait_for_text() {
    for _ in {1..40}; do
        [[ $(last_text) == "$1" ]] && return
        sleep 0.1
    done
    fail "Expected the field to read '$1', found '$(last_text)'."
}
shot() { [[ -z $shots ]] || grim "$shots/$1.png"; }
stub_tones() { sed -n 's/^tone=\([A-Za-z]*\) key=ok stream=True$/\1/p' "$scratch/stub.log" | tr '\n' ' '; }

original='teh dog and recieve it'

# The same saved connection and key must lead to the local download offer
# in the tester. Dismiss it without consenting to a download.
if [[ $("$gram" build-info) == local-only ]]; then
    new_fixture "$original"
    rewrite
    wait_surface 'Rewrite ready' 0
    wait_held Enter 0
    shot rewrite-offer
    keys -k Escape
    [[ ! -s $scratch/stub.log ]] || fail 'The tester contacted the saved Rewrite provider.'
    [[ $(last_text) == "$original" ]] || fail 'Dismissing the offer changed the field.'
    echo 'Tester offered the local model and left the saved provider unused.'
    exit 0
fi

# 1. The first Rewrite streams a Concise card; the key is sent; Esc closes it, text unchanged.
new_fixture "SLOW $original"
streaming=$(surfaces 'Rewrite streaming')
ready=$(surfaces 'Rewrite ready')
escape=$(held Escape)
rewrite
wait_surface 'Rewrite streaming' "$streaming"
sleep 1
shot rewrite-streaming
wait_surface 'Rewrite ready' "$ready"
shot rewrite-ready
[[ $(stub_tones) == 'Concise ' ]] || fail "Expected a Concise request, saw: $(stub_tones)"
rg -q 'key=bad' "$scratch/stub.log" && fail 'The daemon sent the wrong key.'
echo 'First Rewrite streamed with Concise and the key from GRAM_LLAMA_CPP_API_KEY.'
wait_held Escape "$escape"
keys -k Escape
! rg -q 'Escape' "$scratch/keys" || fail 'Esc reached the app while the card was open.'
[[ $(last_text) == "SLOW $original" ]] || fail 'Esc changed the text.'
keys -k Escape
rg -q 'Escape' "$scratch/keys" || fail 'Esc did not reach the app after the card closed.'
echo 'Esc closed the card, left the text alone, then reached the app.'

# 2. The Rewrite key again, and Tab, move to the next Tone; Enter replaces; Ctrl+Z restores.
new_fixture "$original"
: > "$scratch/stub.log"
ready=$(surfaces 'Rewrite ready')
rewrite
wait_surface 'Rewrite ready' "$ready"
ready=$(surfaces 'Rewrite ready')
rewrite
wait_surface 'Rewrite ready' "$ready"
ready=$(surfaces 'Rewrite ready')
keys -k Tab
! rg -q 'Tab' "$scratch/keys" || fail 'Tab reached the app while the card was open.'
wait_surface 'Rewrite ready' "$ready"
[[ $(stub_tones) == 'Concise Friendly Formal ' ]] || fail "Tone order was: $(stub_tones)"
[[ $(<"$last_tone_file") == Formal ]] || fail 'The last Tone was not stored.'
echo 'Re-press and Tab moved Concise, Friendly, Formal; Formal is remembered.'
shot rewrite-formal
before=$(text_count)
undo=$(held Undo)
keys -k Return
wait_for_text '[Formal] the dog and receive it'
(( $(text_count) - before == 1 )) || fail 'Enter took more than one write.'
! rg -q 'Return' "$scratch/keys" || fail 'Enter reached the app.'
sleep 1
shot rewritten
rg -q '^surface: Rewritten$' "$scratch/gram.log" || fail 'No "Rewritten" surface.'
wait_held Undo "$undo"
keys -M ctrl -k z -m ctrl
wait_for_text "$original"
! rg -q 'ctrl\+z' "$scratch/keys" || fail 'Ctrl+Z reached the app inside the undo window.'
echo 'Enter replaced the text in one write; Ctrl+Z inside 4 s restored the original.'

# 3. A later Rewrite, in a new field, starts with the last-used Tone.
new_fixture "$original"
: > "$scratch/stub.log"
ready=$(surfaces 'Rewrite ready')
rewrite
wait_surface 'Rewrite ready' "$ready"
[[ $(stub_tones) == 'Formal ' ]] || fail "The remembered Tone was not used: $(stub_tones)"
echo 'The next Rewrite, in a new field, started with the last-used Tone (Formal).'
keys -k Escape

# 4. A Provider error shows its reason in the error capsule and changes nothing.
new_fixture "ERR401 $original"
rewrite
for _ in {1..100}; do rg -q '^surface: Rewrite authentication failed' "$scratch/gram.log" && break; sleep 0.05; done
rg -q '^surface: Rewrite authentication failed' "$scratch/gram.log" || fail 'No authentication error was shown.'
shot rewrite-error
[[ $(last_text) == "ERR401 $original" ]] || fail 'An error changed the text.'
echo 'A 401 showed "Rewrite authentication failed" and left the text alone.'
sleep 5.5

# 5. The key lease: with the daemon hung mid-request, keys return to the app after the lease.
new_fixture "HANG $original"
waiting=$(surfaces 'Rewrite waiting')
escape=$(held Escape)
rewrite
wait_surface 'Rewrite waiting' "$waiting"
wait_held Escape "$escape"
kill -STOP "$daemon_pid"
paused=$daemon_pid
keys -k Escape
! rg -q 'Escape' "$scratch/keys" || fail 'Esc reached the app before the lease ended.'
sleep 31
keys -k Escape
rg -q 'Escape' "$scratch/keys" || fail 'Esc did not reach the app after the lease ended with the daemon hung.'
kill -CONT "$paused"
paused=
echo 'With the daemon hung, Esc was caught for under 30 s, then went back to the app.'

# 6. Nothing reached the log but surface labels.
! rg -q "$key|dog and receive" "$scratch/gram.log" || fail 'The log holds the key or field text.'
echo 'The daemon log holds neither the key nor field text.'
echo PASS
