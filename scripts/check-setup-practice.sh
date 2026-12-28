#!/usr/bin/env bash
# Run against a built gram with its ONNX Runtime next to it in lib/.
# Optionally pass the directory holding installed Correction models (gram/corrections) as $2
# to check the returning-user flow with legacy assets installed too.
# Needs headless labwc (or PS_PARENT_CMD), Hyprland, wtype, gdbus, jq, and Python GI with Atspi.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:?Pass the path to gram.}")
    corrections=${2:-}
    if [[ -n $corrections ]]; then
        corrections=$(realpath -- "$corrections")
        [[ -d $corrections ]] || ps_fail "Expected Correction models directory: $corrections"
    fi
    [[ -x $gram ]] || ps_fail 'Expected executable gram binary.'
    script=$(realpath -- "${BASH_SOURCE[0]}")
    ps_enter "$script" "$gram" "$corrections"
fi

scratch=$2
gram=$3
corrections=${4:-}
shots=${GRAM_CHECK_SHOTS:-}
[[ -z $shots ]] || mkdir -p "$shots"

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

ln -sf "$gram" "$scratch/gram"
cat >"$scratch/hyprland.lua" <<LUA
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  animations = { enabled = false },
  misc = { focus_on_activate = true, disable_hyprland_logo = true, force_default_wallpaper = 0 },
  input = { resolve_binds_by_sym = true },
})
hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("$scratch/gram trigger fix >$scratch/trigger.log 2>&1"), { description = "gram fix" })
LUA

if [[ -z ${PS_PARENT_CMD:-} ]]; then
    command -v labwc >/dev/null || ps_fail 'labwc or PS_PARENT_CMD is required.'
    mkdir -p "$scratch/labwc"
    printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
    export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
fi

ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
# Share the saved accessibility choice between the private launcher and gram.
export GSETTINGS_BACKEND=keyfile
ps_start_a11y

# Phase 1: first run with NO grammar files and NO network, driven by keyboard alone.
rm -rf "$XDG_DATA_HOME/gram/corrections" "$XDG_DATA_HOME/gram/setup-complete"
touch "$XDG_DATA_HOME/gram/first-run"
if command -v unshare >/dev/null && unshare --map-current-user -n true 2>/dev/null; then
    ps_spawn unshare --map-current-user -n "$gram" daemon >"$scratch/gram-offline.log" 2>&1
else
    ps_spawn "$gram" daemon >"$scratch/gram-offline.log" 2>&1
fi
gram_pid=$PS_PID
gdbus wait --session --timeout=45 org.gram.Gram || {
    cat "$scratch/gram-offline.log" >&2
    ps_fail 'The offline private daemon did not start.'
}

if ! python3 - "$gram_pid" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys
import time

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

Atspi.init()
_keep_a11y = Atspi.EventListener.new(lambda *_args: None)
_keep_a11y.register("object:state-changed:focused")
desktop = Atspi.get_desktop(0)
pid = int(sys.argv[1])


def walk(node):
    yield node
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield from walk(child)


def find(name, role_name=None):
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                if node.get_name() == name and (
                    role_name is None or node.get_role_name() == role_name
                ):
                    return node


def focused_node():
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                if node.get_state_set().contains(Atspi.StateType.FOCUSED):
                    return node


def wait(description, condition):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        try:
            result = condition()
            if result:
                return result
        except GLib.Error:
            pass
        time.sleep(0.1)
    names = []
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                n = node.get_name()
                if n:
                    names.append((node.get_role_name(), n))
    raise SystemExit(f"Timed out waiting for {description}; nodes={names[:40]}")


def tab_to(name, role_name=None, limit=30):
    seen = []
    for _ in range(limit):
        subprocess.run(["wtype", "-k", "Tab"], check=True)
        time.sleep(0.08)
        try:
            node = focused_node()
            if node is not None:
                seen.append((node.get_role_name(), node.get_name()))
                if node.get_name() == name and (
                    role_name is None or node.get_role_name() == role_name
                ):
                    return node
        except GLib.Error as err:
            seen.append(("err", str(err)))
    win = subprocess.check_output(["hyprctl", "-j", "activewindow"], text=True).strip()
    raise SystemExit(f"Could not Tab to {name!r}; activewindow={win}; seen={seen}")


# 1. Welcome step opens first run without Back or sidebar; focus starts on Continue.
wait("Welcome to gram", lambda: find("Welcome to gram", "heading"))
wait("1 of 6", lambda: find("1 of 6"))
wait(
    "active Settings window",
    lambda: json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"])).get("pid") == pid,
)
assert find("Back", "button") is None
assert find("Settings pages") is None
assert find("General", "page tab") is None
wait(
    "Continue focused initially on Welcome",
    lambda: (n := focused_node()) is not None and n.get_name() == "Continue",
)
# Tab only moves between Welcome controls and never lands on hidden sidebar tabs.
for _ in range(3):
    subprocess.run(["wtype", "-k", "Tab"], check=True)
    time.sleep(0.08)
    node = focused_node()
    assert node is not None and node.get_name() in ("Skip", "Continue"), node.get_name()
tab_to("Continue", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)

# Choose a tier without downloading. Skip must keep Practice available offline.
wait("Choose your model", lambda: find("Choose your model", "heading"))
wait("2 of 6", lambda: find("2 of 6"))
wait(
    "Fast selected",
    lambda: (n := focused_node()) and n.get_name().startswith("Fast · Qwen3.5-0.8B")
    and n.get_state_set().contains(Atspi.StateType.CHECKED),
)
if shots := os.environ.get("GRAM_CHECK_SHOTS"):
    time.sleep(0.5)  # Let the sheet transition finish before capture.
    window = json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"]))
    assert window.get("pid") == pid and window.get("class") == "gram"
    x, y = window["at"]
    width, height = window["size"]
    subprocess.run(
        ["grim", "-g", f"{x},{y} {width}x{height}", str(Path(shots) / "choose-your-model.png")],
        check=True,
    )
subprocess.run(["wtype", "-k", "Down"], check=True)
wait(
    "Balanced selected",
    lambda: (n := focused_node()) and n.get_name().startswith("Balanced · Qwen3.5-2B")
    and n.get_state_set().contains(Atspi.StateType.CHECKED),
)
assert find("Download model", "button") and not find("Cancel", "button")
tab_to("Skip", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)

# 3. Practice receives focus with seeded sentence; Return fixes it offline with no grammar files.
wait("Practice fixing and undoing", lambda: find("Practice fixing and undoing", "heading"))
wait("3 of 6", lambda: find("3 of 6"))
field = wait(
    "focused Practice text",
    lambda: (
        (n := find("Practice text"))
        and n.get_state_set().contains(Atspi.StateType.FOCUSED)
        and n
    ),
)
assert Atspi.Text.get_text(field, 0, -1) == "Keep teh dog runing today."

subprocess.run(["wtype", "-k", "Return"], check=True)
wait(
    "Practice offline fix",
    lambda: Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today.",
)
wait("2 fixed status", lambda: find("2 fixed"))
wait("Undo button", lambda: find("Undo", "button"))
assert field.get_state_set().contains(Atspi.StateType.FOCUSED)

# 3. Ctrl+Z undoes the fix via TextUndo and keeps focus in the field.
subprocess.run(["wtype", "-M", "ctrl", "-k", "z", "-m", "ctrl"], check=True)
wait(
    "Original restored status",
    lambda: find("Original restored.")
    and Atspi.Text.get_text(field, 0, -1) == "Keep teh dog runing today.",
)
assert field.get_state_set().contains(Atspi.StateType.FOCUSED)

# 4. Typed text survives fix and Back -> Continue round-trip, keeping focus.
subprocess.run(["wtype", "-k", "End"], check=True)
subprocess.run(["wtype", " ok"], check=True)
wait(
    "typed suffix in practice field",
    lambda: Atspi.Text.get_text(field, 0, -1) == "Keep teh dog runing today. ok",
)
subprocess.run(["wtype", "-k", "Return"], check=True)
wait(
    "fix with typed suffix",
    lambda: Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today. ok",
)

tab_to("Back", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Model after Back", lambda: find("Choose your model", "heading"))
wait("Balanced kept", lambda: (n := focused_node()) and n.get_name().startswith("Balanced · Qwen3.5-2B"))
tab_to("Back", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Welcome after Back", lambda: find("Welcome to gram", "heading"))

tab_to("Continue", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Model after Continue", lambda: find("Choose your model", "heading"))
tab_to("Continue", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Practice after Continue", lambda: find("Practice fixing and undoing", "heading"))
field = wait(
    "focused Practice text after Back round-trip",
    lambda: (
        (n := find("Practice text"))
        and n.get_state_set().contains(Atspi.StateType.FOCUSED)
        and n
    ),
)
assert Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today. ok"

# 5. Continue after Practice brings the sidebar back + enters SetupGuide; Back from step 0 returns to Practice.
tab_to("Continue", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Sidebar restored on SetupGuide", lambda: find("Settings pages") and find("Help & Troubleshooting", "page tab"))
welcome = wait("SetupGuide Welcome", lambda: find("Welcome"))
wait(
    "collapsed 12-app offer summary",
    lambda: find("12 app launchers can be updated so gram can reach their text fields."),
)
assert find("Show apps") is not None
welcome_extents = welcome.get_extents(Atspi.CoordType.WINDOW)
assert welcome_extents.y >= 0 and welcome_extents.height > 0
assert welcome.get_state_set().contains(Atspi.StateType.SHOWING)

# Advance to SetupGuide step 2 (Accessibility), press Back -> step 1 (still in SetupGuide with sidebar),
# then press Back at step 1 -> returns to Practice keeping typed text and focus.
tab_to("Continue", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("SetupGuide step 2 Accessibility", lambda: find("Accessibility"))
tab_to("Back", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait(
    "SetupGuide step 1 after Back from step 2",
    lambda: find("Welcome") and find("Settings pages") and find("Welcome to gram", "heading") is None,
)

tab_to("Back", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Practice after Setup Back", lambda: find("Practice fixing and undoing", "heading"))
field = wait(
    "focused Practice text after Setup Back",
    lambda: (
        (n := find("Practice text"))
        and n.get_state_set().contains(Atspi.StateType.FOCUSED)
        and n
    ),
)
assert Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today. ok"

# 6. Skip from Practice restores the sidebar and lands directly in SetupGuide.
assert find("Settings pages") is None
tab_to("Skip", "button")
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Sidebar restored on Skip", lambda: find("Settings pages") and find("Help & Troubleshooting", "page tab"))
wait("SetupGuide Welcome after Skip", lambda: find("Welcome"))
wait(
    "12-app offer summary after Skip",
    lambda: find("12 app launchers can be updated so gram can reach their text fields."),
)
PY
then
    cat "$scratch/gram-offline.log" >&2
    ps_fail 'Offline keyboard onboarding check failed.'
fi

# Cleanly stop the offline daemon and verify the first-run marker was cleared.
kill -TERM "$gram_pid"
wait "$gram_pid" || true
if [[ -e "$XDG_DATA_HOME/gram/first-run" ]]; then
    ps_fail 'first-run marker remained on disk after onboarding opened.'
fi
printf 'ok: offline keyboard onboarding (Welcome, model choice, Practice fix/undo/Back/Skip, no grammar files, no network)\n'

# Phase 2: returning user never enters Welcome intro; Help -> Run setup opens it; Super+. works.
if [[ -n $corrections ]]; then
    ln -sfn "$corrections" "$XDG_DATA_HOME/gram/corrections"
fi
ps_spawn env GRAM_LOG=trace "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=45 org.gram.Gram || {
    cat "$scratch/gram.log" >&2
    ps_fail 'The private daemon did not restart.'
}
"$gram" settings >/dev/null

if ! python3 - "$gram_pid" "$gram" <<'PY'
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import tomllib

import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

Atspi.init()
_keep_a11y = Atspi.EventListener.new(lambda *_args: None)
_keep_a11y.register("object:state-changed:focused")
desktop = Atspi.get_desktop(0)
pid = int(sys.argv[1])


def walk(node):
    yield node
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield from walk(child)


def find(name, role_name=None):
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                if node.get_name() == name and (
                    role_name is None or node.get_role_name() == role_name
                ):
                    return node


def focused_node():
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                if node.get_state_set().contains(Atspi.StateType.FOCUSED):
                    return node


def wait(description, condition):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        try:
            result = condition()
            if result:
                return result
        except GLib.Error:
            pass
        time.sleep(0.1)
    names = []
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is not None and app.get_process_id() == pid:
            for node in walk(app):
                n = node.get_name()
                if n:
                    names.append((node.get_role_name(), n))
    raise SystemExit(f"Timed out waiting for {description}; nodes={names[:40]}")


def show_help():
    help_tab = wait("Settings window for returning user", lambda: find("Help & Troubleshooting", "page tab"))
    assert find("Welcome to gram", "heading") is None
    if not help_tab.get_state_set().contains(Atspi.StateType.SELECTED):
        assert help_tab.get_action_iface().do_action(0)


def press(name):
    button = wait(name, lambda: find(name, "button"))
    assert button.get_action_iface().do_action(0)


def reopen_settings():
    window = json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"]))
    assert window.get("pid") == pid and window.get("class") == "gram"
    subprocess.run(
        ["hyprctl", "dispatch", 'hl.dsp.window.close({ window = "address:' + window["address"] + '" })'],
        check=True, stdout=subprocess.DEVNULL,
    )
    wait(
        "Settings window closed",
        lambda: all(
            client["address"] != window["address"]
            for client in json.loads(subprocess.check_output(["hyprctl", "-j", "clients"]))
        ),
    )
    subprocess.run([sys.argv[2], "settings"], check=True, stdout=subprocess.DEVNULL)
    show_help()


# Returning user with `gram settings` never enters Welcome intro; Help opens SetupGuide directly.
show_help()
wait("SetupGuide Welcome for returning user", lambda: find("Welcome"))
assert find("Welcome to gram", "heading") is None

for step in ("Welcome", "Accessibility", "Input method", "Keys", "Correction assets", "Restarts"):
    wait(step, lambda: find(step))
    button = wait(f"Continue on {step}", lambda: find("Continue", "button"))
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
subprocess.run(
    ["wtype", "-M", "shift", "-s", "80", "-m", "shift", "-s", "80",
     "-M", "logo", "-s", "100", "-k", "period", "-s", "100", "-m", "logo"],
    check=True,
)
wait(
    "Super+. to correct the practice text",
    lambda: Atspi.Text.get_text(field, 0, -1) == "Keep the dog running today.",
)
wait("inline sample result", lambda: find("✓ Sample fixed."))
assert find("Waiting") is None
wait("Continue after a successful Fix", lambda: find("Continue", "button"))
if shots := os.environ.get("GRAM_CHECK_SHOTS"):
    time.sleep(0.5)  # Let the sheet transition finish before capture.
    window = json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"]))
    assert window.get("pid") == pid and window.get("class") == "gram"
    x, y = window["at"]
    width, height = window["size"]
    subprocess.run(
        ["grim", "-g", f"{x},{y} {width}x{height}", str(Path(shots) / "try-it-fixed.png")],
        check=True,
    )

press("Continue")
wait("assistance", lambda: find("How much help do you want?", "heading"))
config = Path(os.environ["XDG_CONFIG_HOME"]) / "gram" / "config.toml"
before = config.read_bytes() if config.exists() else None
wait("Only when asked focus", lambda: (n := focused_node()) and n.get_name() == "Only when asked")
subprocess.run(["wtype", "-k", "Down"], check=True)
wait("Quiet hints preview", lambda: find("2 to fix"))
assert (config.read_bytes() if config.exists() else None) == before

reopen_settings()
assert (config.read_bytes() if config.exists() else None) == before
wait("last setup step after reopening", lambda: find("Try it"))
press("Continue")
wait("saved choice preview after reopening", lambda: find("Waiting for your shortcut"))
wait("Only when asked focus after reopening", lambda: (n := focused_node()) and n.get_name() == "Only when asked")
subprocess.run(["wtype", "-k", "Down"], check=True)
wait("Quiet hints preview after reopening", lambda: find("2 to fix"))
assert (config.read_bytes() if config.exists() else None) == before
for target in ("Back", "Skip", "Continue"):
    subprocess.run(["wtype", "-k", "Tab"], check=True)
    wait(f"{target} focus", lambda: (n := focused_node()) and n.get_name() == target)
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("final shortcut after saving assistance", lambda: find("You’re all set", "heading"))
wait("Fix shortcut label", lambda: find("Super+."))
wait("Done focus", lambda: (n := focused_node()) and n.get_name() == "Done")
assert tomllib.loads(config.read_text())["always_on"]["enabled"] is True
saved = config.read_bytes()
subprocess.run(["wtype", "-k", "Return"], check=True)
wait("Help status after Done", lambda: find("Run setup", "button") and find("Settings pages"))
assert config.read_bytes() == saved

reopen_settings()
wait("completed setup status after reopening", lambda: find("Run setup", "button"))
assert find("Continue", "button") is None

run_setup = wait("Run setup in Help & Troubleshooting", lambda: find("Run setup", "button"))
try:
    Atspi.Component.scroll_to(run_setup, Atspi.ScrollType.ANYWHERE)
except GLib.Error:
    pass
time.sleep(0.1)
assert run_setup.get_action_iface().do_action(0)
# Help -> Run setup hides the sidebar, focuses Continue on Welcome, and Back restores both.
wait("Welcome to gram reopened from Help", lambda: find("Welcome to gram", "heading"))
assert find("Settings pages") is None
wait(
    "Continue focused on reopened Welcome",
    lambda: (n := focused_node()) is not None and n.get_name() == "Continue",
)
back = wait("Back on reopened Welcome", lambda: find("Back", "button"))
assert back.get_action_iface().do_action(0)
wait("Help status and sidebar restored", lambda: find("Run setup", "button") and find("Settings pages"))

# Leave the returning user's practice box focused. Exit Python so none of
# its AT-SPI subscriptions keep AccessKit active during the next shortcut.
config.write_text("[always_on]\nenabled = false\n")
field = wait("Help practice field", lambda: find("Practice text"))
assert Atspi.Component.grab_focus(field)
wait("Help practice focus", lambda: field.get_state_set().contains(Atspi.StateType.FOCUSED))
PY
then
    if [[ -f $scratch/trigger.log ]]; then
        cat "$scratch/trigger.log" >&2
    fi
    cat "$scratch/gram.log" >&2
    ps_fail 'Returning-user Setup practice check failed.'
fi
printf 'ok: Linux resumes assistance after close, Continue saves the choice, and Done returns to Help\n'

# No field probes before the shortcut answers.
[[ $(gsettings get org.gnome.desktop.interface toolkit-accessibility) == true ]]
for _ in {1..50}; do
    enabled=$(gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Get org.a11y.Status IsEnabled)
    [[ $enabled == *false* ]] && break
    sleep 0.1
done
if [[ $enabled != *false* ]]; then
    printf 'skipped: the private accessibility service stays active without listeners\n'
    exit 0
fi
ps_hyprctl -j activewindow | jq -e --argjson pid "$gram_pid" '.pid == $pid and .class == "gram"' >/dev/null
trace_lines=$(wc -l <"$XDG_STATE_HOME/gram/gram.log")
: >"$scratch/trigger.log"
wtype -M ctrl -k a -m ctrl 'Teh meeting starts at noon.'
wtype -M logo -s 100 -k period -s 100 -m logo
for _ in {1..350}; do
    [[ -s $scratch/trigger.log ]] && break
    sleep 0.1
done
[[ $(<"$scratch/trigger.log") == '1 fixed' ]] ||
    ps_fail "First Fix in Help with idle accessibility returned: $(<"$scratch/trigger.log")"
tail -n "+$((trace_lines + 1))" "$XDG_STATE_HOME/gram/gram.log" | grep -q ' TRACE read flow=fix result=started$' ||
    ps_fail 'The idle Help shortcut did not reach the desktop Fix path.'
printf 'ok: the first Fix in Help works with idle accessibility\n'
