#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/onboarding.md, section 5).
# Private-session check for #127 / checklist 8.1 (simulated re-login) and 9.2
# (gram reset --yes and reinstall round trip):
#   1. Pack a release bundle from the passed freshly-built gram binary and add-on.
#   2. Install into a throwaway $HOME with scripts/install.sh and a private
#      systemctl stand-in (never touching real systemd units, ~/.config, or
#      installed gram). Confirm first-run opens Setup once and not on restart.
#   3. Run `gram setup --yes` non-interactively and check `gram doctor` + add-on.
#   4. Simulate re-login (8.1): stop both private units, start them again the way
#      an enabled session login does without re-running Setup, and verify gram +
#      the fcitx5 add-on come back and Fix + Undo work.
#   5. Run `gram reset --yes`: verify installed/setup files are removed while
#      kept settings and Correction weights stay.
#   6. Reinstall with scripts/install.sh, confirm first-run Setup opens once,
#      run `gram setup --yes`, verify `gram doctor` and Fix + Undo work.
#
# Build first:
#   cargo build --locked -p gram
#   cmake -S addon -B target/addon -G Ninja && cmake --build target/addon
# Run via scripts/run-acceptance.sh --only '^check-reset-reinstall$'.
#
# Needs Hyprland (Lua config), labwc (or PS_PARENT_CMD), fcitx5, jq, rg, gdbus,
# wtype, desktop-file-validate, cc, GTK3 headers, and staged Correction assets.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        {
            if [[ -n ${HYPRLAND_INSTANCE_SIGNATURE:-} ]]; then
                (ps_hyprctl -j clients)
            fi
            tail -v -n 20 "$scratch"/systemd/*.log "$scratch"/{parent,hyprland}.log \
                "$XDG_STATE_HOME/gram/gram.log"
        } >&2 2>/dev/null || true
    fi
    exit 1
}
pass() { printf 'ok: %s\n' "$*"; }

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:?Pass the path to gram.}")
    addon_dir=$(realpath -- "${2:?Pass the path to the built add-on directory.}")
    proofbird_dir=$(realpath -- "${3:?Pass the path to the staged Proofbird directory.}")
    runtime_so=$(realpath -- "${4:?Pass the path to libonnxruntime.so.1.32.0.}")
    [[ -x $gram ]] || fail "gram binary is missing or not executable: $gram"
    [[ -f $addon_dir/libgramaddon.so ]] || fail "libgramaddon.so missing in $addon_dir"
    [[ -f $proofbird_dir/model.per-tensor.onnx ]] || fail "model.per-tensor.onnx missing in $proofbird_dir"
    [[ -f $runtime_so ]] || fail "ONNX Runtime library missing: $runtime_so"

    repo=$(dirname -- "$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")")
    runtime_dir=$(dirname -- "$runtime_so")
    onnx_license=${5:-}
    onnx_notices=${6:-}
    if [[ -z $onnx_license && -f $runtime_dir/onnxruntime-LICENSE ]]; then
        onnx_license=$runtime_dir/onnxruntime-LICENSE
    fi
    if [[ -z $onnx_notices && -f $runtime_dir/onnxruntime-ThirdPartyNotices.txt ]]; then
        onnx_notices=$runtime_dir/onnxruntime-ThirdPartyNotices.txt
    fi
    if [[ -z $onnx_license || -z $onnx_notices ]]; then
        pkg_runtime=$(uv run "$repo/scripts/prepare-proofbird.py" --runtime)
        pkg_root=$(dirname -- "$(dirname -- "$pkg_runtime")")
        onnx_license=${onnx_license:-$pkg_root/LICENSE}
        onnx_notices=${onnx_notices:-$pkg_root/ThirdPartyNotices.txt}
    fi
    [[ -f $onnx_license && -f $onnx_notices ]] || fail 'Missing ONNX Runtime LICENSE or ThirdPartyNotices.txt.'

    bundle_out=$(mktemp -d "$repo/target/acceptance-bundle-XXXXXX")
    # shellcheck disable=SC2064
    trap "rm -rf -- '$bundle_out'" EXIT
    # The all-provider development binary is only for the private fixture.
    fixture_args=()
    if [[ $("$gram" build-info) == development ]]; then fixture_args=(--fixture); fi
    bundle=$(
        "$repo/scripts/build-release.sh" "${fixture_args[@]}" \
            --binary "$gram" \
            --addon "$addon_dir/libgramaddon.so" \
            --runtime "$runtime_so" \
            --weights "$proofbird_dir/model.per-tensor.onnx" \
            --onnx-license "$onnx_license" \
            --onnx-notices "$onnx_notices" \
            --out "$bundle_out" | tail -n 1
    )
    [[ -f $bundle ]] || fail "build-release.sh did not produce bundle at: $bundle"
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$bundle" "$repo" "$proofbird_dir"
fi
shift
scratch=$1
bundle=$2
repo=$3
proofbird_dir=$4
# This check needs its own asset cache so the installer can copy the weights.
GRAM_PROOFBIRD_DIR= ps_begin "$scratch"
ps_stage_local_model

export HOME="$scratch/home"
export GRAM_SYSTEM_ROOT=""
export GRAM_OMARCHY="$scratch/omarchy"
export GRAM_APPLICATION_DIRS="$scratch/applications"
mkdir -m 700 -p "$HOME/.local/bin" "$scratch/bin" "$scratch/systemd" \
    "$GRAM_OMARCHY" "$GRAM_APPLICATION_DIRS" "$XDG_CONFIG_HOME/hypr" "$XDG_DATA_HOME/applications"
ln -sfn "$XDG_CONFIG_HOME" "$HOME/.config"
export PATH="$scratch/bin:$HOME/.local/bin:$PATH"
export SYSTEMCTL="$scratch/bin/systemctl"
export GRAM_SYSTEMCTL="$scratch/bin/systemctl"

cleanup_all() {
    local pid_file pid start now
    for pid_file in "$scratch"/systemd/*.pid; do
        [[ -f $pid_file ]] || continue
        IFS=: read -r pid start < "$pid_file" || true
        if [[ -n ${pid:-} && -n ${start:-} ]]; then
            now=$(ps_start_time "$pid" || true)
            if [[ $now == "$start" ]]; then
                PS_CHILDREN+=("$pid")
                PS_STARTED[$pid]=$start
            fi
        fi
    done
    ps_cleanup
}
trap cleanup_all EXIT

for cmd in labwc Hyprland fcitx5 jq rg gdbus wtype cc desktop-file-validate; do
    command -v "$cmd" >/dev/null 2>&1 || fail "Missing prerequisite: $cmd"
done

cat > "$GRAM_APPLICATION_DIRS/fixture-electron.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Fixture Electron
Exec=fixture-electron %U
X-Electron=true
DESKTOP

cat > "$XDG_CONFIG_HOME/hypr/hyprland.lua" <<'LUA'
package.path = os.getenv("XDG_CONFIG_HOME") .. "/?.lua;" .. package.path
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  animations = { enabled = false },
  input = { resolve_binds_by_sym = true },
  misc = { focus_on_activate = true, disable_hyprland_logo = true, force_default_wallpaper = 0, disable_watchdog_warning = true },
})
LUA

if [[ -z ${PS_PARENT_CMD:-} ]]; then
    mkdir -p "$scratch/labwc"
    printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
    export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
fi

ulimit -c 0
ps_start_hyprland "$XDG_CONFIG_HOME/hypr/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y

# Private systemctl stand-in managing only this private session's gram.service and
# omarchy-fcitx5.service inside $scratch, never touching the host user manager.
cat > "$scratch/bin/systemctl" <<SH
#!/usr/bin/env bash
set -euo pipefail
state_dir="$scratch/systemd"
mkdir -p "\$state_dir"
printf '%s\n' "\$*" >> "\$state_dir/calls.log"

[[ \${1:-} == --user ]] || exit 2
shift
while [[ \${1:-} == -q || \${1:-} == --quiet ]]; do shift; done
cmd=\${1:?Missing systemctl command}
shift

unit_file="$XDG_CONFIG_HOME/systemd/user/gram.service"
wants_link="$XDG_CONFIG_HOME/systemd/user/graphical-session.target.wants/gram.service"
env_file="\$state_dir/env"

pid_alive() {
    local pid_file="\$state_dir/\$1.pid" pid start stat now
    [[ -f \$pid_file ]] || return 1
    IFS=: read -r pid start < "\$pid_file" || return 1
    [[ -n \${pid:-} && -n \${start:-} ]] || return 1
    stat=\$(cat "/proc/\$pid/stat" 2>/dev/null || true)
    [[ -n \$stat ]] || return 1
    read -ra fields <<< "\${stat##*) }"
    now=\${fields[19]:-}
    [[ \$now == "\$start" ]]
}

record_pid() {
    local unit=\$1 pid=\$2 stat
    stat=\$(cat "/proc/\$pid/stat" 2>/dev/null || true)
    read -ra fields <<< "\${stat##*) }"
    printf '%s:%s\n' "\$pid" "\${fields[19]:-}" > "\$state_dir/\$unit.pid"
}

load_env() {
    local -a out=()
    local f line
    for f in "$XDG_CONFIG_HOME"/environment.d/*.conf "\$env_file"; do
        [[ -f \$f ]] || continue
        while IFS= read -r line || [[ -n \$line ]]; do
            [[ -z \$line || \$line == \#* ]] && continue
            [[ \$line == *=* ]] && out+=("\$line")
        done < "\$f"
    done
    ((\${#out[@]} == 0)) || printf '%s\0' "\${out[@]}"
}

start_unit() {
    local unit=\$1
    pid_alive "\$unit" && return 0
    local -a extra_env=()
    while IFS= read -r -d '' item; do
        [[ -n \$item ]] && extra_env+=("\$item")
    done < <(load_env)
    case \$unit in
        gram.service)
            [[ -f \$unit_file ]] || { echo "Unit gram.service not found." >&2; return 1; }
            local exec_line
            exec_line=\$(awk -F= '/^ExecStart=/ { print substr(\$0, 11); exit }' "\$unit_file")
            [[ -n \$exec_line ]] || { echo "ExecStart missing in gram.service" >&2; return 1; }
            local -a cmd_args
            read -ra cmd_args <<< "\$exec_line"
            nohup env GRAM_TRACE_SURFACES=1 "\${extra_env[@]}" "\${cmd_args[@]}" \
                </dev/null >>"\$state_dir/gram.log" 2>&1 &
            record_pid gram.service \$!
            ;;
        omarchy-fcitx5.service)
            local dropin="$XDG_CONFIG_HOME/systemd/user/omarchy-fcitx5.service.d/gram.conf"
            if [[ -f \$dropin ]]; then
                local line
                while IFS= read -r line || [[ -n \$line ]]; do
                    if [[ \$line == Environment=* ]]; then
                        extra_env+=("\${line#Environment=}")
                    fi
                done < "\$dropin"
            fi
            nohup env "\${extra_env[@]}" fcitx5 --disable clipboard,notificationitem,superwhisper \
                </dev/null >>"\$state_dir/fcitx5.log" 2>&1 &
            record_pid omarchy-fcitx5.service \$!
            ;;
        *)
            echo "Unknown private unit: \$unit" >&2
            return 1
            ;;
    esac
}

stop_unit() {
    local unit=\$1 pid_file="\$state_dir/\$1.pid" pid start
    if pid_alive "\$unit"; then
        IFS=: read -r pid start < "\$pid_file"
        kill -TERM "\$pid" 2>/dev/null || true
        for _ in {1..50}; do
            pid_alive "\$unit" || break
            sleep 0.1
        done
    fi
    rm -f "\$pid_file"
}

case \$cmd in
    daemon-reload)
        exit 0
        ;;
    enable)
        for u in "\$@"; do
            [[ \$u == gram.service ]] || exit 1
            [[ -f \$unit_file ]] || exit 1
            mkdir -p "\$(dirname "\$wants_link")"
            ln -sfn ../gram.service "\$wants_link"
        done
        ;;
    disable)
        for u in "\$@"; do
            [[ \$u == gram.service ]] || exit 1
            rm -f "\$wants_link"
        done
        ;;
    is-enabled)
        [[ \${1:-} == gram.service && -f \$unit_file && -L \$wants_link ]]
        ;;
    is-active)
        pid_alive "\${1:?Missing unit}"
        ;;
    start)
        for u in "\$@"; do start_unit "\$u"; done
        ;;
    stop)
        for u in "\$@"; do stop_unit "\$u"; done
        ;;
    restart)
        for u in "\$@"; do stop_unit "\$u"; start_unit "\$u"; done
        ;;
    set-environment)
        touch "\$env_file"
        for pair in "\$@"; do
            key=\${pair%%=*}
            awk -v k="\$key=" 'index(\$0, k) != 1' "\$env_file" > "\$env_file.tmp"
            printf '%s\n' "\$pair" >> "\$env_file.tmp"
            mv "\$env_file.tmp" "\$env_file"
        done
        ;;
    unset-environment)
        [[ -f \$env_file ]] || exit 0
        for key in "\$@"; do
            awk -v k="\$key=" 'index(\$0, k) != 1' "\$env_file" > "\$env_file.tmp"
            mv "\$env_file.tmp" "\$env_file"
        done
        ;;
    *)
        echo "Unsupported systemctl subcommand: \$cmd" >&2
        exit 2
        ;;
esac
SH
chmod +x "$scratch/bin/systemctl"

# Build the GTK3 entry fixture for Fix + Ctrl+Z undo checks.
cc -x c - -o "$scratch/gtk-fixture" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <stdio.h>
#include <gtk/gtk.h>

static FILE *texts;

static void changed(GtkEditable *entry, gpointer unused) {
    (void)unused;
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
}

int main(int argc, char **argv) {
    texts = fopen(argv[1], "w");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram reset fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 500, 160);
    GtkWidget *entry = gtk_entry_new();
    gtk_entry_set_text(GTK_ENTRY(entry), "teh dog and recieve it");
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
    g_signal_connect(entry, "changed", G_CALLBACK(changed), NULL);
    gtk_container_add(GTK_CONTAINER(window), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    gtk_main();
    return 0;
}
C

wait_until() {
    local what=$1; shift
    local deadline=$((SECONDS + 45))
    while ((SECONDS < deadline)); do "$@" >/dev/null 2>&1 && return 0; sleep 0.1; done
    fail "Timed out waiting for: $what"
}
window_count() { ps_hyprctl -j clients | jq '[.[] | select(.class == "gram")] | length'; }
windows_are() { [[ $(window_count) == "$1" ]]; }
window_address() { ps_hyprctl -j clients | jq -r '[.[] | select(.class == "gram")][0].address'; }
bus_has() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$1" | grep -q 'true'
}
close_gram_window() {
    ps_hyprctl dispatch "hl.dsp.window.close({ window = \"address:$(window_address)\" })" >/dev/null
    wait_until 'gram window to close' windows_are 0
}
assert_addon_version() {
    local expected version
    expected=$(<"$repo/addon/VERSION")
    version=$(gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
        --method org.gram.Addon3.Version | cut -d "'" -f2)
    [[ $version == "$expected" ]] || fail "Unexpected add-on version '$version', expected '$expected'."
}
verify_fix_and_undo() {
    local -a fixture_env=()
    if [[ -f $XDG_CONFIG_HOME/environment.d/gram.conf ]]; then
        while IFS= read -r line || [[ -n $line ]]; do
            [[ -n $line && $line == *=* ]] && fixture_env+=("$line")
        done < "$XDG_CONFIG_HOME/environment.d/gram.conf"
    fi
    ps_spawn env "${fixture_env[@]}" "$scratch/gtk-fixture" "$scratch/texts"
    local fixture_pid=$PS_PID
    wait_until 'fixture focus' bash -c "hyprctl -j activewindow | jq -e --argjson pid '$fixture_pid' '.pid == \$pid'"
    wait_until 'fcitx5 input context' bash -c 'gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon --method org.gram.Addon3.CanCatch | grep -q true'
    # Trigger Fix with Super+. via Hyprland bind (and check Shift_L tap so first key is never lost).
    wtype -M shift -s 80 -m shift -s 80 -M logo -s 100 -k period -s 100 -m logo
    wait_until 'Fix to correct text' bash -c '[[ $(tail -n 1 "'"$scratch"'/texts") == "The dog and receive it" ]]'
    wtype -M shift -s 80 -m shift -s 80 -M ctrl -s 100 -k z -s 100 -m ctrl
    wait_until 'Ctrl+Z undo to restore text' bash -c '[[ $(tail -n 1 "'"$scratch"'/texts") == "teh dog and recieve it" ]]'
    ps_stop "$fixture_pid"
}

rev="1b999f25dd798388efa517dd0ab7c8746b90b75c"
model_dir="$XDG_DATA_HOME/gram/corrections/proofbird/$rev"
weights="$model_dir/model.per-tensor.onnx"
# Stage metadata for offline verification. Leave the weights for the bundle installer.
mkdir -p "$model_dir"
cp -- "$proofbird_dir"/{config.json,tokenizer.json,verb-form-vocab.txt} "$model_dir/"
[[ ! -e $weights && ! -L $weights ]] || fail 'Correction weights are already present before first install.'

# 1. First install into throwaway $HOME.
systemctl --user start omarchy-fcitx5.service
systemctl --user is-active omarchy-fcitx5.service || fail 'Private omarchy-fcitx5.service did not stay active.'

GRAM_BUNDLE="$bundle" sh "$repo/scripts/install.sh"
[[ -f $weights && ! -L $weights ]] && cmp -s -- "$proofbird_dir/model.per-tensor.onnx" "$weights" ||
    fail 'First install did not copy the bundle weights into the private model cache.'
pass 'First install copied the bundle weights into the private model cache'
systemctl --user is-enabled gram.service || fail 'gram.service was not enabled on install.'
systemctl --user is-active gram.service || fail 'gram.service is not active after install.'
gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram daemon did not register on private bus.'

wait_until 'first-run Setup window to open once' windows_are 1
[[ ! -e $XDG_DATA_HOME/gram/first-run ]] || fail 'first-run marker was not cleared after Setup opened.'
close_gram_window

systemctl --user restart gram.service
gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram daemon did not return after restart.'
sleep 2
windows_are 0 || fail 'Setup opened again on restart when first-run was already cleared.'

[[ -L $HOME/.local/bin/gram ]] || fail '~/.local/bin/gram symlink missing.'
[[ -x $XDG_DATA_HOME/gram/versions/current/gram ]] || fail 'versions/current/gram missing.'
[[ -f $XDG_DATA_HOME/gram/install-complete ]] || fail 'install-complete marker missing.'
[[ -f $XDG_DATA_HOME/fcitx5/addon/gram.conf ]] || fail 'fcitx5/addon/gram.conf missing.'
[[ -f $XDG_DATA_HOME/applications/gram.desktop ]] || fail 'gram.desktop missing.'
desktop-file-validate "$XDG_DATA_HOME/applications/gram.desktop" || fail 'installed gram.desktop failed validation.'
[[ -f $XDG_DATA_HOME/icons/hicolor/scalable/apps/gram.svg ]] || fail 'gram.svg icon missing.'
[[ -f $XDG_DATA_HOME/icons/hicolor/symbolic/apps/gram.tray-symbolic.svg ]] || fail 'tray icon missing.'
[[ -f $XDG_CONFIG_HOME/systemd/user/gram.service ]] || fail 'gram.service unit missing.'
pass 'First install via install.sh created all files, enabled/started gram.service, and opened Setup once'

# 2. Non-interactive Setup (`gram setup --yes`).
"$HOME/.local/bin/gram" setup --yes
wait_until 'org.gram.Addon on private bus after setup' bus_has org.gram.Addon
assert_addon_version

doctor_out=$("$HOME/.local/bin/gram" doctor)
for check in 'Accessibility: ✓' 'Input method: ✓' 'Keys: ✓' 'Correction assets: ✓'; do
    grep -qF "$check" <<< "$doctor_out" || fail "gram doctor missing '$check':\n$doctor_out"
done
[[ -f $XDG_DATA_HOME/applications/fixture-electron.desktop ]] || fail 'Electron launcher override missing.'
[[ -f $XDG_CONFIG_HOME/hypr/gram.lua ]] || fail 'hypr/gram.lua missing after setup.'
grep -qF 'hypr.gram' "$XDG_CONFIG_HOME/hypr/hyprland.lua" || fail 'hyprland.lua missing require("hypr.gram").'
[[ -f $XDG_CONFIG_HOME/environment.d/gram.conf ]] || fail 'environment.d/gram.conf missing after setup.'
pass 'gram setup --yes configured text access, fcitx5 add-on, keys, and gram doctor passes'

# 3. Simulated re-login (checklist 8.1): stop both units and start enabled units fresh without Setup.
systemctl --user stop gram.service omarchy-fcitx5.service
wait_until 'org.gram.Gram to stop on simulated logout' bash -c '! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gram.Gram | grep -q true'
wait_until 'org.gram.Addon to stop on simulated logout' bash -c '! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gram.Addon | grep -q true'

systemctl --user is-enabled gram.service || fail 'gram.service must be enabled for login.'
systemctl --user start omarchy-fcitx5.service
systemctl --user start gram.service
gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram.service did not come back on simulated login.'
wait_until 'org.gram.Addon on private bus after simulated login' bus_has org.gram.Addon
sleep 2
windows_are 0 || fail 'Setup opened on simulated re-login.'

doctor_relogin=$("$HOME/.local/bin/gram" doctor)
grep -qF 'Input method: ✓' <<< "$doctor_relogin" || fail "Input method not ready after simulated login:\n$doctor_relogin"
assert_addon_version
verify_fix_and_undo
pass 'Simulated re-login: gram and fcitx5 add-on came back without Setup and Fix + Undo work'

# 4. `gram reset --yes` (checklist 9.2a): keep user config & weights, remove installed/setup files.
cat > "$XDG_CONFIG_HOME/gram/config.toml" <<'TOML'
[always_on]
pause_ms = 1200

[hotkeys]
fix = "Super+Alt+F9"
TOML
sleep 0.3

"$HOME/.local/bin/gram" reset --yes
! systemctl --user is-active gram.service || fail 'gram.service is still active after reset.'
wait_until 'org.gram.Gram to leave the bus after reset' bash -c '! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gram.Gram | grep -q true'
wait_until 'org.gram.Addon to unload after reset' bash -c '! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gram.Addon | grep -q true'

for absent in \
    "$XDG_CONFIG_HOME/systemd/user/gram.service" \
    "$XDG_CONFIG_HOME/systemd/user/graphical-session.target.wants/gram.service" \
    "$HOME/.local/bin/gram" \
    "$XDG_DATA_HOME/gram/versions" \
    "$XDG_DATA_HOME/gram/first-run" \
    "$XDG_DATA_HOME/gram/install-complete" \
    "$XDG_DATA_HOME/gram/setup-complete" \
    "$XDG_DATA_HOME/applications/gram.desktop" \
    "$XDG_DATA_HOME/icons/hicolor/scalable/apps/gram.svg" \
    "$XDG_DATA_HOME/icons/hicolor/symbolic/apps/gram.tray-symbolic.svg" \
    "$XDG_DATA_HOME/icons/hicolor/48x48/apps/gram.png" \
    "$XDG_DATA_HOME/fcitx5/addon/gram.conf" \
    "$XDG_CONFIG_HOME/systemd/user/omarchy-fcitx5.service.d/gram.conf" \
    "$XDG_CONFIG_HOME/hypr/gram.lua" \
    "$XDG_DATA_HOME/gram/hypr-gram.lua.written" \
    "$XDG_CONFIG_HOME/environment.d/gram.conf" \
    "$XDG_DATA_HOME/applications/fixture-electron.desktop" \
    "$XDG_DATA_HOME/applications/fixture-electron.desktop.gram-source" \
    "$XDG_DATA_HOME/applications/fixture-electron.desktop.gram-written" \
    "$XDG_DATA_HOME/applications/fixture-electron.desktop.gram-kind"
do
    [[ ! -e $absent && ! -L $absent ]] || fail "Reset left behind: $absent"
done

! grep -qF 'hypr.gram' "$XDG_CONFIG_HOME/hypr/hyprland.lua" || fail 'hyprland.lua still requires hypr.gram.'
for flag_file in "$XDG_CONFIG_HOME/chromium-flags.conf" "$XDG_CONFIG_HOME/electron-flags.conf"; do
    if [[ -e $flag_file ]] && grep -qF -- '--force-renderer-accessibility' "$flag_file"; then
        fail "Flag file still has gram flag after reset: $flag_file"
    fi
done
[[ -f $XDG_CONFIG_HOME/gram/config.toml ]] || fail 'config.toml was deleted by non-purge reset.'
! grep -qF '[hotkeys]' "$XDG_CONFIG_HOME/gram/config.toml" || fail '[hotkeys] remained in config.toml after reset.'
grep -qF 'pause_ms = 1200' "$XDG_CONFIG_HOME/gram/config.toml" || fail '[always_on] setting was lost on reset.'
[[ -f $weights ]] ||
    fail 'Correction weights were deleted by non-purge reset.'
pass 'gram reset --yes removed install, units, desktop/flag/key files, and [hotkeys] while keeping user settings'

# 5. Reinstall round trip (checklist 9.2b & 9.2c).
GRAM_BUNDLE="$bundle" sh "$repo/scripts/install.sh"
systemctl --user is-enabled gram.service || fail 'gram.service was not re-enabled on reinstall.'
systemctl --user is-active gram.service || fail 'gram.service is not active after reinstall.'
gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram daemon did not register after reinstall.'

wait_until 'first-run Setup window after reinstall' windows_are 1
[[ ! -e $XDG_DATA_HOME/gram/first-run ]] || fail 'first-run marker was not cleared after reinstall Setup.'
close_gram_window

systemctl --user restart gram.service
gdbus wait --session --timeout=45 org.gram.Gram || fail 'gram daemon did not restart cleanly after reinstall.'
sleep 2
windows_are 0 || fail 'Setup opened again on restart after reinstall.'

"$HOME/.local/bin/gram" setup --yes
wait_until 'org.gram.Addon on private bus after reinstall setup' bus_has org.gram.Addon
assert_addon_version
doctor_final=$("$HOME/.local/bin/gram" doctor)
for check in 'Accessibility: ✓' 'Input method: ✓' 'Keys: ✓' 'Correction assets: ✓'; do
    grep -qF "$check" <<< "$doctor_final" || fail "Post-reinstall gram doctor missing '$check':\n$doctor_final"
done
verify_fix_and_undo
pass 'Reinstall round trip: Setup opened once, gram setup --yes succeeded, and Fix + Undo work'

printf 'All reset, reinstall, and simulated re-login checks passed.\n'
