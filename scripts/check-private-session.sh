#!/usr/bin/env bash
# Self-test for scripts/lib/private-session.sh. Shows that the private session
# cannot reach yours, then starts the private Hyprland and shows that it owns
# only virtual outputs. Needs Hyprland, jq and dbus, and for the Hyprland part a
# private headless parent compositor in PS_PARENT_CMD (see the library). Takes the
# shared desktop lock itself. Opens nothing in your session.
#   WAYLAND_DISPLAY=wayland-bogus DISPLAY=:99 scripts/check-private-session.sh
# runs it with variables that would reach another session; they must be dropped.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

if [[ ${1:-} != --inside ]]; then
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")"
fi
shift
scratch=$1
ps_begin "$scratch"

echo "runtime dir:  $XDG_RUNTIME_DIR"
for name in WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY HYPRLAND_INSTANCE_SIGNATURE; do
    echo "$name: ${!name:-<unset>}"
done
[[ ! -e /proc/self/fd/9 ]] || ps_fail 'this shell holds fd 9'
echo 'fd 9 in this shell: closed'

# Children never hold the desktop lock, and ps_stop touches only its own child.
ps_spawn sleep 60
first=$PS_PID
ps_spawn sleep 60
second=$PS_PID
for pid in "$first" "$second"; do
    [[ ! -e /proc/$pid/fd/9 ]] || ps_fail "pid $pid holds fd 9"
done
echo 'children without fd 9: yes'
ps_stop "$first"
[[ " ${PS_CHILDREN[*]} " != *" $first "* ]] || ps_fail 'a stopped child is still on the cleanup list'
! kill -0 "$first" 2>/dev/null || ps_fail 'a stopped child is still running'
kill -0 "$second" 2>/dev/null || ps_fail 'ps_stop stopped a child it was not asked to stop'
ps_stop 999999   # not ours: nothing happens
ps_stop "$second"
echo 'ps_stop stops only the child it is given, and drops it from the cleanup list: yes'

# A process we can still talk to: a signalled child can linger as a zombie
# (kill -0 still succeeds) until its parent is reaped, so the state is checked.
ps_alive() {
    local state
    state=$(awk '{print $3}' "/proc/$1/stat" 2>/dev/null) || return 1
    [[ $state != Z ]]
}

# A child that exited on its own is not ours any more, and nor is a process that
# reused its PID: the recorded start time no longer matches, so no signal goes out.
ps_spawn true
gone=$PS_PID
wait "$gone" || true
! ps_owns "$gone" || ps_fail 'an exited child is still treated as ours'
ps_spawn sleep 60
stranger=$PS_PID
PS_STARTED[$stranger]=$((PS_STARTED[$stranger] + 1))   # as if the PID was reused
! ps_owns "$stranger" || ps_fail 'a reused PID is treated as ours'
ps_kill_tree "$stranger"
ps_alive "$stranger" || ps_fail 'a signal reached a process that is not ours'
PS_STARTED[$stranger]=$((PS_STARTED[$stranger] - 1))
ps_stop "$stranger"
echo 'no signal goes to an exited child or a reused PID: yes'

# ps_kill_tree walks the whole tree, so the start-time check must cover every
# member, not only the root: a descendant that exits while the walk runs may have
# its PID reused by a stranger before its turn. The override below reports a
# moving start time for one descendant, as a reused PID would. The read count
# lives in a file because ps_start_time is called in a command substitution,
# where shell variables do not survive.
ps_spawn bash -c 'sleep 60 & sleep 60'
tree_root=$PS_PID
for _ in {1..50}; do
    mapfile -t tree_children < <(pgrep -P "$tree_root")
    [[ ${#tree_children[@]} -eq 2 ]] && break
    sleep 0.02
done
[[ ${#tree_children[@]} -eq 2 ]] || ps_fail 'the fixture children never started.'
victim=${tree_children[0]}
victim_start=$(ps_start_time "$victim")
eval "$(declare -f ps_start_time | sed 's/ps_start_time/ps_real_start_time/')"
reads=$scratch/start-time-reads
echo 0 > "$reads"
ps_start_time() {
    if [[ $1 == "$victim" ]]; then
        printf '%s\n' "$(( $(<"$reads") + 1 ))" | tee "$reads"
    else
        ps_real_start_time "$@"
    fi
}
signals=$scratch/tree-signals
kill() {
    printf '%s\n' "${@: -1}" >> "$signals"
    builtin kill "$@"
}
started=$SECONDS
ps_kill_tree "$tree_root"
unset -f kill
eval "$(declare -f ps_real_start_time | sed 's/ps_real_start_time/ps_start_time/')"
unset -f ps_real_start_time
[[ $(ps_start_time "$victim" || true) == "$victim_start" ]] && ps_alive "$victim" ||
    ps_fail 'a tree member whose start time moved was signalled.'
kill "$victim" 2>/dev/null || true
wait "$tree_root" 2>/dev/null || true
read -r first_signal < "$signals"
[[ $first_signal == "$tree_root" ]] || ps_fail 'the root was not signalled first.'
grep -Fxq "${tree_children[1]}" "$signals" || ps_fail 'a surviving child was not signalled.'
(( SECONDS - started < 5 )) || ps_fail 'stopping the process tree took too long.'
echo 'ps_kill_tree signals the root first: yes'
echo 'ps_kill_tree checks the start time of every tree member, not only the root: yes'

# A root that traps SIGTERM defers it until its foreground child exits, so it
# outlives the root-first wait. ps_kill_tree must give up waiting and signal
# the child; an unbounded wait would stall here for 60 s.
ps_spawn bash -c 'trap "exit 0" TERM; sleep 60'
deferred_root=$PS_PID
deferred_child=
for _ in {1..50}; do
    deferred_child=$(pgrep -P "$deferred_root" || true)
    [[ -n $deferred_child ]] && break
    sleep 0.02
done
[[ -n $deferred_child ]] || ps_fail 'the deferring fixture child never started.'
started=$SECONDS
ps_stop "$deferred_root"
(( SECONDS - started < 5 )) || ps_fail 'a root that defers SIGTERM stalled the stop.'
! ps_alive "$deferred_child" || ps_fail 'the child of a deferring root survived.'
echo 'ps_kill_tree keeps the wait bounded when the root defers SIGTERM: yes'

cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
LUA
ps_start_hyprland "$scratch/hyprland.lua"
echo "instance:  $HYPRLAND_INSTANCE_SIGNATURE (pid $PS_HYPRLAND_PID)"
echo "socket:    $WAYLAND_DISPLAY (inside $XDG_RUNTIME_DIR)"
echo "outputs at start: $(tr '\n' ' ' <<< "${PS_ALL_OUTPUTS:-none}")"
ps_create_outputs 2
echo "outputs after create: $(tr '\n' ' ' <<< "$PS_ALL_OUTPUTS")"
echo "instances in the private runtime dir: $(find "$XDG_RUNTIME_DIR/hypr" -mindepth 1 -maxdepth 1 -type d | wc -l)"
echo 'PASS'
