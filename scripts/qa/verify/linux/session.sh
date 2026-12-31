#!/usr/bin/env bash
# One editor per private session. Share only the fixture inputs and evidence directory.
set -euo pipefail
umask 077
ulimit -c 0
trap 'exit 143' TERM
trap 'exit 130' INT
here=$(dirname "$(realpath -- "$0")")
source "$here/../../../lib/private-session.sh"
if [[ $1 != --inside ]]; then
    ps_enter "$here/session.sh" "$@"
fi
shift
scratch=$1 build=$2 out=$3 editor=$4 tier=$5
ps_begin "$scratch"
[[ $(ip -o link show | wc -l) == 1 && -d /sys/class/net/lo ]] || ps_fail 'Expected loopback only.'
export HOME="$scratch/home" XDG_CONFIG_DIRS="$scratch/config" XDG_DATA_DIRS=/usr/share
export GRAM_APPLICATION_DIRS="$scratch/applications" GSETTINGS_BACKEND=keyfile
mkdir "$HOME" "$GRAM_APPLICATION_DIRS" "$scratch/labwc" "$scratch/profile"
mkdir -p "$XDG_DATA_HOME/gram" "$XDG_CONFIG_HOME/gram"
gram="$build/release/gram"
ln -s "$gram" "$scratch/gram"
runtime=runtime/llama-b12867-vulkan
dest="$XDG_DATA_HOME/gram/rewrite"
mkdir -p "$dest/runtime" "$dest/${MODEL_FILE%/*}"
cp --reflink=auto -- "$GRAM_ACCEPTANCE_REWRITE_DIR/$MODEL_FILE" "$dest/$MODEL_FILE"
echo "$MODEL_SHA  $dest/$MODEL_FILE" | sha256sum --check
echo "model=$tier sha256=$MODEL_SHA"
cp -a --reflink=auto -- "$GRAM_ACCEPTANCE_REWRITE_DIR/$runtime" "$dest/runtime/"
if [[ $editor == setup ]]; then
    touch "$XDG_DATA_HOME/gram/first-run"
else
    printf '[rewrite]\nlocal_model = "%s"\n[always_on]\nenabled = false\n' "$tier" >"$XDG_CONFIG_HOME/gram/config.toml"
fi
echo '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>' >"$scratch/labwc/rc.xml"
export PS_PARENT_CMD="env WLR_RENDERER=gles2 labwc --config-dir $scratch/labwc"
cat >"$scratch/hyprland.lua" <<LUA
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = ${SCALE:-1} })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false }, animations = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
  input = { resolve_binds_by_sym = true },
})
local function bind(keys, action)
  hl.bind(keys, hl.dsp.exec_cmd("$scratch/gram trigger " .. action .. " >>$scratch/keys.log 2>&1"),
    { description = "gram " .. action })
end
bind("SUPER + PERIOD", "fix")
bind("SUPER + SHIFT + PERIOD", "review")
bind("SUPER + ALT + PERIOD", "rewrite")
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y
mkdir -p "$XDG_DATA_HOME/fcitx5/addon"
cp "$build/addon/gram.conf" "$XDG_DATA_HOME/fcitx5/addon/"
ps_spawn fcitx5 --disable clipboard,notificationitem,superwhisper >"$scratch/fcitx5.log" 2>&1
gdbus wait --session --timeout=15 org.gram.Addon
gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon --method org.gram.Addon3.Version
ps_spawn env GRAM_TRACE_SURFACES=1 GRAM_LOG=trace "$gram" daemon >"$out/daemon.log" 2>&1
pid=$PS_PID
daemon_pid=$pid
gdbus wait --session --timeout=45 org.gram.Gram

if [[ $editor != setup ]]; then
    url="file://$scratch/editor.html#$editor"
    cp "$here/editor.html" "$scratch/editor.html"
    flags=(--user-data-dir="$scratch/profile" --password-store=basic --no-first-run
        --no-default-browser-check --disable-extensions --disable-background-networking
        --disable-component-update --disable-sync --ozone-platform=wayland
        --enable-wayland-ime --wayland-text-input-version=3 --force-renderer-accessibility)
    case $editor in
        chromium)
            chromium --version
            ps_spawn env ACCESSIBILITY_ENABLED=1 chromium "${flags[@]}" --app="$url" >"$scratch/browser.log" 2>&1 ;;
        electron)
            ps_spawn env ACCESSIBILITY_ENABLED=1 "$GRAM_CHECK_ELECTRON" "${flags[@]}" "$here/electron.js" "$url" >"$scratch/browser.log" 2>&1 ;;
        gecko)
            cat >"$scratch/profile/user.js" <<'JS'
user_pref("browser.aboutwelcome.enabled", false);
user_pref("zen.welcome-screen.seen", true);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
JS
            zen-browser --version
            ps_spawn env MOZ_ENABLE_WAYLAND=1 GNOME_ACCESSIBILITY=1 zen-browser --no-remote --profile "$scratch/profile" "$url" >"$scratch/browser.log" 2>&1 ;;
        *) ps_fail 'Unknown editor.' ;;
    esac
    pid=$PS_PID
    echo "editor=$editor pid=$pid"
fi
ps_assert_headless
ps_assert_keyboard
status=0
python3 -B "$here/drive.py" "$scratch" "$out" "$editor" "$pid" "$tier" || status=$?
# Record the model passed to the private server. Never copy process arguments.
if [[ $editor != setup ]] && ps_owns "$daemon_pid"; then
    while IFS=: read -r child start; do
        [[ $(ps_start_time "$child" || true) == "$start" ]] || continue
        if [[ $(readlink "/proc/$child/exe" || true) == "$dest/$runtime/llama-server" ]] &&
            grep -Fxzq -- "$dest/$MODEL_FILE" "/proc/$child/cmdline"; then
            echo "llama-server started with $MODEL_FILE"
        fi
    done < <(ps_tree "$daemon_pid")
fi
for log in "$scratch/keys.log" "$XDG_STATE_HOME/gram/gram.log"; do
    if [[ -f $log ]]; then cp "$log" "$out/"; fi
done
exit "$status"
