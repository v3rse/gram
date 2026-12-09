#!/usr/bin/env bash
# Private-session check for #99: after Quit gram, opening gram from the launcher
# (gram.desktop -> gram settings) or running gram settings restarts gram.service
# and opens Settings.
#
# Build with cargo build --locked -p gram.
# Then run:
#   PS_PARENT_CMD='env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir <dir>' \
#     scripts/check-launcher-restart.sh target/debug/gram
# Or run via scripts/run-acceptance.sh --no-stage-assets --only '^check-launcher-restart$'.
#
# Needs Hyprland (Lua config), labwc (or PS_PARENT_CMD), jq, rg, at-spi2-core,
# dbus, gdbus, desktop-file-validate, gtk-launch and wtype.
# Runs in a private session (scripts/lib/private-session.sh) with private XDG
# directories and GRAM_SYSTEMCTL, never touching real systemd units or desktop.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        {
            ps_hyprctl -j clients
            tail -v -n 20 "$scratch"/{labwc,hyprland,gram,gram-restarted,systemctl}.log \
                "$XDG_STATE_HOME/gram/gram.log"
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
ps_begin "$scratch"

cleanup_all() {
    local pid start now
    if [[ -f $scratch/restarted-gram.pid ]]; then
        IFS=: read -r pid start < "$scratch/restarted-gram.pid" || true
        if [[ -n ${pid:-} && -n ${start:-} ]]; then
            now=$(ps_start_time "$pid" || true)
            if [[ $now == "$start" ]]; then
                PS_CHILDREN+=("$pid")
                PS_STARTED[$pid]=$start
            fi
        fi
    fi
    ps_cleanup
}
trap cleanup_all EXIT

mkdir -p "$scratch/hypr"
cat > "$scratch/hypr/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  animations = { enabled = false },
  misc = { focus_on_activate = true, disable_hyprland_logo = true, force_default_wallpaper = 0 },
})
LUA

if [[ -z ${PS_PARENT_CMD:-} ]]; then
    command -v labwc >/dev/null || fail 'labwc is required to provide a private Wayland socket.'
    mkdir -p "$scratch/labwc"
    printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
    export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
fi

ulimit -c 0
ps_start_hyprland "$scratch/hypr/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard 180000
ps_start_a11y

wait_until() {
    local what=$1
    shift
    for _ in {1..500}; do
        "$@" >/dev/null 2>&1 && return 0
        sleep 0.1
    done
    fail "Timed out waiting for: $what"
}
window_count() { ps_hyprctl -j clients | jq '[.[] | select(.class == "gram")] | length'; }
windows_are() { [[ $(window_count) == "$1" ]]; }
window_address() { ps_hyprctl -j clients | jq -r '[.[] | select(.class == "gram")][0].address'; }
tray_label() {
    gdbus call --session --dest "$tray" --object-path /MenuBar \
        --method com.canonical.dbusmenu.GetProperty "$1" label
}
tray_is() { [[ $(tray_label "$1") == *"'$2"*"'"* ]]; }
tray_click() {
    gdbus call --session --dest "$tray" --object-path /MenuBar \
        --method com.canonical.dbusmenu.Event "$1" clicked '<0>' 0 >/dev/null
}
close_settings() {
    ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(window_address)\" })" >/dev/null
    wait_until 'Settings window to close' windows_are 0
}
bus_has_gram() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.gram.Gram | grep -q 'true'
}

# 1. Start the initial daemon and install gram.desktop into the private XDG_DATA_HOME.
ps_spawn env GRAM_TRACE_SURFACES=1 "$gram" daemon >"$scratch/gram.log" 2>&1
gram_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram || fail 'gram daemon did not register org.gram.Gram.'

mkdir -p "$XDG_DATA_HOME/applications"
awk -v gram="$gram" '{ gsub(/@GRAM@/, gram); print }' "$repo/data/gram.desktop" \
    > "$XDG_DATA_HOME/applications/gram.desktop"
desktop-file-validate "$XDG_DATA_HOME/applications/gram.desktop" ||
    fail 'desktop-file-validate rejects data/gram.desktop.'
pass 'Private gram.desktop is valid'

# 2. Quit gram from the tray menu and confirm it stops cleanly.
tray=org.kde.StatusNotifierItem-$gram_pid-1
tray_is 5 'Quit gram' || fail "Unexpected tray item 5: $(tray_label 5)."
tray_click 5
status=0
timeout 10 tail --pid="$gram_pid" -f /dev/null || fail 'Quit did not stop the daemon within 10 s.'
wait "$gram_pid" || status=$?
((status == 0)) || fail "Quit ended the daemon with status $status."
ps_stop "$gram_pid"
! bus_has_gram || fail 'org.gram.Gram is still owned after Quit.'
pass 'Quit in the tray stops the daemon cleanly'

# 3. Commands that need a running daemon explain how to start it.
status=0
reply=$("$gram" trigger fix 2>&1) || status=$?
((status != 0)) || fail 'gram trigger fix succeeded while the daemon was stopped.'
[[ $reply == *'systemctl --user start gram'* ]] ||
    fail "gram trigger fix did not say how to start the daemon (got: $reply)."
pass 'gram trigger fix tells how to start the daemon when stopped'

# 4. A failed systemctl start tells the user both systemctl --user start gram and gram doctor.
status=0
reply=$(GRAM_SYSTEMCTL=/bin/false "$gram" settings 2>&1) || status=$?
((status != 0)) || fail 'gram settings succeeded when systemctl failed.'
[[ $reply == *'systemctl --user start gram'* && $reply == *'gram doctor'* ]] ||
    fail "Failed gram settings did not name systemctl and gram doctor (got: $reply)."
pass 'Failed gram settings names systemctl --user start gram and gram doctor'

# 5. Private systemctl stand-in for this session's private bus.
systemctl_log=$scratch/systemctl.log
cat >"$scratch/systemctl" <<SH
#!/usr/bin/env bash
set -euo pipefail
printf '%s\n' "\$*" >> "$systemctl_log"
[[ \$# -eq 3 && \$1 == --user && \$2 == start && \$3 == gram.service ]] || exit 2
pid_file="$scratch/restarted-gram.pid"
if [[ -f \$pid_file ]]; then
    IFS=: read -r existing _ < "\$pid_file" || true
    if [[ -n \${existing:-} ]] && kill -0 "\$existing" 2>/dev/null; then
        exit 0
    fi
fi
nohup env GRAM_TRACE_SURFACES=1 "$gram" daemon >>"$scratch/gram-restarted.log" 2>&1 </dev/null &
pid=\$!
stat=\$(cat "/proc/\$pid/stat" 2>/dev/null || true)
read -ra fields <<< "\${stat##*) }"
printf '%s:%s\n' "\$pid" "\${fields[19]:-}" > "\$pid_file"
SH
chmod +x "$scratch/systemctl"
export GRAM_SYSTEMCTL="$scratch/systemctl"

# 6. Opening gram from the launcher after Quit starts gram.service and opens Settings.
gtk-launch gram
wait_until 'launcher restart to open Settings' windows_are 1
grep -qx -- '--user start gram.service' "$systemctl_log" ||
    fail 'Opening gram from the launcher after Quit did not start gram.service.'
bus_has_gram || fail 'org.gram.Gram is not on the private bus after launcher restart.'
IFS=: read -r restarted_pid restarted_start < "$scratch/restarted-gram.pid"
PS_CHILDREN+=("$restarted_pid")
PS_STARTED[$restarted_pid]=$restarted_start
pass 'Opening gram from the launcher after Quit starts gram.service and opens Settings'

# 7. Quit again, then verify direct `gram settings` also restarts the daemon and opens Settings.
close_settings
tray="org.kde.StatusNotifierItem-$restarted_pid-1"
tray_is 5 'Quit gram' || fail "Unexpected restarted tray item 5: $(tray_label 5)."
tray_click 5
timeout 10 tail --pid="$restarted_pid" -f /dev/null || fail 'Second Quit did not stop the daemon within 10 s.'
ps_stop "$restarted_pid"
: > "$systemctl_log"
rm -f "$scratch/restarted-gram.pid"

"$gram" settings
wait_until 'gram settings to open Settings after Quit' windows_are 1
grep -qx -- '--user start gram.service' "$systemctl_log" ||
    fail 'gram settings after Quit did not start gram.service.'
bus_has_gram || fail 'org.gram.Gram is not on the private bus after gram settings.'
IFS=: read -r restarted_pid restarted_start < "$scratch/restarted-gram.pid"
PS_CHILDREN+=("$restarted_pid")
PS_STARTED[$restarted_pid]=$restarted_start
pass 'gram settings after Quit starts gram.service and opens Settings'

close_settings
tray="org.kde.StatusNotifierItem-$restarted_pid-1"
tray_is 5 'Quit gram' || fail "Unexpected final tray item 5: $(tray_label 5)."
tray_click 5
timeout 10 tail --pid="$restarted_pid" -f /dev/null || fail 'Final Quit did not stop the daemon within 10 s.'
ps_stop "$restarted_pid"
rm -f "$scratch/restarted-gram.pid"

printf 'All launcher-restart checks passed.\n'
