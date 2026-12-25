#!/usr/bin/env bash
# Private-session check for #127 / checklist 7.2:
#   - Locked Secret Service keyring: unlock prompt answered -> key stored in keyring,
#     no ~/.config/gram/secrets file created.
#   - Locked Secret Service keyring: unlock prompt cancelled -> Rewrite shows
#     "Your keyring is locked. Unlock it and try again.", no secrets file created,
#     and reopening Settings while locked shows the same message.
#   - No keyring at all: Settings asks before writing ~/.config/gram/secrets.
#
# Build with cargo build --locked -p gram --no-default-features.
# Then run:
#   PS_PARENT_CMD='env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir <dir>' \
#     scripts/check-keyring.sh target/debug/gram
# Or run via scripts/run-acceptance.sh --no-build --only '^check-keyring$'.
#
# Needs Hyprland (Lua config), labwc (or PS_PARENT_CMD), grim, jq, at-spi2-core,
# dbus, gdbus, wtype, wlrctl, gnome-keyring-daemon, /usr/lib/gcr-prompter,
# cc with Wayland headers, magick, and Python GI with Atspi.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        {
            [[ -n ${gram_pid:-} ]] && ps -fp "$gram_pid"
            echo '-- clients'
            if [[ -n ${HYPRLAND_INSTANCE_SIGNATURE:-} ]]; then
                (ps_hyprctl -j clients)
            fi
            tail -v -n 20 "$scratch"/{parent,hyprland,gram,gk1,gk2,gcr}.log \
                "$XDG_STATE_HOME/gram/gram.log"
        } >&2 2>/dev/null || true
    fi
    exit 1
}
pass() { printf 'ok: %s\n' "$*"; }

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    [[ $("$gram" build-info) == development ]] || fail 'The keyring check requires cargo build --locked -p gram --no-default-features.'
    repo=$(dirname -- "$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")")
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$repo"
fi
shift
scratch=$1
gram=$2
repo=$3
ps_begin "$scratch"

export HOME="$scratch/home"
export GRAM_SYSTEM_ROOT=""
mkdir -m 700 -p "$HOME" "$HOME/.config/gram" "$scratch/ctl" "$XDG_CONFIG_HOME/gram" "$XDG_DATA_HOME/keyrings"

for cmd in labwc Hyprland grim jq wtype wlrctl gdbus gnome-keyring-daemon cc magick python3; do
    command -v "$cmd" >/dev/null 2>&1 || fail "Missing prerequisite: $cmd"
done
[[ -x /usr/lib/gcr-prompter ]] || fail 'Missing prerequisite: /usr/lib/gcr-prompter'
python3 -I -c 'import gi; gi.require_version("Atspi", "2.0"); from gi.repository import Atspi, GLib' \
    || fail 'Missing prerequisite: Python GI with Atspi 2.0 and GLib'

mkdir -p "$scratch/hypr"
cat > "$scratch/hypr/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  animations = { enabled = false },
  misc = { focus_on_activate = true, disable_hyprland_logo = true, force_default_wallpaper = 0, disable_watchdog_warning = true, enable_anr_dialog = false },
})
LUA

if [[ -z ${PS_PARENT_CMD:-} ]]; then
    mkdir -p "$scratch/labwc"
    printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
    export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
fi

ulimit -c 0
ps_start_hyprland "$scratch/hypr/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard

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

bus_has_name() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$1" | grep -q 'true'
}

! bus_has_name org.freedesktop.secrets || fail 'org.freedesktop.secrets is already owned on the private bus.'

cat > "$scratch/atspi-node.py" <<'PY'
import sys

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

pid = int(sys.argv[1])
role = sys.argv[2]
name = sys.argv[3]
nth = int(sys.argv[4])
coord = Atspi.CoordType.SCREEN if sys.argv[5] == "screen" else Atspi.CoordType.WINDOW
require_showing = sys.argv[6] == "1"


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
            if node.get_role_name() != role or (name and node.get_name() != name):
                continue
            states = node.get_state_set()
            if require_showing and not states.contains(Atspi.StateType.SHOWING):
                continue
            ci = node.get_component_iface()
            if ci is None:
                continue
            if seen == nth:
                box = ci.get_extents(coord)
                checked = int(states.contains(Atspi.StateType.CHECKED))
                print(box.x, box.y, box.width, box.height, checked)
                sys.exit(0)
            seen += 1
        sys.exit(1)
except GLib.Error:
    pass
sys.exit(2)
PY

a11y_enable() {
    gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null
}

# a11y_node_for PID COORD SHOWING_ONLY ROLE NAME [N]
a11y_node_for() {
    local pid=$1 coord=$2 showing=$3 role=$4 name=$5 nth=${6:-0}
    a11y_enable || return 2
    python3 -I "$scratch/atspi-node.py" "$pid" "$role" "$name" "$nth" "$coord" "$showing"
}

wait_until() {
    local what=$1; shift
    local deadline=$((SECONDS + 40))
    while ((SECONDS < deadline)); do "$@" >/dev/null 2>&1 && return 0; sleep 0.1; done
    fail "Timed out waiting for: $what"
}

class_count() { ps_hyprctl -j clients | jq --arg cls "$1" '[.[] | select(.class == $cls)] | length'; }
class_are() { [[ $(class_count "$1") == "$2" ]]; }
class_address() { ps_hyprctl -j clients | jq -r --arg cls "$1" '[.[] | select(.class == $cls)][0].address'; }
class_at() {
    ps_hyprctl -j clients | jq -r --arg cls "$1" --argjson dx "$2" --argjson dy "$3" \
        '[.[] | select(.class == $cls)][0] | "\(.at[0] + $dx),\(.at[1] + $dy)"'
}
gram_at() { class_at gram "$1" "$2"; }
pixel() {
    grim -g "$(gram_at "$1" "$2") 1x1" -t png - | magick png:- -format '%[hex:p{0,0}]' info:
}
window_painted() {
    local x y w h c sb pn
    read -r x y w h c < <(a11y_node_for "$gram_pid" window 0 landmark 'Settings pages') || return 1
    sb=$(pixel $((x + w / 2)) $((y + h - 100)))
    pn=$(pixel $((x + w + 16)) $((y + h / 2)))
    sb=${sb^^}
    pn=${pn^^}
    [[ ($sb == 131720* && $pn == 191D25*) || ($sb == F5F7FB* && $pn == FFFFFF*) ]]
}
click_window_point() {
    local cls=$1 x=$2 y=$3 address
    address=$(class_address "$cls")
    [[ $address =~ ^0x[0-9a-fA-F]+$ ]] || fail "Expected window address for $cls."
    ps_hyprctl dispatch "hl.dsp.focus({ window = \"address:$address\" })" >/dev/null
    ps_hyprctl dispatch "hl.dsp.cursor.move({ x = $x, y = $y })" >/dev/null
    [[ $(ps_hyprctl -j activewindow | jq -r '.address') == "$address" ]] ||
        fail "$cls must have focus before a click."
    wlrctl pointer move 1 0
    wlrctl pointer move -1 0
    wlrctl pointer click
    sleep 0.5
}
click_node() {
    local cls=$1 pid=$2 showing=$3 role=$4 name=$5 nth=${6:-0} x y w h c cx cy
    local deadline=$((SECONDS + 40))
    while ((SECONDS < deadline)); do
        if read -r x y w h c < <(a11y_node_for "$pid" window "$showing" "$role" "$name" "$nth"); then
            IFS=, read -r cx cy < <(class_at "$cls" $((x + w / 2)) $((y + h / 2)))
            click_window_point "$cls" "$cx" "$cy"
            return 0
        fi
        sleep 0.1
    done
    fail "Timed out waiting for $cls node: $role '$name'"
}
click_gram_node() { click_node gram "$gram_pid" 0 "$@"; }
click_gcr_node() {
    local role=$1 name=$2 showing=${3:-1}
    click_node gcr-prompter "$gcr_pid" "$showing" "$role" "$name" 0
}
wait_gram_node() { wait_until "Settings $1 '$2'" a11y_node_for "$gram_pid" window 0 "$1" "$2" 0; }
no_gram_node() {
    local status=0
    a11y_node_for "$gram_pid" window 0 "$1" "$2" 0 >/dev/null || status=$?
    ((status == 1))
}
assert_no_secrets_file() {
    [[ ! -e $XDG_CONFIG_HOME/gram/secrets && ! -e $HOME/.config/gram/secrets ]] ||
        fail 'A plain-text secrets file exists unexpectedly.'
}

# Secret Service helpers on the private session bus.
collection_locked() {
    gdbus call --session --dest org.freedesktop.secrets \
        --object-path /org/freedesktop/secrets/collection/login \
        --method org.freedesktop.DBus.Properties.Get org.freedesktop.Secret.Collection Locked |
        grep -q 'true'
}
lock_login_collection() {
    gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
        --method org.freedesktop.Secret.Service.Lock '["/org/freedesktop/secrets/collection/login"]' >/dev/null
    collection_locked || fail 'Login keyring collection did not lock.'
}
read_keyring_openai_secret() {
    python3 - <<'PY'
import gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
res = bus.call_sync(
    "org.freedesktop.secrets",
    "/org/freedesktop/secrets",
    "org.freedesktop.Secret.Service",
    "OpenSession",
    GLib.Variant("(sv)", ("plain", GLib.Variant("s", ""))),
    GLib.VariantType("(vo)"),
    Gio.DBusCallFlags.NONE,
    -1,
    None,
)
session_path = res.unpack()[1]
items = bus.call_sync(
    "org.freedesktop.secrets",
    "/org/freedesktop/secrets",
    "org.freedesktop.Secret.Service",
    "SearchItems",
    GLib.Variant("(a{ss})", ({"application": "gram", "provider": "openai"},)),
    GLib.VariantType("(aoao)"),
    Gio.DBusCallFlags.NONE,
    -1,
    None,
)
unlocked, locked = items.unpack()
assert not locked, f"expected unlocked item, got locked={locked}"
assert unlocked, "no item stored in keyring"
secrets = bus.call_sync(
    "org.freedesktop.secrets",
    "/org/freedesktop/secrets",
    "org.freedesktop.Secret.Service",
    "GetSecrets",
    GLib.Variant("(aoo)", (unlocked, session_path)),
    GLib.VariantType("(a{o(oayays)})"),
    Gio.DBusCallFlags.NONE,
    -1,
    None,
)
_, _, value_bytes, _ = next(iter(secrets.unpack()[0].values()))
print(bytes(value_bytes).decode("utf-8"))
PY
}

gcr_pid=
ensure_gcr_prompter() {
    if bus_has_name org.gnome.keyring.SystemPrompter; then
        return 0
    fi
    if [[ -n $gcr_pid ]]; then
        ps_stop "$gcr_pid"
        gcr_pid=
    fi
    ps_spawn /usr/lib/gcr-prompter >"$scratch/gcr.log" 2>&1
    gcr_pid=$PS_PID
    gdbus wait --session --timeout=10 org.gnome.keyring.SystemPrompter ||
        fail 'gcr-prompter did not register org.gnome.keyring.SystemPrompter.'
}

start_daemon() {
    ps_spawn env GRAM_TRACE_SURFACES=1 "$gram" daemon >"$scratch/gram.log" 2>&1
    gram_pid=$PS_PID
    gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram daemon did not register org.gram.Gram.'
}

# The Rewrite Provider and its key are in Settings → Advanced.
open_rewrite_settings() {
    "$gram" settings
    wait_until 'Settings window to open' class_are gram 1
    wait_until 'Settings first paint' window_painted
    click_gram_node 'page tab' Advanced
    wait_gram_node 'radio button' OpenAI
}

# 1. Start private gnome-keyring-daemon with throwaway password "testpw" and lock it.
ps_spawn bash -c 'printf "testpw" | gnome-keyring-daemon --login --components=secrets -C "$1" -f' _ "$scratch/ctl" \
    >"$scratch/gk1.log" 2>&1
gk1_pid=$PS_PID
for _ in {1..50}; do
    [[ -S $scratch/ctl/control ]] && break
    sleep 0.1
done
ps_spawn gnome-keyring-daemon --start --foreground --components=secrets -C "$scratch/ctl" \
    >"$scratch/gk2.log" 2>&1
gk2_pid=$PS_PID
gdbus wait --session --timeout=10 org.freedesktop.secrets ||
    fail 'Private gnome-keyring-daemon did not register org.freedesktop.secrets.'
default_col=$(gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
    --method org.freedesktop.Secret.Service.ReadAlias default)
[[ $default_col == *"/org/freedesktop/secrets/collection/login"* ]] ||
    fail "Expected login default collection, got: $default_col"
lock_login_collection
pass 'Private gnome-keyring-daemon started with a locked login collection'

# 2. Unlock prompt answered: key lands in keyring, no secrets file created.
start_daemon
open_rewrite_settings
click_gram_node 'radio button' OpenAI
wait_gram_node 'password text' 'API key'
assert_no_secrets_file

ensure_gcr_prompter
click_gram_node 'password text' 'API key'
wtype -k Shift_L -s 150 gram-test-not-a-key
sleep 0.3
click_gram_node 'button' 'Save key'

wait_until 'Unlock keyring prompt to open' class_are gcr-prompter 1
click_gcr_node 'password text' '' 1
wtype -k Shift_L -s 150 testpw
sleep 0.3
click_gcr_node 'button' Unlock 1
wait_until 'Unlock keyring prompt to close' class_are gcr-prompter 0

wait_gram_node label 'stored in your system keyring'
wait_until 'no error alert after unlock' no_gram_node notification ''
! collection_locked || fail 'Keyring stayed locked after unlocking.'
stored=$(read_keyring_openai_secret)
[[ $stored == gram-test-not-a-key ]] || fail "Unexpected keyring secret: '$stored'"
assert_no_secrets_file
pass 'Unlock prompt answered: key stored in private keyring and no secrets file exists'

# 3. Unlock prompt cancelled: shows locked message, no secrets file, persists on reopen.
lock_login_collection
ensure_gcr_prompter
click_gram_node 'password text' 'API key'
wtype -k Shift_L -s 150 gram-test-cancelled-key
sleep 0.3
click_gram_node 'button' 'Save key'

wait_until 'Unlock keyring prompt to open for cancel case' class_are gcr-prompter 1
click_gcr_node 'button' Cancel 1
wait_until 'Unlock keyring prompt to close after Cancel' class_are gcr-prompter 0

wait_gram_node notification 'Your keyring is locked. Unlock it and try again.'
wait_gram_node label 'Your keyring is locked. Unlock it and try again.'
assert_no_secrets_file
collection_locked || fail 'Keyring unlocked despite Cancel.'

ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(class_address gram)\" })" >/dev/null
wait_until 'Settings window to close' class_are gram 0

open_rewrite_settings
wait_gram_node label 'Your keyring is locked. Unlock it and try again.'
assert_no_secrets_file
pass 'Unlock prompt cancelled: locked message shown, no secrets file, and reopening Settings shows the same message'

# 4. No keyring at all: Settings asks before writing a secrets file.
ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(class_address gram)\" })" >/dev/null
wait_until 'Settings window to close before stopping keyring' class_are gram 0
ps_stop "$gram_pid"
gram_pid=
if [[ -n $gcr_pid ]]; then
    ps_stop "$gcr_pid"
    gcr_pid=
fi
ps_stop "$gk2_pid"
ps_stop "$gk1_pid"
wait_until 'org.freedesktop.secrets to leave the bus' bash -c '! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets | grep -q true'
rm -rf "$XDG_DATA_HOME/keyrings"
assert_no_secrets_file

start_daemon
open_rewrite_settings
read -r _ _ _ _ checked < <(a11y_node_for "$gram_pid" window 0 'radio button' OpenAI 0)
((checked == 1)) || click_gram_node 'radio button' OpenAI
wait_gram_node label 'No system keyring is available. The key is in a file only you can read.'
assert_no_secrets_file

click_gram_node 'password text' 'API key'
wtype -k Shift_L -s 150 gram-test-file-key
sleep 0.3
click_gram_node 'button' 'Save key'

wait_gram_node label 'No system keyring is available. Save this key in a file only you can read?'
wait_gram_node button 'Save to file'
assert_no_secrets_file

click_gram_node button Cancel
wait_until 'file consent prompt to dismiss on Cancel' no_gram_node button 'Save to file'
assert_no_secrets_file

click_gram_node button 'Save key'
wait_gram_node button 'Save to file'
click_gram_node button 'Save to file'
wait_until 'file consent prompt to close after Save to file' no_gram_node button 'Save to file'
wait_gram_node label 'No system keyring is available. The key is in a file only you can read.'
wait_until 'no error alert after Save to file' no_gram_node notification ''

secrets_path=$XDG_CONFIG_HOME/gram/secrets
[[ -f $secrets_path ]] || fail "Expected $secrets_path after explicit consent."
mode=$(stat -c '%a' "$secrets_path")
[[ $mode == 600 ]] || fail "Expected 0600 permissions on secrets file, got $mode."
grep -q '"gram-test-file-key"' "$secrets_path" || fail 'Saved secrets file does not contain the entered key.'
pass 'No keyring: Settings asked before writing secrets file and wrote 0600 file only after Save to file'

printf 'All keyring checks passed.\n'
