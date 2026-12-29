#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/development.md, section 5).
# Live check for GRAM-30 (flow guards and notices). Needs the user's Omarchy laptop.
# From an Omarchy session: cargo build --locked -p gram
# Then run scripts/check-flow-guards.sh target/debug/gram.
# Needs GTK3 headers, Hyprland, a private headless parent compositor (see
# scripts/lib/private-session.sh), wtype, grim, ImageMagick, Tesseract,
# at-spi2-core, dbus, gdbus, jq, rg and cc.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# It runs a private session that cannot reach yours, so nothing opens on your desktop.
# Checks the rendered notices, repeated Fix requests, and typing during a slow Fix.
# GRAM_CHECK_SHOT can save a PNG of the "Text changed" capsule.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/check-logs.sh"

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        qa_log_tails 20 >&2 2>/dev/null || true
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram"
fi
shift
scratch=$1
gram=$2
ps_begin "$scratch"
ps_stage_local_model

cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  misc = { disable_hyprland_logo = true, force_default_wallpaper = 0 },
})
hl.layer_rule({ name = "gram_status", match = { namespace = "gram-status" }, no_anim = true })
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y

cc -x c - -o "$scratch/gram-flow-gtk" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <string.h>
#include <gtk/gtk.h>
#include <glib/gstdio.h>

static void check_typed_text(GtkEditable *entry, gpointer marker) {
    const char *text = gtk_entry_get_text(GTK_ENTRY(entry));
    if (strcmp(text, "teh quick fox while gram waited") == 0) {
        g_file_set_contents(marker, "", 0, NULL);
    } else {
        g_unlink(marker);
    }
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "typo";
    if (strcmp(mode, "blocked") == 0) g_set_prgname("org.keepassxc.KeePassXC");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram flow fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 300, 80);
    if (strcmp(mode, "label") == 0) {
        gtk_container_add(GTK_CONTAINER(window), gtk_label_new("No field in this window"));
    } else {
        GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        GtkWidget *entry = gtk_entry_new();
        gtk_widget_set_margin_start(box, 24);
        gtk_widget_set_margin_top(box, 24);
        gtk_widget_set_halign(entry, GTK_ALIGN_START);
        gtk_widget_set_size_request(entry, 320, -1);
        gtk_entry_set_text(GTK_ENTRY(entry), strcmp(mode, "clean") == 0 ? "The quick fox." : "teh quick fox");
        if (strcmp(mode, "slow") == 0 && argc > 2) {
            g_signal_connect(entry, "changed", G_CALLBACK(check_typed_text), argv[2]);
        }
        gtk_box_pack_start(GTK_BOX(box), entry, FALSE, FALSE, 0);
        gtk_container_add(GTK_CONTAINER(window), box);
        gtk_widget_show_all(window);
        gtk_widget_grab_focus(entry);
    }
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_main();
    return 0;
}
C

start_gram() {
    ps_spawn env GRAM_TEST_FIX_DELAY_MS=$1 GRAM_LOG=trace "$gram" daemon >"$scratch/gram.log" 2>&1
    gram_pid=$PS_PID
    gdbus wait --session --timeout=60 org.gram.Gram
}

start_gram 0

wait_for_window() {
    for attempt in {1..100}; do
        if ps_hyprctl -j activewindow | jq -e --argjson pid "$1" '.pid == $pid' >/dev/null 2>&1; then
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
    qa_assert_no_field_text -e 'quick fox' "$scratch/reply"
    return "$status"
}

launch() {
    ps_spawn "$scratch/gram-flow-gtk" "$@"
    fixture_pid=$PS_PID
}

ocr_capsule() {
    # Try without -trim first (on an empty dark workspace -fuzz 12% -trim eats the dark
    # capsule surface itself), then fall back to the trimmed crop for larger layers.
    (magick -limit thread 1 "$scratch/capsule.png" -shave 4x2 -resize 400% \
        -colorspace gray -negate -bordercolor white -border 20 png:- 2>/dev/null |
        OMP_THREAD_LIMIT=1 tesseract stdin stdout --psm 7 2>/dev/null) || true
    (magick -limit thread 1 "$scratch/capsule.png" -fuzz 12% -trim +repage -shave 8x3 -resize 400% \
        -colorspace gray -negate -bordercolor white -border 20 png:- 2>/dev/null |
        OMP_THREAD_LIMIT=1 tesseract stdin stdout --psm 7 2>/dev/null) || true
}

check_capsule() {
    local geometry
    sleep 0.4 # Let the capsule finish its entrance animation.
    for attempt in {1..15}; do
        if geometry=$(ps_hyprctl -j layers | jq -er '
            [.. | objects | select(.namespace? == "gram-status")] | first |
            select(.w > 0 and .h > 0) | "\(.x),\(.y) \(.w)x\(.h)"'
        ) && grim -g "$geometry" "$scratch/capsule.png" &&
            ocr_capsule | rg -F -- "$1" >/dev/null; then
            return
        fi
        sleep 0.1
    done
    fail "The rendered capsule did not say \"$1\"."
}

launch clean
if ! trigger "$fixture_pid" || [[ $(<"$scratch/reply") != 'Nothing to fix' ]]; then
    fail 'Clean text did not produce "Nothing to fix".'
fi
check_capsule 'Nothing to fix'
# The notice has a 5 s life. A new trigger right away must still work (it dismisses it).
launch typo
trigger "$fixture_pid" || fail 'A trigger during the notice did not run.'
[[ $(<"$scratch/reply") == '1 fixed' ]] || fail 'The typo entry did not get one correction.'
printf '%s\n' 'Nothing to fix and an immediate follow-up Fix passed.'

launch label
if trigger "$fixture_pid" || [[ $(<"$scratch/reply") != 'No text field here' ]]; then
    fail 'A window without a field did not say "No text field here".'
fi
check_capsule 'No text field here'
printf '%s\n' 'Window without a field says "No text field here".'

ps_hyprctl dispatch 'hl.dsp.focus({ workspace = 2 })' >/dev/null
ps_hyprctl -j activewindow | jq -e 'length == 0' >/dev/null ||
    fail 'Expected an empty private workspace.'
if "$gram" trigger fix >"$scratch/reply" 2>&1 || [[ $(<"$scratch/reply") != 'No text field here' ]]; then
    fail 'The desktop without a window did not say "No text field here".'
fi
qa_assert_no_field_text -e 'quick fox' "$scratch/reply"
check_capsule 'No text field here'
printf '%s\n' 'The empty workspace says "No text field here".'

sleep 6
launch typo
trigger "$fixture_pid" || fail 'gram did not answer after its notices faded.'
printf '%s\n' 'gram answers after the notices faded.'

launch blocked
wait_for_window "$fixture_pid"
class=$(ps_hyprctl -j activewindow | jq -er --argjson pid "$fixture_pid" 'select(.pid == $pid) | .class')
if trigger "$fixture_pid" || [[ $(<"$scratch/reply") != "off in ${class##*.}" ]]; then
    fail 'The Blocklist notice did not use the friendly app name.'
fi
printf '%s\n' 'The Blocklist notice showed the friendly app name.'

# Restart just this daemon with a cancellable delay after the field is read.
ps_stop "$gram_pid"
start_gram 2400

wait_for_snapshot() {
    local count
    for attempt in {1..100}; do
        count=$(rg -c -F 'gram test: Fix snapshot ready' "$scratch/gram.log") || true
        if (( count >= $1 )); then return; fi
        sleep 0.02
    done
    fail 'The debug daemon did not reach the correction delay.'
}

launch typo
wait_for_window "$fixture_pid"
"$gram" trigger fix >"$scratch/first-reply" 2>&1 &
first_fix=$!
wait_for_snapshot 1
trigger "$fixture_pid" || fail 'The second Fix request did not run.'
if ! wait "$first_fix" || [[ $(<"$scratch/first-reply") != '1 fixed' ]]; then
    fail 'The first Fix request lost its result.'
fi
qa_assert_no_field_text -e 'quick fox' "$scratch/first-reply"
[[ $(<"$scratch/reply") == '1 fixed' ]] || fail 'The second Fix did not share the result.'
trigger "$fixture_pid" || fail 'Fix during the Undo window failed.'
[[ $(<"$scratch/reply") == '1 fixed' ]] || fail 'Fix during the Undo window lost the result.'
[[ $(rg -c -F 'gram test: Fix snapshot ready' "$scratch/gram.log") == 1 ]] ||
    fail 'A repeated Fix started another check.'
printf '%s\n' 'Repeated Fix requests share one check and one result.'

launch slow "$scratch/new-text-kept"
wait_for_window "$fixture_pid"
address=$(ps_hyprctl -j activewindow | jq -er --argjson pid "$fixture_pid" 'select(.pid == $pid) | .address')
"$gram" trigger fix >"$scratch/reply" 2>&1 &
slow_fix=$!
wait_for_snapshot 2
ps_hyprctl dispatch "hl.dsp.focus({ window = \"address:$address\" })" >/dev/null
wait_for_window "$fixture_pid"
# A fresh virtual keyboard can lose its first key. Start with a Shift tap.
wtype -k Shift_L -s 100 -k End ' while gram waited'
if wait "$slow_fix" || [[ $(<"$scratch/reply") != 'Text changed. Press again.' ]]; then
    fail 'Typing during Fix did not produce "Text changed. Press again.".'
fi
[[ -f $scratch/new-text-kept ]] || fail 'The GTK entry did not keep the new text.'
qa_assert_no_field_text -e 'quick fox' -e 'while gram waited' "$scratch/reply" "$scratch/first-reply"
check_capsule 'Text changed. Press again.'
if [[ -n ${GRAM_CHECK_SHOT:-} ]]; then
    cp -- "$scratch/capsule.png" "$GRAM_CHECK_SHOT"
fi
printf '%s\n' 'Typing during a slow Fix shows "Text changed. Press again." and keeps the new text.'
