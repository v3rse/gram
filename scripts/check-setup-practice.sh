#!/usr/bin/env bash
# Run against a built gram with its ONNX Runtime next to it in lib/.
# Pass the directory holding the installed Correction models (gram/corrections).
# Needs a headless labwc (PS_PARENT_CMD), Hyprland, wtype and Python GI with Atspi.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:?Pass the path to gram.}")
    corrections=$(realpath -- "${2:?Pass the path to gram/corrections.}")
    [[ -x $gram && -d $corrections ]] || ps_fail 'Expected gram and its Correction models.'
    script=$(realpath -- "${BASH_SOURCE[0]}")
    ps_enter "$script" "$gram" "$corrections"
fi

scratch=$2
gram=$3
ps_begin "$scratch"
export HOME="$scratch/home" XDG_CONFIG_DIRS="$scratch/config" XDG_DATA_DIRS=/usr/share
export GRAM_APPLICATION_DIRS="$scratch/applications"
mkdir -p "$HOME" "$XDG_DATA_HOME/gram" "$GRAM_APPLICATION_DIRS"
# Fixed roster of Electron launchers so the check exercises a long offer list
# deterministically without depending on whichever apps the host has installed.
for i in $(seq -w 1 12); do
    cat >"$GRAM_APPLICATION_DIRS/fixture-electron-$i.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Fixture Electron App $i
Exec=fixture-electron-$i %U
X-Electron=true
DESKTOP
done
rm -rf "$XDG_DATA_HOME/gram/corrections"
ln -sfn "$4" "$XDG_DATA_HOME/gram/corrections"
touch "$XDG_DATA_HOME/gram/first-run"
ln -s "$gram" "$scratch/gram"
cat >"$scratch/hyprland.lua" <<LUA
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  input = { resolve_binds_by_sym = true },
})
hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("$scratch/gram trigger fix >$scratch/trigger.log 2>&1"), { description = "gram fix" })
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_spawn wtype -s 110000 >/dev/null 2>&1
ps_start_a11y
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=45 org.gram.Gram || {
    cat "$scratch/gram.log" >&2
    ps_fail 'The private daemon did not start.'
}

if ! python3 - "$gram_pid" <<'PY'
import json
import subprocess
import sys
import time

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

Atspi.init()
desktop = Atspi.get_desktop(0)
pid = int(sys.argv[1])


def walk(node):
    yield node
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield from walk(child)


def find(name):
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                if node.get_name() == name:
                    return node


def wait(description, condition):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        try:
            result = condition()
            if result:
                return result
        except GLib.Error:
            pass  # The tree can change while a new Setup step is being rendered.
        time.sleep(0.1)
    raise SystemExit(f"Timed out waiting for {description}")


welcome = wait("Welcome", lambda: find("Welcome"))
wait(
    "collapsed 12-app offer summary",
    lambda: find("12 app launchers can be updated so gram can reach their text fields."),
)
assert find("Show apps") is not None
welcome_extents = welcome.get_extents(Atspi.CoordType.WINDOW)
assert welcome_extents.y >= 0 and welcome_extents.height > 0
assert welcome.get_state_set().contains(Atspi.StateType.SHOWING)
for step in ("Welcome", "Accessibility", "Input method", "Keys", "Correction assets", "Restarts"):
    wait(step, lambda: find(step))
    button = wait(f"Continue on {step}", lambda: find("Continue"))
    assert button.get_action_iface().do_action(0)

seed = "Keep teh dog runing today."
field = wait("the accessible practice field", lambda: find("Practice text"))
assert Atspi.Text.get_text(field, 0, -1) == seed
assert Atspi.Component.grab_focus(field)
wait("practice field focus", lambda: field.get_state_set().contains(Atspi.StateType.FOCUSED))
assert field.get_state_set().contains(Atspi.StateType.EDITABLE)
assert field.get_process_id() == pid
window = json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"]))
assert window.get("pid") == pid and window.get("class") == "gram"
subprocess.run(["wtype", "-M", "shift", "-s", "80", "-m", "shift", "-s", "80",
                "-M", "logo", "-s", "100", "-k", "period", "-s", "100", "-m", "logo"],
               check=True)
wait("Super+. to correct the practice text",
     lambda: Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today.")
PY
then
    if [[ -f $scratch/trigger.log ]]; then
        cat "$scratch/trigger.log" >&2
    else
        printf 'The private Hyprland bind did not run.\n' >&2
    fi
    cat "$scratch/gram.log" >&2
    ps_fail 'Setup practice check failed.'
fi
printf 'ok: Super+. corrects the seeded text in the Setup practice field\n'
