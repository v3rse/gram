#!/usr/bin/env bash
# Build with cargo build --locked -p gram.
# Then run scripts/check-settings.sh target/debug/gram.
# Needs Hyprland (Lua config), labwc, grim, jq, rg, at-spi2-core, dbus, wtype, wlrctl,
# ImageMagick and Python GI with Atspi. labwc is the private headless parent compositor (see
# scripts/lib/private-session.sh).
# Keep this profile model-free to exercise Quiet hints and explicit download consent.
# check-always-on.sh covers positive hint counts with staged Local AI files.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# It runs a private session that cannot reach yours, and a private XDG_CONFIG_HOME and
# XDG_DATA_HOME, so it never touches your config or launcher entries.
# GRAM_CHECK_SHOTS=<dir> keeps screenshots of the Settings window there.
# The script finds every control through AT-SPI (role, name and extents), so a layout change
# cannot move a click off its target. Pixel probes stay for what the user sees (colours), but
# the points come from those extents too.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        {
            [[ -n ${gram_pid:-} ]] && ps -fp "$gram_pid"
            echo '-- clients'
            ps_hyprctl -j clients
            tail -v -n 20 "$scratch"/{labwc,hyprland,gram}.log "$XDG_STATE_HOME/gram/gram.log"
        } >&2 2>/dev/null || true
    fi
    exit 1
}
pass() { printf 'ok: %s\n' "$*"; }

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    repo=$(dirname -- "$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")")
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$repo"
fi
shift
scratch=$1
gram=$2
repo=$3
shots=${GRAM_CHECK_SHOTS:-}
[[ -z $shots ]] || mkdir -p "$shots"
ps_begin "$scratch"
config=$XDG_CONFIG_HOME/gram/config.toml

# Lua config, like Omarchy's. The binds are the lines Settings offers to copy; the Fix
# chords run the real binary so a keypress exercises the configured shortcut end to end.
mkdir -p "$scratch/hypr"
ln -sf "$gram" "$scratch/gram"
cat > "$scratch/hypr/hyprland.lua" <<LUA
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  animations = { enabled = false },
  -- As Omarchy sets it: a raised window takes focus.
  misc = { focus_on_activate = true, disable_hyprland_logo = true, force_default_wallpaper = 0 },
  input = { resolve_binds_by_sym = true },
})
hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("$scratch/gram trigger fix >$scratch/fix-shortcut.log 2>&1"), { description = "gram fix" })
hl.bind("SUPER + SHIFT + PERIOD", hl.dsp.exec_cmd("true"), { description = "gram review" })
hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("true"), { description = "gram rewrite" })
hl.bind("SUPER + COMMA", hl.dsp.exec_cmd("$scratch/gram trigger fix >$scratch/fix-shortcut.log 2>&1"), { description = "gram fix custom" })
LUA
# Aquamarine needs a GPU allocator even when Hyprland uses a headless output. A private
# headless labwc supplies it without Hyprland connecting to your Wayland socket.
command -v labwc >/dev/null || fail 'labwc is required to provide a private Wayland socket.'
ulimit -c 0
mkdir "$scratch/labwc"
printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
ps_start_hyprland "$scratch/hypr/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
# A persistent virtual pointer, so Hyprland advertises wl_pointer to Rune.
cc -x c - -o "$scratch/hold-pointer" -lwayland-client <<'C'
#include <string.h>
#include <wayland-client.h>
static const struct wl_interface zwlr_vp_iface = {
    "zwlr_virtual_pointer_v1", 2, 0, NULL, 0, NULL,
};
static const struct wl_interface *create_types[] = { &wl_seat_interface, &zwlr_vp_iface };
static const struct wl_message mgr_requests[] = {
    { "create_virtual_pointer", "?on", create_types },
};
static const struct wl_interface zwlr_vp_mgr_iface = {
    "zwlr_virtual_pointer_manager_v1", 2, 1, mgr_requests, 0, NULL,
};
static struct wl_proxy *mgr = NULL;
static void reg_global(void *d, struct wl_registry *r, uint32_t id, const char *iface, uint32_t ver) {
    (void)d;
    if (strcmp(iface, zwlr_vp_mgr_iface.name) == 0)
        mgr = wl_registry_bind(r, id, &zwlr_vp_mgr_iface, ver < 2 ? ver : 2);
}
static void reg_remove(void *d, struct wl_registry *r, uint32_t id) { (void)d; (void)r; (void)id; }
static const struct wl_registry_listener reg_listener = { reg_global, reg_remove };
int main(void) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return 1;
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!mgr) return 2;
    struct wl_proxy *vp = wl_proxy_marshal_flags(
        mgr, 0, &zwlr_vp_iface, wl_proxy_get_version(mgr), 0, NULL, NULL);
    if (!vp) return 3;
    wl_display_roundtrip(dpy);
    while (wl_display_dispatch(dpy) != -1) {}
    return 0;
}
C
ps_spawn "$scratch/hold-pointer"
sleep 0.2
ps_start_a11y

# BEGIN HELPERS
settings_windows() { ps_hyprctl -j clients | jq '[.[] | select(.class == "gram")] | length'; }
window_count() { settings_windows; }
window_id() { ps_hyprctl -j clients | jq -r '[.[] | select(.class == "gram")][0].stableId'; }
window_address() { ps_hyprctl -j clients | jq -r '[.[] | select(.class == "gram")][0].address'; }
active_is() { [[ $(active_class) == "$1" ]]; }
active_class() { ps_hyprctl -j activewindow | jq -r '.class // ""'; }
windows_are() { [[ $(window_count) == "$1" ]]; }
shot() { [[ -z $shots ]] || grim "$shots/$1.png"; }
gram_at() { # gram_at DX DY: a point in the Settings window, as X,Y
    ps_hyprctl -j clients | jq -r --argjson dx "$1" --argjson dy "$2" \
        '[.[] | select(.class == "gram")][0] | "\(.at[0] + $dx),\(.at[1] + $dy)"'
}
shot_window() { # shot_window NAME: the Settings window only
    [[ -z $shots ]] || grim -g "$(gram_at 0 0) 980x760" "$shots/$1.png"
}
wait_until() { # wait_until DESCRIPTION COMMAND...: retry for 40 s
    local what=$1; shift
    local deadline=$((SECONDS + 40))
    while ((SECONDS < deadline)); do "$@" >/dev/null 2>&1 && return 0; sleep 0.1; done
    shot "timeout-$(tr -c 'a-z0-9' - <<<"$what")"
    fail "Timed out waiting for: $what"
}
config_has() { rg -q -- "$1" "$config" 2>/dev/null; }

# One AT-SPI lookup: a11y_node ROLE NAME [N] prints "X Y W H CHECKED" for the Nth node with that
# role and name (an empty NAME matches any name), in window coordinates, like gram_at.
# Exit status 1: the whole tree was read and the node is not there. Status 2: the app or the
# tree could not be read (it can change while a page is being rendered). Wait for a node with
# wait_until, which retries both.
cat > "$scratch/atspi-node.py" <<'PY'
import sys

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

pid, role, name, nth = int(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4])
focused = sys.argv[5] == "focused"


def walk(node):
    yield node
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield from walk(child)


try:
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is None or app.get_process_id() != pid:
            continue
        seen = 0
        for node in walk(app):
            if (role and node.get_role_name() != role) or (name and node.get_name() != name):
                continue
            states = node.get_state_set()
            if focused and not states.contains(Atspi.StateType.FOCUSED):
                continue
            if seen == nth:
                box = node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
                checked = int(states.contains(Atspi.StateType.CHECKED))
                print(box.x, box.y, box.width, box.height, checked)
                sys.exit(0)
            seen += 1
        sys.exit(1)
except GLib.Error:
    pass
sys.exit(2)
PY
# Since at-spi2-core 2.61, at-spi-bus-launcher keeps IsEnabled true only while some program
# has event listeners on the accessibility bus. gram's event watch is the only one here, so
# IsEnabled drops to false each time a Fix or an Always-on watch ends, and Rune (AccessKit)
# then withdraws the Settings window's tree. So turn it on again before every lookup.
a11y_enable() {
    gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null
}
a11y_node() { # a11y_node ROLE NAME [N] [focused]
    a11y_enable || return 2
    python3 -I "$scratch/atspi-node.py" "$gram_pid" "$1" "$2" "${3:-0}" "${4:-}"
}
a11y_centre() { # a11y_centre ROLE NAME [N]: the middle of a control, as X Y
    local x y w h c
    read -r x y w h c < <(a11y_node "$@") || return 1
    echo "$((x + w / 2)) $((y + h / 2))"
}

# Where the window is drawn: the pixel probes below sit in the sidebar's empty lower part
# and in the content panel's left padding, both derived from the sidebar's own extents.
window_painted() {
    local x y w h c sb pn
    read -r x y w h c < <(a11y_node landmark 'Settings pages') || return 1
    sb=$(pixel $((x + w / 2)) $((y + h - 100)))
    pn=$(pixel $((x + w + 16)) $((y + h / 2)))
    sb=${sb^^}
    pn=${pn^^}
    case ${1:-Cobalt} in
        Cobalt)   [[ ($sb == 131720* && $pn == 191D25*) || ($sb == F5F7FB* && $pn == FFFFFF*) ]] ;;
        Graphite) [[ ($sb == 0D0E11* && $pn == 151619*) || ($sb == E9EBEF* && $pn == FAFAFB*) ]] ;;
        Ember)    [[ ($sb == 080809* && $pn == 111113*) || ($sb == F2EDE9* && $pn == FFFCF9*) ]] ;;
    esac
}
# The page tab is selected when it is checked in the tree and drawn with a fill of its own.
page_selected() { # page_selected PAGE
    local x y w h c sb fill
    read -r x y w h c < <(a11y_node 'page tab' "$1") || return 1
    ((c == 1)) || return 1
    fill=$(pixel $((x + w - 6)) $((y + h / 2)))
    read -r x y w h c < <(a11y_node landmark 'Settings pages') || return 1
    sb=$(pixel $((x + w / 2)) $((y + h - 100)))
    [[ $fill != "$sb" ]]
}
general_selected() { window_painted && page_selected General; }
settings_is_sized() {
    ps_hyprctl -j clients | jq -e '[.[] | select(.class == "gram")][0] | .floating == true and .size == [980, 760]' >/dev/null 2>&1
}
float_settings() {
    local address
    address=$(window_address)
    [[ $address =~ ^0x[0-9a-fA-F]+$ ]] || fail 'Expected the private Settings window address.'
    dispatch "hl.dsp.window.float({ action = \"set\", window = \"address:$address\" })"
    dispatch "hl.dsp.window.resize({ x = 980, y = 760, exact = true, window = \"address:$address\" })"
    dispatch "hl.dsp.window.move({ x = 100, y = 100, exact = true, window = \"address:$address\" })"
    wait_until 'Settings to float at 980x760' settings_is_sized
    wait_until 'Settings to repaint after resize' window_painted
}
open_general() {
    wait_until 'Settings to paint its first frame' window_painted
    if ! settings_is_sized; then
        float_settings
    fi
    click_node 'page tab' General
    wait_until 'General page to open' general_selected
}
fresh_window() {
    if [[ $(window_count) != 0 ]]; then
        ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(window_address)\" })" >/dev/null
        wait_until 'the window to close' windows_are 0
    fi
    "$gram" settings
    wait_until 'the Settings window' windows_are 1
    open_general
}
dispatch() {
    local reply
    if ! reply=$(ps_hyprctl dispatch "$1" 2>&1) || [[ $reply != ok ]]; then
        fail "Hyprland refused $1: $reply"
    fi
}
click() {
    local address x y
    address=$(window_address)
    [[ $address =~ ^0x[0-9a-fA-F]+$ ]] || fail 'Expected the private Settings window address.'
    dispatch "hl.dsp.focus({ window = \"address:$address\" })"
    IFS=, read -r x y < <(gram_at "$1" "$2")
    dispatch "hl.dsp.cursor.move({ x = $x, y = $y })"
    [[ $(ps_hyprctl -j activewindow | jq -r '.address') == "$address" ]] ||
        fail 'Settings must have focus before a click.'
    wlrctl pointer move 1 0
    wlrctl pointer move -1 0
    wlrctl pointer click
    sleep 0.6
}
# Click the middle of a control that AT-SPI reports; click_node ROLE NAME [N].
locate() { local at; at=$(a11y_centre "$@") && located=$at; }
click_node() {
    wait_until "the $2 $1" locate "$@"
    # shellcheck disable=SC2086
    click $located
}
# The colour at a point in the window, as RRGGBB.
pixel() { # pixel X Y
    grim -g "$(gram_at "$1" "$2") 1x1" -t png - | magick png:- -format '%[hex:p{0,0}]' info:
}
# Whether the error line (role alert, danger colour #F17471) is drawn under the page title.
has_error_text() {
    local x y w h c red
    read -r x y w h c < <(a11y_node notification '') || return 1
    red=$(grim -g "$(gram_at "$x" "$y") ${w}x${h}" -t png - |
        magick png:- -fuzz 10% -fill black +opaque 'srgb(241,116,113)' -format '%[fx:mean.r]' info:)
    awk -v red="$red" 'BEGIN { exit !(red > 0.001) }'
}
# No error line in the tree. A tree that cannot be read yet does not count.
no_error_text() { local status=0; a11y_node notification '' >/dev/null || status=$?; ((status == 1)); }
# A switch is strongly blue (accent) when on and muted with a white knob when off. The point is just
# inside its left edge, at its middle.
switch_pixel() { # switch_pixel NAME
    local x y w h c
    read -r x y w h c < <(a11y_node 'toggle button' "$1") || return 1
    pixel $((x + 7)) $((y + h / 2))
}
switch_is_on() { local c; c=$(switch_pixel "$1") && (( 16#${c:4:2} > 192 && 16#${c:0:2} < 128 )); }
switch_is_off() { local c; c=$(switch_pixel "$1") && (( 16#${c:4:2} - 16#${c:0:2} < 40 )); }
# END HELPERS

# A GTK3 entry; "other" gives it an app id the default Blocklist does not cover.
# SIGUSR1 changes just this fixture's text without sending keys.
cc -x c - -o "$scratch/gram-fixture" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <signal.h>
#include <string.h>
#include <glib-unix.h>
#include <gtk/gtk.h>
static gboolean change_text(gpointer widget) {
    gtk_entry_set_text(GTK_ENTRY(widget), "teh quick dog");
    return G_SOURCE_CONTINUE;
}
int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "other") == 0) g_set_prgname("gram-check-other");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    GtkWidget *entry = gtk_entry_new();
    gtk_entry_set_text(GTK_ENTRY(entry), "teh quick fox");
    g_unix_signal_add(SIGUSR1, change_text, entry);
    gtk_container_add(GTK_CONTAINER(window), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    gtk_main();
    return 0;
}
C

start_daemon() {
    ps_spawn env GRAM_LOG=trace GRAM_TRACE_SURFACES=1 GRAM_OPENAI_API_KEY=fixture "$gram" daemon >"$scratch/gram.log" 2>&1
    gram_pid=$PS_PID
    gdbus wait --session --timeout=60 org.gram.Gram || fail 'gram daemon did not register org.gram.Gram'
}

mkdir -p "$(dirname "$config")"
printf '\377' >"$config"
start_daemon

# Debugging: GRAM_CHECK_SHELL=<dir> holds the private session open and runs <dir>/run.sh
# (sourced, so the functions above work) each time it appears; output goes to <dir>/out.txt.
# It gives up after 15 minutes without a command, which releases the desktop lock.
if [[ -n ${GRAM_CHECK_SHELL:-} ]]; then
    idle=0
    while (( idle < 900 )); do
        if [[ -f $GRAM_CHECK_SHELL/run.sh ]]; then
            idle=0
            mv "$GRAM_CHECK_SHELL/run.sh" "$GRAM_CHECK_SHELL/running.sh"
            ( set +e; source "$GRAM_CHECK_SHELL/running.sh" ) >"$GRAM_CHECK_SHELL/out.txt" 2>&1 || true
            : >"$GRAM_CHECK_SHELL/done"
        fi
        sleep 1
        idle=$((idle + 1))
    done
    exit 0
fi

fixture() { # fixture other: a focused GTK entry; sets fixture_pid
    ps_spawn "$scratch/gram-fixture" "$@"
    fixture_pid=$PS_PID
    wait_until 'the fixture to take focus' active_is "${1:+gram-check-}${1:-gram-fixture}"
}
trigger() { # trigger: runs gram trigger fix; sets status and reply
    status=0
    reply=$("$gram" trigger fix 2>&1) || status=$?
}
always_on_found() {
    tail -n "+$((trace_line + 1))" "$XDG_STATE_HOME/gram/gram.log" | rg -q ' TRACE read flow=always_on result=started$'
}

# A startup read failure is visible on the first open and clears after repair.
fresh_window
wait_until 'the unreadable startup config error' has_error_text
: >"$config"
wait_until 'the unreadable startup config error to clear' no_error_text
wait_until 'Sounds on after restoring the defaults' switch_is_on Sounds
pass 'Unreadable startup config shows an error, uses defaults and recovers after repair'
ps_stop "$gram_pid"
wait_until 'Settings to close after stopping the daemon' windows_are 0

# The first request comes in as soon as the new daemon claims its bus name.
printf 'blocklist = ["gram-check-other"]\n' >"$config"
fixture other
start_daemon
trigger
[[ $status != 0 && $reply == 'off in gram-check-other' ]] ||
    fail "The first Fix did not honor the startup Blocklist (got: $reply)."
ps_stop "$fixture_pid"
rm "$config"
pass 'The first Fix honors the startup Blocklist'

# 1. Rapid opens create one window; a later request raises the same window.
ps_spawn "$gram" settings
early_settings=$PS_PID
"$gram" settings
wait "$early_settings" 2>/dev/null || true
wait_until 'the Settings window' windows_are 1
[[ $(ps_hyprctl -j clients | jq -r '.[0].class') == gram ]] || fail 'The window has no app id gram.'
wait_until 'Settings to paint its first frame' window_painted
shot_window general
pass 'gram settings opens the Settings window (app id gram)'
fixture other
first_id=$(window_id)
"$gram" settings
wait_until 'a second request to raise Settings' active_is gram
[[ $(window_id) == "$first_id" ]] && windows_are 1 || fail 'A second request changed the window.'
pass 'a second gram settings raises the same window'
ps_stop "$fixture_pid"

# 2. Keys: read back from Hyprland, shown in the window, and copied.
open_general
shot_window general-keys
if command -v wl-paste >/dev/null; then
    click_node button 'Copy bind line' 0
    expected="hl.bind(\"SUPER + PERIOD\", hl.dsp.exec_cmd(\"$XDG_DATA_HOME/gram/versions/current/gram trigger fix\"), { description = \"gram fix\" })"
    wait_until 'the copied bind line' bash -c "[[ \$(wl-paste 2>/dev/null) == '$expected' ]]"
    pass 'Copy bind line puts the Lua bind for Super+. on the clipboard'
    # Hyprland itself must accept the pasted line.
    before=$(ps_hyprctl -j binds | jq '[.[] | select(.description == "gram fix")] | length')
    eval_reply=$(ps_hyprctl eval "$expected" 2>&1) || true
    after=$(ps_hyprctl -j binds | jq '[.[] | select(.description == "gram fix")] | length')
    (( after == before + 1 )) || fail "Hyprland did not accept the bind line (reply: $eval_reply)."
    pass 'Hyprland accepts the copied bind line (a new bind with the description gram fix appeared)'
    click_node button 'Copy bind line' 1
    expected_review="hl.bind(\"SUPER + SHIFT + PERIOD\", hl.dsp.exec_cmd(\"$XDG_DATA_HOME/gram/versions/current/gram trigger review\"), { description = \"gram review\" })"
    wait_until 'the Review bind line' bash -c "[[ \$(wl-paste 2>/dev/null) == '$expected_review' ]]"
    click_node button 'Copy bind line' 2
    expected_rewrite="hl.bind(\"SUPER + ALT + PERIOD\", hl.dsp.exec_cmd(\"$XDG_DATA_HOME/gram/versions/current/gram trigger rewrite\"), { description = \"gram rewrite\" })"
    wait_until 'the Rewrite bind line' bash -c "[[ \$(wl-paste 2>/dev/null) == '$expected_rewrite' ]]"
    pass 'Copy bind line also works for Review and Rewrite'
else
    printf 'skipped: wl-paste is not installed, so the copied text was not read\n'
fi
[[ -z $shots ]] || printf 'Read-back key labels are visible in %s/general-keys.png\n' "$shots"

# 3. A toggle in the window writes config.toml and the window shows the applied state.
fresh_window
switch_is_on Sounds || fail 'Sounds should start on.'
click_node 'toggle button' Sounds
wait_until 'sounds = false in config.toml' config_has 'sounds = false'
[[ $(<"$config") == $'[general]\nsounds = false' ]] ||
    fail 'Changing Sounds also wrote unrelated defaults.'
fresh_window
wait_until 'Sounds off in a fresh window' switch_is_off Sounds
pass 'Toggling Sounds wrote config.toml; a new window shows it off'
click_node 'toggle button' Sounds
wait_until 'sounds = true in config.toml' config_has 'sounds = true'
# Writing: choose Quiet hints (Always-on), then a Long pause (1200 ms).
click_node 'page tab' Writing
click_node 'radio button' 'Quiet hints'
wait_until 'always_on enabled' config_has 'enabled = true'
click_node 'radio button' Long
wait_until 'pause 1200 in config.toml' config_has 'pause_ms = 1200'
shot_window writing-quiet-hints
pass 'Quiet hints and the Long pause (1200 ms) work from the window'
fixture other
trace_line=$(wc -l <"$XDG_STATE_HOME/gram/gram.log")
kill -USR1 "$fixture_pid"
wait_until 'Always-on to notice an edit after enabling it in Settings' always_on_found
wait_until 'the offline check to end without a model' rg -q 'error flow=always_on kind=corrector_unavailable' "$XDG_STATE_HOME/gram/gram.log"
if rg -q '^surface: (Download|Downloading|[0-9]+ to fix)' "$scratch/gram.log"; then
    fail 'Quiet hints offered a download or a correction without a model.'
fi
ps_stop "$fixture_pid"
click_node 'radio button' 'Only when asked'
wait_until 'always_on disabled' config_has 'enabled = false'
fixture other
trace_line=$(wc -l <"$XDG_STATE_HOME/gram/gram.log")
kill -USR1 "$fixture_pid"
sleep 2
if always_on_found; then fail 'Always-on kept checking after being disabled in Settings.'; fi
ps_stop "$fixture_pid"
pass 'The running daemon starts and stops Always-on checks after changes in Settings'

# Every section opens from the sidebar, and the arrow keys move between them.
fresh_window
for section in General Writing Models Theme 'Personal Dictionary' 'Privacy & Apps' Labs \
    'Help & Troubleshooting'; do
    click_node 'page tab' "$section"
    wait_until "$section to open" page_selected "$section"
    if [[ $section == Models ]]; then
        wait_until 'Local model in Models' a11y_node '' 'Download model'
        wait_until 'Idle unload in Models' a11y_node '' 'Idle unload'
    elif [[ $section == General ]]; then
        wait_until 'Config file in General' a11y_node heading 'Config file'
        if a11y_node 'page tab' Advanced; then fail 'Advanced is still in the sidebar.'; fi
        if a11y_node '' 'Download model' || a11y_node '' 'Idle unload'; then
            fail 'General repeats controls from Models.'
        fi
    fi
    shot_window "section-$(printf '%s' "$section" | tr -cs 'A-Za-z' -)"
done
click_node 'page tab' General
wtype -k Down
wait_until 'the Down key to open Writing' page_selected Writing
wtype -k Up
wait_until 'the Up key to return to General' page_selected General
pass 'All sections open from the sidebar and the arrow keys change sections'

theme_selected() {
    local x y w h checked
    read -r x y w h checked < <(a11y_node 'radio button' "$1") || return 1
    ((checked == 1))
}
click_node 'page tab' Theme
wait_until 'Cobalt selected by default' theme_selected Cobalt
for theme in Graphite Ember Cobalt; do
    click_node 'radio button' "$theme"
    wait_until "$theme saved" config_has "^theme = \"${theme,,}\"$"
    wait_until "$theme selected after reload" theme_selected "$theme"
    wait_until "$theme sidebar and content" window_painted "$theme"
    shot_window "theme-${theme,,}"
done
pass 'Each saved theme repaints the open Settings window'

click_node 'page tab' Labs
wait_until 'Instant Fix off by default' switch_is_off 'Instant spelling-only Fix'
wait_until 'Spelling in other apps off by default' switch_is_off 'Spelling in other apps'
click_node 'toggle button' 'Instant spelling-only Fix'
wait_until 'Instant Fix saved' config_has 'instant_spelling_only_fix = true'
fixture other
trigger
[[ $status == 0 && $reply == '1 fixed' ]] ||
    fail "Expected an offline spelling fix without a model (got: $reply)."
ps_stop "$fixture_pid"
click_node 'toggle button' 'Spelling in other apps'
wait_until 'Spelling in other apps saved' config_has 'other_apps = true'
wait_until 'Peek before Fix off by default' switch_is_off 'Peek before Fix'
wait_until 'Warm-up off by default' switch_is_off 'Warm up local model at startup'
wait_until 'Speculation off by default' switch_is_off 'Speculative decoding'
click_node 'toggle button' 'Warm up local model at startup'
wait_until 'Warm-up saved' config_has 'warm_up_on_startup = true'
click_node 'toggle button' 'Speculative decoding'
wait_until 'Speculation saved' config_has 'speculative_decoding = true'
click_node 'toggle button' 'Peek before Fix'
wait_until 'Peek before Fix saved' config_has 'peek_before_fix = true'
fresh_window
click_node 'page tab' Labs
wait_until 'Instant Fix on in a fresh window' switch_is_on 'Instant spelling-only Fix'
wait_until 'Spelling in other apps on in a fresh window' switch_is_on 'Spelling in other apps'
wait_until 'Peek before Fix on in a fresh window' switch_is_on 'Peek before Fix'
wait_until 'Warm-up on in a fresh window' switch_is_on 'Warm up local model at startup'
wait_until 'Speculation on in a fresh window' switch_is_on 'Speculative decoding'
shot_window labs-enabled
click_node 'toggle button' 'Speculative decoding'
wait_until 'Speculation disabled' config_has 'speculative_decoding = false'
click_node 'toggle button' 'Warm up local model at startup'
wait_until 'Warm-up disabled' config_has 'warm_up_on_startup = false'
click_node 'toggle button' 'Peek before Fix'
wait_until 'Peek before Fix disabled' config_has 'peek_before_fix = false'
click_node 'toggle button' 'Instant spelling-only Fix'
wait_until 'Instant Fix disabled' config_has 'instant_spelling_only_fix = false'
click_node 'toggle button' 'Spelling in other apps'
wait_until 'Spelling in other apps disabled' config_has 'other_apps = false'
pass 'Labs saves and reloads the selected experiments and Fix works without a model'

# Search from a different section, then select the result and clear an empty search by keyboard.
click_node 'page tab' Writing
wtype -M shift -k Tab -m shift
wait_until 'focus on Search settings' a11y_node '' 'Search settings' 0 focused
wtype hotkey
wait_until 'the shortcut search result' a11y_node '' 'Shortcuts, General'
wtype -k Down
wait_until 'focus on the shortcut result' a11y_node '' 'Shortcuts, General' 0 focused
wtype -k Return
wait_until 'opening the search result in General' general_selected
wait_until 'the Shortcuts heading' a11y_node heading Shortcuts
click_node 'page tab' Writing
wtype -M shift -k Tab -m shift
wait_until 'focus on Search settings for Config file' a11y_node '' 'Search settings' 0 focused
wtype 'config file'
wait_until 'the config file result' a11y_node '' 'Config file, General'
wtype -k Return
wait_until 'opening Config file in General' general_selected
wtype -k Tab
wait_until 'focus on Open folder' a11y_node '' 'Open folder' 0 focused
click_node 'page tab' Writing
wtype -M shift -k Tab -m shift
wait_until 'focus on Search settings for Models' a11y_node '' 'Search settings' 0 focused
wtype 'idle unload'
wait_until 'the idle unload result' a11y_node '' 'Idle unload, Models'
wtype -k Return
wait_until 'opening the search result in Models' page_selected Models
click_node 'page tab' Writing
wtype -M shift -k Tab -m shift
wait_until 'focus on Search settings again' a11y_node '' 'Search settings' 0 focused
wtype fixturesearchprobe
wait_until 'the empty search state' a11y_node '' 'No matching settings.'
wtype -k Escape
wait_until 'Writing after Escape' a11y_node heading Writing
[[ $(window_count) == 1 ]] || fail 'Escape closed Settings during search.'
wtype -k Up
wait_until 'the arrow key to return to General after search' general_selected
printf 'n\n' | "$gram" report >"$scratch/settings-report.txt"
if rg -q -F 'fixturesearchprobe' "$scratch/gram.log" "$XDG_STATE_HOME/gram/gram.log" "$scratch/settings-report.txt"; then
    fail 'Settings search text appeared in a log or report.'
fi
pass 'Search opens the selected setting, restores section navigation, and keeps queries out of logs and reports'

# The configured Provider is a private loopback listener. Record connection attempts only.
cat > "$scratch/provider-probe.py" <<'PY'
import socket
import sys
from pathlib import Path

with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    Path(sys.argv[1]).write_text(str(listener.getsockname()[1]))
    while True:
        connection, _ = listener.accept()
        with connection, open(sys.argv[2], "a") as calls:
            calls.write("connected\n")
PY
ps_spawn python3 -I "$scratch/provider-probe.py" "$scratch/provider-port" "$scratch/provider-calls"
provider_pid=$PS_PID
wait_until 'the Provider listener port' test -s "$scratch/provider-port"
cat > "$config" <<TOML
[always_on]
enabled = false
pause_ms = 700
[corrections]
engine = "provider"
[rewrite]
provider = "openai"
endpoint = "http://127.0.0.1:$(<"$scratch/provider-port")/v1"
model = "fixture"
TOML
if [[ $("$gram" build-info) == local-only ]]; then
    click_node 'page tab' Models
    wait_until 'Local model setup' a11y_node '' 'Download model'
    shot_window models
    if a11y_node '' 'OpenAI' || a11y_node '' 'Bring your own AI'; then
        fail 'The tester offers a saved external Provider.'
    fi
    click_node 'page tab' Writing
else
    click_node 'page tab' Writing
    wait_until 'the Provider warning' a11y_node '' 'Corrections send text to OpenAI. With Quiet hints, gram also sends it each time you pause.'
    if [[ -n $shots ]]; then
        click_node 'page tab' Models
        wait_until 'saved service' a11y_node '' 'OpenAI'
        shot_window models
        click_node 'page tab' Writing
    fi
fi
click_node '' 'Writing practice text'
wait_until 'focus on the practice field' a11y_node '' 'Writing practice text' 0 focused
wtype ' fixturepracticeprobe'
wait_until 'practice to wait for an explicit check' a11y_node '' 'Quiet until you ask.'
wtype -k Return
wait_until 'an explicit local suggestion' a11y_node '' '2 to fix'
wtype -k Return
wait_until 'the local Correction' a11y_node '' '2 fixed'
wtype -M ctrl -k z -m ctrl
wait_until 'the local Undo' a11y_node '' 'Original restored.'
# Only when asked: one press of the configured shortcut checks and applies.
: >"$scratch/fix-shortcut.log"
wtype -M logo -s 100 -k period -s 100 -m logo
wait_until 'the Fix shortcut in Only when asked' \
    bash -c "[[ \$(<'$scratch/fix-shortcut.log') == '2 fixed' ]]"
wait_until 'the Only when asked shortcut Correction' a11y_node '' '2 fixed'
wtype -M ctrl -k z -m ctrl
wait_until 'Undo after the Only when asked shortcut' a11y_node '' 'Original restored.'
click_node 'radio button' 'Quiet hints'
wait_until 'the local pause hint' a11y_node '' '2 to fix'
click_node '' 'Writing practice text'
wtype ' again'
wait_until 'a fresh local hint after typing' a11y_node '' '2 to fix'
# The configured Fix shortcut takes the focused practice field locally: the bind runs the
# real trigger command, and the reply is the window's own outcome, never the desktop's.
: >"$scratch/fix-shortcut.log"
wtype -M logo -s 100 -k period -s 100 -m logo
wait_until 'the configured Fix shortcut to answer locally' \
    bash -c "[[ \$(<'$scratch/fix-shortcut.log') == '2 fixed' ]]"
wait_until 'the shortcut Correction under the practice field' a11y_node '' '2 fixed'
wtype -M ctrl -k z -m ctrl
wait_until 'Undo after the shortcut fix' a11y_node '' 'Original restored.'
wait_until 'the practice field to keep focus after Undo' \
    a11y_node '' 'Writing practice text' 0 focused
# A custom Fix chord behaves the same, on text the user just typed.
wtype ' teh'
wait_until 'a fresh hint after more typing' a11y_node '' '3 to fix'
: >"$scratch/fix-shortcut.log"
wtype -M logo -s 100 -k comma -s 100 -m logo
wait_until 'the custom Fix chord to answer locally' \
    bash -c "[[ \$(<'$scratch/fix-shortcut.log') == '3 fixed' ]]"
wait_until 'the custom chord Correction under the practice field' a11y_node '' '3 fixed'
wtype -M ctrl -k z -m ctrl
wait_until 'Undo after the custom chord' a11y_node '' 'Original restored.'
# Live spelling is an opt-in for the practice field only, and checks on this computer.
no_node() { local status=0; a11y_node "$@" >/dev/null || status=$?; ((status == 1)); }
! config_has '^\[live_spelling\]' || fail 'Live spelling was saved before the opt-in.'
click_node 'radio button' 'Only when asked'
wait_until 'Only when asked before live spelling' config_has '^enabled = false$'
click_node 'toggle button' 'Live spelling'
wait_until 'the live spelling opt-in to save' config_has '^practice = true$'
click_node '' 'Writing practice text'
wtype -k End
wtype ' teh '
wait_until 'one live spelling suggestion' a11y_node '' 'teh → the'
wtype -k Escape
wait_until 'Esc to keep the word as typed' no_node '' 'teh → the'
wtype 'teh '
wait_until 'a suggestion for the same word elsewhere' a11y_node '' 'teh → the'
wtype -k Return
wait_until 'Enter to accept the live suggestion' a11y_node '' 'teh → the accepted'
wtype -M ctrl -k z -m ctrl
wait_until 'Undo to restore the word' no_node '' 'teh → the accepted'
# The Fix shortcut accepts an offer, and its reply leaves the window without practice words.
wtype 'teh '
wait_until 'another live suggestion' a11y_node '' 'teh → the'
: >"$scratch/fix-shortcut.log"
wtype -M logo -s 100 -k period -s 100 -m logo
wait_until 'the Fix shortcut to accept the live suggestion' \
    bash -c "[[ \$(<'$scratch/fix-shortcut.log') == '1 fixed' ]]"
! rg -q 'teh|the' "$scratch/fix-shortcut.log" || fail 'The Fix shortcut reply named practice words.'
wait_until 'the accepted shortcut fix' a11y_node '' 'teh → the accepted'
# Check now stays available with an offer open; it withdraws the offer and checks the text.
wtype 'teh '
wait_until 'a live suggestion beside the earlier Undo' a11y_node '' 'teh → the'
click_node 'button' 'Check now'
wait_until 'Check now to withdraw the live suggestion' no_node '' 'teh → the'
click_node 'toggle button' 'Live spelling'
wait_until 'the live spelling opt-out to save' config_has '^practice = false$'
pass 'Live spelling in the practice field is opt-in, suggests one word, keeps on Esc, accepts on Enter or the Fix shortcut (reply without practice words), keeps Check now beside an offer, undoes, and saves the choice.'
click_node 'page tab' Writing
wtype -M shift -k Tab -m shift
wait_until 'focus on Settings search with a Provider configured' a11y_node '' 'Search settings' 0 focused
wtype 'teh fixturesearchprobe'
wait_until 'no matching settings' a11y_node '' 'No matching settings.'
trigger
[[ $status != 0 && $reply == 'No text field here' ]] ||
    fail "The global Fix reached gram's search field (got: $reply)."
printf 'n\n' | "$gram" report >"$scratch/settings-report.txt"
[[ ! -s "$scratch/provider-calls" ]] || fail 'A Settings field contacted the Provider.'
config_has '^provider = "openai"$' && config_has '^engine = "provider"$' && config_has '^model = "fixture"$' ||
    fail 'A Writing save changed the saved Provider.'
ps_stop "$provider_pid"
if rg -q 'fixture(practice|search)probe' "$scratch/gram.log" "$XDG_STATE_HOME/gram/gram.log" "$scratch/settings-report.txt" "$config"; then
    fail 'Settings field text appeared outside the window.'
fi
pass 'The configured Fix shortcut fixes the Writing practice locally (default and custom chords, both modes) and undoes; search still refuses the desktop Fix. Practice, live spelling and search stay out of Provider requests, logs, reports and settings.'

# 4. A hand edit applies with no restart: to the window, and to what gram does.
printf '[general]\nsounds = false\n' >"$config"
fresh_window
wait_until 'the hand edit in a new window' switch_is_off Sounds
fixture other
trigger
[[ $status != 0 && $reply == 'Download Qwen3.5-0.8B to use Local AI' ]] ||
    fail "Expected an explicit Local AI download offer (got: $reply)."
ps_stop "$fixture_pid"
# The window that is open follows a hand edit too.
printf '[general]\nsounds = true\n' >"$config"
wait_until 'the open window to follow the edit' switch_is_on Sounds
shot_window hand-edit
printf 'blocklist = ["gram-check-other"]\n[general]\nsounds = true\n' >"$config"
fixture other
trigger
[[ $status != 0 && $reply == 'off in gram-check-other' ]] ||
    fail "The hand-edited Blocklist was not applied (got: $reply)."
pass 'A hand edit changed the open window and the Blocklist without a restart'

# 5. An invalid file shows its error and keeps the last good config.
fresh_window
printf 'blocklist = [\n' >"$config"
wait_until 'the error in the window' has_error_text
shot_window invalid
fixture other
trigger
[[ $status != 0 && $reply == 'off in gram-check-other' ]] ||
    fail "The last good Blocklist was dropped after an invalid edit (got: $reply)."
pass 'An invalid file shows an error in the window and keeps the last good config'
ps_stop "$fixture_pid"
# Settings must not overwrite a file the user is still fixing.
click_node 'toggle button' Sounds
sleep 1
[[ $(<"$config") == 'blocklist = [' ]] || fail 'Settings overwrote the invalid file.'
pass 'Settings does not overwrite an invalid file'
printf '[always_on]\npause_ms = 600\n' >"$config"
wait_until 'the pause error in the window' has_error_text
click_node 'toggle button' Sounds
[[ $(<"$config") == $'[always_on]\npause_ms = 600' ]] ||
    fail 'Settings overwrote a pause that gram rejects.'
pass 'Settings preserves an invalid pause for the user to repair'
# Undoing the bad edit puts back the config already in force: the error must still go.
printf 'blocklist = ["gram-check-other"]\n[general]\nsounds = true\n' >"$config"
wait_until 'the error to clear' no_error_text
shot_window recovered
pass 'Fixing the file clears the error'

# 6. Closing frees the window; opening again makes a new one.
first=$(window_address)
first_id=$(window_id)
ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$first\" })" >/dev/null
wait_until 'the window to close' windows_are 0
kill -0 "$gram_pid" || fail 'Closing Settings stopped the daemon.'
rss_closed=$(awk '/VmRSS/ { print $2 }' "/proc/$gram_pid/status")
"$gram" settings
wait_until 'Settings to reopen' windows_are 1
[[ $(window_id) != "$first_id" ]] || fail 'The reopened window is the old one.'
rss_open=$(awk '/VmRSS/ { print $2 }' "/proc/$gram_pid/status")
pass "Closing destroys the window; reopening makes a new one (daemon RSS ${rss_closed} kB closed, ${rss_open} kB open)"

# 7. The launcher entry, installed only into the private XDG_DATA_HOME.
ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(window_address)\" })" >/dev/null
wait_until 'the window to close' windows_are 0
mkdir -p "$XDG_DATA_HOME/applications"
awk -v gram="$gram" '{ gsub(/@GRAM@/, gram); print }' "$repo/data/gram.desktop" \
    > "$XDG_DATA_HOME/applications/gram.desktop"
desktop-file-validate "$XDG_DATA_HOME/applications/gram.desktop" ||
    fail 'desktop-file-validate rejects data/gram.desktop.'
pass 'desktop-file-validate accepts the launcher entry'
gtk-launch gram
wait_until 'the launcher entry to open Settings' windows_are 1
pass 'The launcher entry (private XDG_DATA_HOME) opens Settings'

kill -0 "$gram_pid" || fail 'The daemon stopped.'

# 8. The tray. This session has no panel, so the item waits on the private bus and this script
# reads and clicks its menu as a panel would. Item IDs are positions in the menu.
tray=org.kde.StatusNotifierItem-$gram_pid-1
tray_label() {
    gdbus call --session --dest "$tray" --object-path /MenuBar \
        --method com.canonical.dbusmenu.GetProperty "$1" label
}
tray_is() { [[ $(tray_label "$1") == *"'$2"*"'"* ]]; }
tray_click() {
    gdbus call --session --dest "$tray" --object-path /MenuBar \
        --method com.canonical.dbusmenu.Event "$1" clicked '<0>' 0 >/dev/null
}
ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(window_address)\" })" >/dev/null
wait_until 'the window to close' windows_are 0
tray_is 1 'Open Settings' || fail "The first tray item is $(tray_label 1)."
tray_click 1
wait_until 'the tray to open Settings' windows_are 1
# With a check failing, the same item brings an open window to Help & Troubleshooting.
tray_is 1 'Open Settings (setup needed)' || fail "Expected setup to need attention: $(tray_label 1)."
open_general
tray_click 1
wait_until 'setup needed to open Help & Troubleshooting' page_selected 'Help & Troubleshooting'
pass 'Setup needed in the tray opens Help & Troubleshooting'
tray_is 3 'Mute sounds' || fail "The sounds item is $(tray_label 3)."
tray_click 3
wait_until 'the tray to mute sounds' config_has '^sounds = false$'
wait_until 'the tray to offer Unmute' tray_is 3 'Unmute sounds'
tray_is 2 'Quiet hints' || fail "The Quiet hints item is $(tray_label 2)."
tray_click 2
wait_until 'the tray to turn Always-on on' config_has '^enabled = true$'
pass 'With no panel running, the tray menu opens Settings, mutes sounds and turns Always-on on'
tray_is 4 'Send Feedback' || fail "Expected Send Feedback. Got $(tray_label 4)."
tray_click 4
wait_until 'the feedback sheet' a11y_node button 'Preview attached diagnostics'
click_node button 'Cancel'
wait_until 'the feedback sheet to close' no_node button 'Preview attached diagnostics'
pass 'Send Feedback in the tray opens the sheet without sending a report'
tray_is 6 'Quit gram' || fail "The last tray item is $(tray_label 6)."
tray_click 6
status=0
timeout 10 tail --pid="$gram_pid" -f /dev/null || fail 'Quit did not stop the daemon within 10 s.'
wait "$gram_pid" || status=$?
((status == 0)) || fail "Quit ended the daemon with status $status, so systemd would restart it."
pass 'Quit in the tray ends the daemon with success'
printf 'All Settings checks passed.\n'
