# shellcheck shell=bash
# Shared setup for live checks that need a desktop of their own. Source it; it
# does nothing until you call a function.
#
#   source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
#   if [[ ${1:-} != --inside ]]; then
#       ...check arguments...
#       ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$arg1" "$arg2"   # does not return
#   fi
#   shift; scratch=$1; arg1=$2; arg2=$3
#   ps_begin "$scratch"
#   ps_start_hyprland "$scratch/hyprland.conf"
#   ps_create_outputs 2
#   ps_start_keyboard
#   ps_start_a11y
#   ps_spawn some-app args...      # PID in $PS_PID; stopped by the EXIT trap
#
# The private Hyprland must never reach your session. So:
#  * the session is started with no WAYLAND_DISPLAY, WAYLAND_SOCKET or DISPLAY,
#    and a private XDG_RUNTIME_DIR, so there is no socket of your session to
#    connect to (AQ_BACKENDS=headless alone is not enough: Aquamarine always
#    adds a Wayland backend, which connects to a parent when one is named);
#  * before use, ps_assert_headless checks, through the private instance only,
#    that it owns nothing but HEADLESS-* outputs and was started clean;
#  * nothing here calls hyprctl without the private instance signature.
#
# Hyprland 0.56.2 needs an allocator, and gets one only from a DRM seat or a
# parent Wayland compositor. A seat means opening the real GPU and inputs, and
# your session is the parent we must not use. So this needs a private headless
# parent compositor, named in PS_PARENT_CMD (it runs with the private
# environment; it must listen on a socket in $XDG_RUNTIME_DIR), for example:
#   PS_PARENT_CMD='labwc --config-dir <private rc.xml dir>'   (or: sway -c /dev/null)
# gram adds WLR_BACKENDS=headless itself and rejects any parent other than labwc or sway.
# Without one, ps_start_hyprland fails closed. Hyprland then shows one WAYLAND-1
# output: a window in that private parent, which is allowed.
# The script owns the PIDs it starts and signals only those, and fd 9 (the
# desktop lock) is closed for every child.

ps_fail() {
    printf 'FAIL: %s\n' "$*" >&2
    exit 1
}

# ps_enter SCRIPT ARGS...: take the desktop lock, make the private directories,
# and re-run SCRIPT as `SCRIPT --inside SCRATCH ARGS...` with a clean environment
# and its own D-Bus session. Does not return.
ps_enter() {
    local script=$1
    shift
    : "${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR is not set}"
    exec 9>"$XDG_RUNTIME_DIR/gram-desktop.lock"
    flock 9
    # A short path keeps Hyprland's socket2 path under the 108-byte limit.
    local scratch
    scratch=$(mktemp -d /tmp/g.XXXXXX)
    # shellcheck disable=SC2064
    trap "rm -rf -- '$scratch'" EXIT
    mkdir -m 700 "$scratch"/{runtime,config,cache,data,state}
    cat > "$scratch/session.conf" <<'BUS'
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
BUS
    # No Wayland or X11 connection to the real session, and no fd 9. The
    # input-method variables must go too: a private fcitx5 must never load an
    # add-on from the user's session.
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u DISPLAY \
        -u HYPRLAND_INSTANCE_SIGNATURE -u HYPRLAND_CMD -u AT_SPI_BUS_ADDRESS \
        -u DBUS_SESSION_BUS_ADDRESS -u DBUS_STARTER_ADDRESS -u DBUS_STARTER_BUS_TYPE \
        -u NO_AT_BRIDGE -u GTK_MODULES -u QT_IM_MODULE -u GTK_IM_MODULE \
        -u XMODIFIERS -u SDL_IM_MODULE -u FCITX_ADDON_DIRS \
        XDG_RUNTIME_DIR="$scratch/runtime" \
        XDG_CONFIG_HOME="$scratch/config" XDG_CACHE_HOME="$scratch/cache" \
        XDG_DATA_HOME="$scratch/data" XDG_STATE_HOME="$scratch/state" \
        GSETTINGS_BACKEND=memory GIO_USE_VFS=local \
        DBUS_SYSTEM_BUS_ADDRESS="unix:path=$scratch/no-system-bus" \
        dbus-run-session --config-file="$scratch/session.conf" -- \
        bash "$script" --inside "$scratch" "$@" 9>&-
    exit
}

PS_CHILDREN=()
# Start time (field 22 of /proc/PID/stat) of each child, taken when it started.
# A child that exits on its own frees its PID for reuse. Before any signal, the
# PID must still have the recorded start time, so we never touch a stranger.
declare -A PS_STARTED=()
PS_PID=
PS_KEYBOARD_PID=
PS_SCRATCH=
PS_HYPRLAND_PID=
PS_PARENT_PID=
PS_PARENT_SOCKET=
PS_HEADLESS_OUTPUTS=
PS_ALL_OUTPUTS=

# ps_begin SCRATCH: check we are inside the private session and own cleanup.
ps_begin() {
    PS_SCRATCH=$1
    [[ $XDG_RUNTIME_DIR == "$PS_SCRATCH/runtime" && -O $XDG_RUNTIME_DIR ]] ||
        ps_fail 'Expected a private runtime directory.'
    local name
    for name in WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY HYPRLAND_INSTANCE_SIGNATURE; do
        [[ -z ${!name:-} ]] || ps_fail "$name is set: this could reach another session."
    done
    [[ ! -e /proc/self/fd/9 ]] || ps_fail 'The desktop lock (fd 9) leaked into the private session.'
    if [[ -n ${GRAM_PROOFBIRD_DIR:-} && -d ${GRAM_PROOFBIRD_DIR:-} ]]; then
        mkdir -p "$XDG_DATA_HOME/gram/corrections/proofbird"
        ln -sfn "$GRAM_PROOFBIRD_DIR" \
            "$XDG_DATA_HOME/gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c"
    fi
    trap 'printf "FAIL: script error at line %s\n" "$LINENO" >&2' ERR
    trap ps_cleanup EXIT
}

# Copy just the pinned Fast tier and Linux runtime from a trusted fixture.
# gram can discard damaged files, so never link the session to the originals.
ps_stage_local_model() {
    local source=${GRAM_ACCEPTANCE_REWRITE_DIR:-}
    local dest="$XDG_DATA_HOME/gram/rewrite"
    local model=models/6ab461498e20/Qwen3.5-0.8B-Q4_K_M.gguf
    local runtime=runtime/llama-b12867-vulkan
    [[ -n $PS_SCRATCH && $XDG_DATA_HOME == "$PS_SCRATCH/data" ]] ||
        ps_fail 'Expected a private data directory.'
    [[ $source == /* && -f $source/$model && -x $source/$runtime/llama-server ]] ||
        ps_fail 'Set GRAM_ACCEPTANCE_REWRITE_DIR to an absolute fixture rewrite directory containing the Fast model and Linux runtime. See docs/onboarding.md.'
    mkdir -p "$dest/${model%/*}" "$dest/runtime"
    cp --reflink=auto -- "$source/$model" "$dest/$model"
    cp -a --reflink=auto -- "$source/$runtime/." "$dest/$runtime/"
}

# ps_tree PID: PID's descendants, deepest first, then PID, each as PID:START.
# Recording the start time during the walk lets ps_kill_tree detect PID reuse
# between the walk and the signal. They are all ours: we started PID.
ps_tree() {
    local start child
    start=$(ps_start_time "$1") || return 0
    for child in $(pgrep -P "$1" 2>/dev/null); do ps_tree "$child"; done
    printf '%s:%s\n' "$1" "$start"
}

# ps_start_time PID: when PID started, in clock ticks since boot. Fails if PID is gone.
ps_start_time() {
    local stat
    local -a fields
    stat=$(cat "/proc/$1/stat" 2>/dev/null) || return 1
    # The command name (field 2) may hold spaces; the fields after it do not.
    read -ra fields <<< "${stat##*) }"
    [[ -n ${fields[19]:-} ]] || return 1
    printf '%s\n' "${fields[19]}"
}

# ps_owns PID: PID is a child we started and is still that process, not a later
# process that got the same PID.
ps_owns() {
    local pid=$1 now
    [[ -n ${PS_STARTED[$pid]:-} ]] || return 1
    now=$(ps_start_time "$pid") || return 1
    [[ $now == "${PS_STARTED[$pid]}" ]]
}

# ps_kill_tree PID: let the root stop its own children first. Snapshot the tree
# before signalling so we can still find children that outlive the root.
ps_kill_tree() {
    local root=$1 entry pid start _
    local -a snapshot
    ps_owns "$root" || return 0
    mapfile -t snapshot < <(ps_tree "$root")
    ps_owns "$root" || return 0
    kill -TERM "$root" 2>/dev/null || true

    # A shell waiting on a foreground child can defer SIGTERM. Give the
    # root up to one second before signalling the rest of the snapshot.
    for _ in {1..20}; do
        ps_owns "$root" || break
        sleep 0.05
    done
    for entry in "${snapshot[@]}"; do
        pid=${entry%%:*}
        start=${entry#*:}
        [[ -n $start && $(ps_start_time "$pid" || true) == "$start" ]] || continue
        kill -TERM "$pid" 2>/dev/null || true
    done
}

# ps_spawn CMD...: start a background child that does not hold the desktop lock.
# Sets PS_PID.
ps_spawn() {
    "$@" 9>&- &
    PS_PID=$!
    PS_CHILDREN+=("$PS_PID")
    # An empty time (the child is already gone) means ps_owns never matches it.
    PS_STARTED[$PS_PID]=$(ps_start_time "$PS_PID" || true)
}

# ps_stop PID: stop one child we started (and what it started), and forget it.
ps_stop() {
    local pid=$1 kept=() owned=() p
    for p in "${PS_CHILDREN[@]}"; do
        if [[ $p == "$pid" ]]; then owned+=("$p"); else kept+=("$p"); fi
    done
    [[ ${#owned[@]} -eq 1 ]] || return 0
    ps_kill_tree "$pid"
    wait "$pid" 2>/dev/null || true
    unset "PS_STARTED[$pid]"
    PS_CHILDREN=("${kept[@]}")
}

ps_cleanup() {
    local pid
    for pid in "${PS_CHILDREN[@]}"; do ps_kill_tree "$pid"; done
    for pid in "${PS_CHILDREN[@]}"; do wait "$pid" 2>/dev/null || true; done
    PS_CHILDREN=()
    PS_STARTED=()
}

# ps_start_parent: start the private headless parent compositor in PS_PARENT_CMD
# and set PS_PARENT_SOCKET to its socket name, which is inside our private
# runtime directory. Fails closed with no parent command.
#
# The parent is wlroots-based (labwc or sway) and is always started with
# WLR_BACKENDS=headless, so it opens no GPU display, seat or input device. The
# check below confirms this from the running process, once it listens and before
# Hyprland connects.
ps_start_parent() {
    [[ -n ${PS_PARENT_CMD:-} ]] || ps_fail 'Hyprland has no allocator without a parent compositor or a DRM seat,
and the only parent it could use is your session, which a check must never use.
Name a private headless compositor in PS_PARENT_CMD (see scripts/lib/private-session.sh).'
    local cmd
    read -ra cmd <<< "$PS_PARENT_CMD"
    ps_spawn setpriv --no-new-privs env WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 "${cmd[@]}" \
        >"$PS_SCRATCH/parent.log" 2>&1
    PS_PARENT_PID=$PS_PID
    local sock
    for _ in {1..100}; do
        for sock in "$XDG_RUNTIME_DIR"/wayland-*; do
            [[ -S $sock ]] && PS_PARENT_SOCKET=$(basename -- "$sock") && break 2
        done
        if ! kill -0 "$PS_PARENT_PID" 2>/dev/null; then
            tail -15 "$PS_SCRATCH/parent.log" >&2
            ps_fail 'The private parent compositor exited.'
        fi
        sleep 0.1
    done
    [[ -n $PS_PARENT_SOCKET ]] || ps_fail 'The private parent compositor has no socket.'
    ps_assert_parent_headless
}

# ps_assert_parent_headless: the parent we started is a supported compositor
# running with only the headless backend and no link to another session or to
# the display hardware. Reads /proc for our own child only.
ps_assert_parent_headless() {
    local pid=$PS_PARENT_PID exe env_vars fd target
    ps_owns "$pid" || {
        tail -15 "$PS_SCRATCH/parent.log" >&2
        ps_fail 'The private parent compositor exited.'
    }
    exe=$(basename -- "$(readlink "/proc/$pid/exe" 2>/dev/null || true)")
    case $exe in
        labwc | sway) ;;
        *) ps_fail "Unsupported parent compositor '$exe': use labwc or sway, which start headless with WLR_BACKENDS=headless." ;;
    esac
    env_vars=$(tr '\0' '\n' < "/proc/$pid/environ")
    grep -qx 'WLR_BACKENDS=headless' <<< "$env_vars" ||
        ps_fail 'The parent compositor was not started with WLR_BACKENDS=headless.'
    if grep -qE '^(WAYLAND_DISPLAY|WAYLAND_SOCKET|DISPLAY)=' <<< "$env_vars"; then
        ps_fail 'The parent compositor has a display variable: it could reach another session.'
    fi
    # A headless compositor opens no display device or input device.
    for fd in /proc/"$pid"/fd/*; do
        target=$(readlink "$fd" 2>/dev/null || true)
        case $target in
            /dev/dri/card* | /dev/input/* | /dev/tty*)
                ps_fail "The parent compositor opened $target: it is not headless." ;;
        esac
    done
}

# ps_start_hyprland CONF: start the private Hyprland and export its signature
# and socket. Fails unless it is verifiably headless.
ps_start_hyprland() {
    local conf=$1 instance socket
    ps_start_parent
    ps_spawn env -u WAYLAND_SOCKET -u DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE \
        WAYLAND_DISPLAY="$PS_PARENT_SOCKET" AQ_BACKENDS=headless \
        Hyprland --config "$conf" >"$PS_SCRATCH/hyprland.log" 2>&1
    PS_HYPRLAND_PID=$PS_PID
    # The signature is the name of a directory in our private runtime directory.
    local lock
    for _ in {1..100}; do
        for lock in "$XDG_RUNTIME_DIR"/hypr/*/hyprland.lock; do
            [[ -f $lock ]] || continue
            instance=$(basename -- "$(dirname -- "$lock")")
            socket=$(sed -n 2p "$lock")
            [[ -n $socket ]] && break 2
        done
        if ! kill -0 "$PS_HYPRLAND_PID" 2>/dev/null; then
            tail -15 "$PS_SCRATCH/hyprland.log" >&2
            ps_fail 'Private Hyprland exited.'
        fi
        sleep 0.1
    done
    [[ -n ${instance:-} && -n ${socket:-} ]] || ps_fail 'Private Hyprland did not start.'
    export HYPRLAND_INSTANCE_SIGNATURE=$instance
    ps_assert_headless
    # Clients of the private instance use its socket, never another.
    export WAYLAND_DISPLAY=$socket
}

# ps_hyprctl ARGS...: hyprctl for the private instance only.
ps_hyprctl() {
    [[ -n ${HYPRLAND_INSTANCE_SIGNATURE:-} && -d $XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE ]] ||
        ps_fail 'No private Hyprland to talk to.'
    hyprctl "$@"
}

# ps_assert_headless: the private instance has only headless outputs (plus the
# one window in our private parent) and no connection to anything else. Asks the
# private instance only.
ps_assert_headless() {
    local pid=$PS_HYPRLAND_PID names env_display
    [[ -n $pid ]] && kill -0 "$pid" 2>/dev/null || ps_fail 'Private Hyprland is not running.'
    env_display=$(tr '\0' '\n' < "/proc/$pid/environ" | grep -E '^(WAYLAND_DISPLAY|WAYLAND_SOCKET|DISPLAY)=' || true)
    [[ $env_display == "WAYLAND_DISPLAY=$PS_PARENT_SOCKET" && -S $XDG_RUNTIME_DIR/$PS_PARENT_SOCKET ]] ||
        ps_fail "Private Hyprland was started with an unexpected display variable: $env_display"
    names=$(ps_hyprctl -j monitors all | jq -r '.[].name')
    # A WAYLAND-* output is a window in our private parent, never in your session.
    if [[ -n $names ]] && grep -qvE '^(HEADLESS|WAYLAND)-[0-9]+$' <<< "$names"; then
        ps_fail "Private Hyprland has an output that is not virtual: $(grep -vE '^(HEADLESS|WAYLAND)-[0-9]+$' <<< "$names" | tr '\n' ' ')"
    fi
    PS_HEADLESS_OUTPUTS=$(grep '^HEADLESS-' <<< "$names" || true)
    PS_ALL_OUTPUTS=$names
}

# ps_create_outputs N: add N virtual displays and check they are headless.
ps_create_outputs() {
    local count=$1 i
    for ((i = 0; i < count; i++)); do ps_hyprctl output create headless >/dev/null; done
    sleep 1
    ps_assert_headless
    [[ $(grep -c . <<< "$PS_HEADLESS_OUTPUTS") -ge $count ]] || ps_fail 'Headless outputs were not created.'
}

# ps_start_keyboard: a virtual keyboard, so apps report focus in the private
# session. It must outlive the run: without it the seat has no keyboard, so no
# window is active and no field has focus. The EXIT trap stops it; the hour is
# only a limit that no run reaches. wtype counts the time in 32-bit
# microseconds, so it must stay under 4294967 ms. Sets PS_KEYBOARD_PID.
ps_start_keyboard() {
    ps_spawn wtype -s 3600000 >/dev/null 2>&1
    PS_KEYBOARD_PID=$PS_PID
}

# ps_assert_keyboard: fail by name when the virtual keyboard has gone, instead of
# letting a later step report a missing field.
ps_assert_keyboard() {
    ps_owns "$PS_KEYBOARD_PID" ||
        ps_fail 'The private virtual keyboard is gone: no window can take focus.'
}

# ps_start_a11y: the private accessibility bus. Exports AT_SPI_BUS_ADDRESS.
ps_start_a11y() {
    local reply
    ps_spawn /usr/lib/at-spi-bus-launcher >"$PS_SCRATCH/a11y.log" 2>&1
    gdbus wait --session --timeout=10 org.a11y.Bus
    reply=$(gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.a11y.Bus.GetAddress)
    AT_SPI_BUS_ADDRESS=$(cut -d "'" -f2 <<< "$reply")
    export AT_SPI_BUS_ADDRESS
    [[ $AT_SPI_BUS_ADDRESS == unix:* ]] || ps_fail 'Private accessibility bus did not start.'
    ps_spawn /usr/lib/at-spi2-registryd >>"$PS_SCRATCH/a11y.log" 2>&1
    gdbus wait --address "$AT_SPI_BUS_ADDRESS" --timeout=10 org.a11y.atspi.Registry
    gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null
}
