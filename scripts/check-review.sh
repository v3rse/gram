#!/usr/bin/env bash
# Live check for Review (GRAM-35): accept, skip and stop one Correction at a time with focus
# kept in the field, and the no-key-catch fallback.
#
# From an Omarchy session:
#   cargo build --locked -p gram
#   cmake -S addon -B target/addon -G Ninja && cmake --build target/addon
#   scripts/check-review.sh target/debug/gram target/addon
#
# Needs Hyprland, labwc (the private headless parent compositor), fcitx5, wtype, jq, rg,
# at-spi2-core, dbus and gdbus. GTK3 headers (and a C compiler) run the GTK3 case. Qt5
# widgets headers (and g++) run the fallback case. chromium runs the Chromium case. A case
# whose tools are missing is reported as skipped, never as passed. Firefox is not here:
# it is a check for the user's laptop (GRAM-48).
# The Correction assets must be installed as for scripts/check-privacy.sh; GRAM_PROOFBIRD_DIR
# can point at them.
#
# It runs on scripts/lib/private-session.sh (GRAM-32): a private headless Hyprland on a
# private labwc, its own D-Bus, accessibility bus and fcitx5. Nothing opens in your session
# and your fcitx5 is never touched or replaced. The script takes the shared desktop lock
# itself; don't wrap it in flock.
#
# GRAM_CHECK_CASES="gtk3 qt5 chromium" picks the cases. GRAM_CHECK_LEASE=1 adds a 65 s run
# that pauses the daemon and checks the add-on lets go of Enter on its own.
set -euo pipefail
[[ -z ${GRAM_CHECK_TRACE:-} ]] || set -x

here=$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")
# shellcheck source=scripts/lib/private-session.sh
source "$here/lib/private-session.sh"

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    addon=$(realpath -- "${2:-target/addon}")
    [[ -x $gram ]] || ps_fail 'Build gram first with cargo build --locked -p gram.'
    [[ -f $addon/libgramaddon.so && -f $addon/gram.conf ]] ||
        ps_fail 'Build the add-on first: cmake -S addon -B target/addon -G Ninja && cmake --build target/addon.'
    command -v labwc >/dev/null ||
        ps_fail 'labwc is not installed, so there is no private parent compositor. Live checks are pending.'
    model_path=gram/corrections/proofbird/1b999f25dd798388efa517dd0ab7c8746b90b75c
    model=$(realpath -- "${GRAM_PROOFBIRD_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/$model_path}")
    [[ -d $model ]] || ps_fail 'Install the Correction assets first (docs/correction-assets.md).'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$addon" "$model" "$model_path"
fi

shift
scratch=$1 gram=$2 addon=$3 model=$4 model_path=$5
ps_begin "$scratch"
# The lease case stops the daemon with SIGSTOP. A stopped process does not act on the
# SIGTERM cleanup sends it, so every way out of the script resumes it first.
daemon_stopped=
resume_daemon() {
    [[ -z $daemon_stopped ]] || kill -CONT "$daemon_pid" 2>/dev/null || true
    daemon_stopped=
}
trap 'resume_daemon; ps_cleanup' EXIT
fail() {
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        {
            echo '--- gram.log ---'; tail -n 30 "$scratch/gram.log"
            echo '--- keys ---'; cat "$scratch/keys"
            echo '--- addon-bus ---'; tail -n 45 "$scratch/addon-bus"
        } >&2 2>/dev/null || true
    fi
    ps_fail "$*"
}
ok() { printf 'ok: %s\n' "$*"; }
skip() { printf 'SKIPPED: %s\n' "$*"; skipped+=("$*"); }
skipped=()

# The tools Review needs only if the case runs.
for tool in Hyprland labwc fcitx5 wtype jq rg gdbus; do
    command -v "$tool" >/dev/null || fail "$tool is required."
done

# A private labwc is the parent Hyprland needs for an allocator. It stays headless.
mkdir "$scratch/labwc"
printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
-- What Setup installs later (GRAM-41): surfaces appear without the compositor's fade.
hl.layer_rule({ name = "gram_status", match = { namespace = "gram-status" }, no_anim = true })
LUA
ulimit -c 0
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y

# The Correction model, linked into the private data dir where the daemon looks.
mkdir -p "$XDG_DATA_HOME/${model_path%/*}"
ln -sfn "$model" "$XDG_DATA_HOME/$model_path"
# The add-on loads from the private data dir, through an absolute Library path.
mkdir -p "$XDG_DATA_HOME/fcitx5/addon"
cp "$addon/gram.conf" "$XDG_DATA_HOME/fcitx5/addon/gram.conf"
ps_spawn fcitx5 --disable clipboard,notificationitem,superwhisper >"$scratch/fcitx5.log" 2>&1
gdbus wait --session --timeout=15 org.gram.Addon || fail 'fcitx5 did not load the gram add-on.'
# What crosses the add-on's D-Bus interface (key names and metadata only).
ps_spawn stdbuf -oL dbus-monitor --session "destination='org.gram.Addon'" "interface='org.gram.Addon3'" \
    >"$scratch/addon-bus" 2>&1

export RUST_LOG=trace GRAM_TRACE_SURFACES=1
ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
daemon_pid=$PS_PID
gdbus wait --session --timeout=60 org.gram.Gram || fail 'The gram daemon did not start.'

original='We was waiting. Fix teh quick fox.'
accepted_first='We were waiting. Fix teh quick fox.'
accepted_both='We were waiting. Fix the quick fox.'

# ---- fixtures ------------------------------------------------------------------------------
# Each fixture logs every change to its text in "$scratch/texts" and every key the app itself
# receives in "$scratch/keys". The first line of "texts" is the starting text.

build_gtk3() {
    command -v cc >/dev/null && pkg-config --exists gtk+-3.0 || return 1
    cc -x c - -o "$scratch/fixture-gtk3" $(pkg-config --cflags --libs gtk+-3.0) <<'C'
#include <stdio.h>
#include <string.h>
#include <gtk/gtk.h>
static FILE *texts, *keys;
static void changed(GtkEditable *entry, gpointer unused) {
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
}
static gboolean key_press(GtkWidget *window, GdkEventKey *event, gpointer unused) {
    const char *name = gdk_keyval_name(event->keyval);
    if (name && !strcmp(name, "Shift_L")) return FALSE;
    fprintf(keys, "%s%s%s\n", (event->state & GDK_CONTROL_MASK) ? "ctrl+" : "",
            (event->state & GDK_SHIFT_MASK) ? "shift+" : "", name ? name : "?");
    fflush(keys);
    return FALSE;
}
int main(int argc, char **argv) {
    texts = fopen(argv[1], "w");
    keys = fopen(argv[2], "w");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram review fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 640, 240);
    GtkWidget *entry = gtk_entry_new();
    gtk_widget_set_valign(entry, GTK_ALIGN_CENTER);
    gtk_entry_set_text(GTK_ENTRY(entry), argv[3]);
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
    g_signal_connect(entry, "changed", G_CALLBACK(changed), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(key_press), NULL);
    gtk_container_add(GTK_CONTAINER(window), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    gtk_main();
    return 0;
}
C
}

build_qt5() {
    command -v g++ >/dev/null && pkg-config --exists Qt5Widgets || return 1
    g++ -std=c++17 -fPIC -x c++ - -o "$scratch/fixture-qt5" $(pkg-config --cflags --libs Qt5Widgets) <<'CPP'
#include <QApplication>
#include <QKeyEvent>
#include <QLineEdit>
#include <QVBoxLayout>
#include <QWidget>
#include <cstdio>
// A plain Qt5 widget, started without QT_IM_MODULE: fcitx5 has no input context for it,
// so gram cannot catch keys here.
struct Logger : QObject {
    FILE *keys;
    bool eventFilter(QObject *, QEvent *event) override {
        if (event->type() == QEvent::KeyPress) {
            auto *key = static_cast<QKeyEvent *>(event);
            if (key->key() != Qt::Key_Shift) {
                fprintf(keys, "%s%d\n", (key->modifiers() & Qt::ControlModifier) ? "ctrl+" : "", key->key());
                fflush(keys);
            }
        }
        return false;
    }
};
int main(int argc, char **argv) {
    FILE *texts = fopen(argv[1], "w");
    Logger logger;
    logger.keys = fopen(argv[2], "w");
    QApplication app(argc, argv);
    QWidget window;
    window.setWindowTitle("gram review fixture");
    window.resize(640, 240);
    auto *layout = new QVBoxLayout(&window);
    auto *edit = new QLineEdit(argv[3], &window);
    layout->addStretch();
    layout->addWidget(edit);
    layout->addStretch();
    fprintf(texts, "%s\n", argv[3]);
    fflush(texts);
    QObject::connect(edit, &QLineEdit::textChanged, [texts](const QString &text) {
        fprintf(texts, "%s\n", text.toUtf8().constData());
        fflush(texts);
    });
    edit->installEventFilter(&logger);
    window.show();
    edit->setFocus();
    return app.exec();
}
CPP
}

# A page whose textarea mirrors its state into the window title, which the compositor reports:
# "K:<keys the page got, comma separated>|F:<1 when the textarea has focus>|T:<the text>".
# This is the only evidence from the browser: no file, no extra tools.
make_chromium_page() {
    cat > "$scratch/editor.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>K:|F:0|T:</title>
<textarea id="t" rows="6" cols="60" autofocus></textarea>
<script>
const t = document.getElementById('t');
t.value = decodeURIComponent(location.hash.slice(1));
const keys = [];
const publish = () => {
  document.title = 'K:' + keys.join(',') + '|F:' + (document.activeElement === t ? 1 : 0) + '|T:' + t.value;
};
t.addEventListener('input', publish);
t.addEventListener('focus', publish);
t.addEventListener('blur', publish);
t.addEventListener('keydown', e => {
  if (e.key !== 'Shift') keys.push((e.ctrlKey ? 'ctrl+' : '') + (e.shiftKey ? 'shift+' : '') + e.key);
  publish();
});
publish();
t.focus();
</script>
HTML
}

fixture_pid=
kind=
close_fixture() {
    [[ -z $fixture_pid ]] || ps_stop "$fixture_pid"
    fixture_pid=
}

# open_fixture KIND: start the fixture in the private session with `original` as its text,
# and wait until compositor focus is on it.
open_fixture() {
    kind=$1
    close_fixture
    : >"$scratch/texts"; : >"$scratch/keys"
    case $kind in
        gtk3) ps_spawn "$scratch/fixture-gtk3" "$scratch/texts" "$scratch/keys" "$original" ;;
        qt5)
            ps_spawn env QT_QPA_PLATFORM=wayland "$scratch/fixture-qt5" \
                "$scratch/texts" "$scratch/keys" "$original"
            ;;
        chromium)
            ps_spawn env ACCESSIBILITY_ENABLED=1 chromium --ozone-platform=wayland --enable-wayland-ime \
                --wayland-text-input-version=3 --force-renderer-accessibility --password-store=basic \
                --user-data-dir="$scratch/profile" --no-first-run --no-default-browser-check \
                --disable-extensions --disable-sync --disable-background-networking \
                --app="file://$scratch/editor.html#$(jq -rn --arg t "$original" '$t|@uri')"
            ;;
    esac
    fixture_pid=$PS_PID
    local attempt
    for attempt in {1..200}; do
        window_focused && break
        sleep 0.1
    done
    window_focused || fail "The $kind fixture never acquired focus in the private compositor."
    if [[ $kind == chromium ]]; then
        # The window has focus; the textarea inside the page must too, or keys go nowhere.
        for attempt in {1..100}; do
            [[ $(page_title) == K:*'|F:1|T:'* ]] && break
            sleep 0.1
        done
        [[ $(page_title) == K:*'|F:1|T:'* ]] || fail 'The Chromium textarea never took focus.'
    fi
    sleep 1
    # fcitx5 must have the field's input context before keys can be caught, except in the Qt5
    # case, where having none is the point.
    if [[ $kind != qt5 ]]; then
        for attempt in {1..100}; do
            if gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
                --method org.gram.Addon3.CanCatch | rg -q 'true'; then
                break
            fi
            sleep 0.1
        done
        gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
            --method org.gram.Addon3.CanCatch | rg -q 'true' ||
            fail "The add-on never saw a focused input context in the $kind fixture."
    fi
    if [[ $kind == chromium ]]; then
        # Wait for Chromium's renderer accessibility tree to publish the focused editable node.
        local chrome_pid
        chrome_pid=$(ps_hyprctl -j activewindow | jq -r '.pid // 0')
        python3 - "$chrome_pid" <<'PY' || fail 'Chromium AT-SPI never exposed the focused editable field.'
import sys, time
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib
Atspi.init()
desktop = Atspi.get_desktop(0)
pid = int(sys.argv[1])
def has_focused_editable():
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if not app or app.get_process_id() != pid:
            continue
        q = [app]
        while q:
            n = q.pop()
            st = n.get_state_set()
            if st.contains(Atspi.StateType.FOCUSED) and st.contains(Atspi.StateType.EDITABLE):
                return True
            for j in range(n.get_child_count()):
                c = n.get_child_at_index(j)
                if c:
                    q.append(c)
    return False
deadline = time.monotonic() + 10.0
while time.monotonic() < deadline:
    try:
        if has_focused_editable():
            sys.exit(0)
    except GLib.Error:
        pass
    time.sleep(0.1)
sys.exit(1)
PY
    fi
}

# The private compositor holds only the fixture's window, so the browser's own title is the
# one client's title. (The browser may show another pid than the one gram started.)
page_title() {
    ps_hyprctl -j clients | jq -r '[.[]][0].title // "" | sub(" - Chromium$"; "")'
}
# Is the fixture's window the compositor's focused window?
window_focused() {
    if [[ $kind == chromium ]]; then
        [[ $(ps_hyprctl -j activewindow | jq -r '.title // ""') != '' ]]
    else
        ps_hyprctl -j activewindow | jq -e --argjson pid "$fixture_pid" '.pid == $pid' >/dev/null 2>&1
    fi
}
field_text() {
    if [[ $kind == chromium ]]; then
        page_title | sed -E 's/^K:[^|]*\|F:[01]\|T://'
    else
        tail -n 1 "$scratch/texts"
    fi
}
# The keys the app itself received, one per line.
key_log() {
    if [[ $kind == chromium ]]; then
        page_title | sed -E 's/^K:([^|]*)\|F:.*$/\1/' | tr ',' '\n'
    else
        cat "$scratch/keys"
    fi
}
wait_for_text() {
    local attempt
    for attempt in {1..50}; do
        [[ $(field_text) == "$1" ]] && return
        sleep 0.1
    done
    fail "Expected the $kind field to read '$1', found '$(field_text)'."
}
# The compositor drops the first key of each new virtual keyboard, so every call starts
# with a throwaway Shift tap that the fixtures' key logs ignore.
keys() { wtype -k Shift_L -s 150 "$@"; sleep 0.5; }
enter() { keys -k Return; }
shift_enter() { keys -M shift -k Return -m shift; }
escape() { keys -k Escape; }
ctrl_z() { keys -M ctrl -k z -m ctrl; }
review() { "$gram" trigger review >"$scratch/reply" 2>&1 || fail "gram trigger review failed: $(<"$scratch/reply")"; }
fix() { "$gram" trigger fix >"$scratch/reply" 2>&1 || true; }
surface_count() { rg -c -F "surface: $1" "$scratch/gram.log" 2>/dev/null || echo 0; }
wait_for_surface() { # wait_for_surface LABEL COUNT_BEFORE
    local attempt
    for attempt in {1..150}; do
        (( $(surface_count "$1") > $2 )) && return
        sleep 0.1
    done
    fail "gram never showed '$1'."
}
# app_got_key PATTERN: a key the app received. Patterns use the GTK key names; Chromium calls
# Return "Enter".
app_got_key() {
    local pattern=$1
    [[ $kind != chromium ]] || pattern=${pattern//Return/Enter}
    key_log | rg -q -- "$pattern"
}
focus_stays() {
    window_focused || fail 'Focus left the window.'
    if [[ $kind == chromium ]]; then
        [[ $(page_title) == *'|F:1|T:'* ]] || fail 'Focus left the Chromium textarea.'
    fi
}
# The daemon prints "capture: held [..]" only once the add-on has armed those keys.
held() { # held KEY: how often gram has armed a set that holds KEY
    local count
    count=$(rg -c "^capture: held .*\b$1\b" "$scratch/gram.log" || true)
    echo "${count:-0}"
}
wait_held() { # wait_held KEY BEFORE: gram armed KEY again since BEFORE
    for _ in {1..200}; do
        (( $(held "$1") > $2 )) && return
        sleep 0.02
    done
    fail "gram never held $1."
}
# await LABEL card|result CMD...: run CMD, wait until gram shows LABEL. For a Review card, also
# wait until the add-on holds its keys: the card comes first, then the keys.
await() {
    local label=$1 kind_of=$2 shown arms
    shift 2
    shown=$(surface_count "$label")
    arms=$(held Enter)
    "$@"
    wait_for_surface "$label" "$shown"
    [[ $kind_of == card ]] || return 0
    wait_held Enter "$arms"
}
# ---- cases ---------------------------------------------------------------------------------

caught_case() { # caught_case KIND: Review with the add-on catching keys
    local kind=$1
    open_fixture "$kind"
    focus_stays

    # 1. Enter accepts, Shift+Enter skips; neither reaches the app and focus stays.
    await 'Review 1/2' card review
    await 'Review 2/2' card enter
    wait_for_text "$accepted_first"
    local undo
    undo=$(held Undo)
    await '1 fixed · 1 skipped' result shift_enter
    wait_held Undo "$undo"
    [[ $(field_text) == "$accepted_first" ]] || fail "Skipping changed the $kind field."
    ! app_got_key 'Return' || fail "Enter reached the $kind app while Review was open."
    focus_stays
    ok "$kind: Enter accepted, Shift+Enter skipped, neither reached the app, focus stayed"

    # 2. Ctrl+Z inside the 4 s window undoes the accepted Corrections in one step.
    ctrl_z
    wait_for_text "$original"
    ! app_got_key 'ctrl\+z' || fail "Ctrl+Z reached the $kind app inside the undo window."
    ok "$kind: Ctrl+Z restored the original in one step"

    # 3. Accept everything: the field reads like Apply.
    await 'Review 1/2' card review
    await 'Review 2/2' card enter
    undo=$(held Undo)
    await '2 fixed' result enter
    wait_for_text "$accepted_both"
    wait_held Undo "$undo"
    ctrl_z
    wait_for_text "$original"
    ok "$kind: accepting every Correction, then Ctrl+Z, round-trips the text"

    # 4. Esc stops Review: what was accepted stays, nothing more changes, Esc stays out of the app.
    await 'Review 1/2' card review
    await 'Review 2/2' card enter
    wait_for_text "$accepted_first"
    escape
    ! app_got_key 'Escape' || fail "Esc reached the $kind app while Review was open."
    sleep 1
    [[ $(field_text) == "$accepted_first" ]] || fail "Esc changed the $kind field."
    # Review's keys are released: the app gets Esc again.
    escape
    app_got_key 'Escape' || fail "Esc did not reach the $kind app after Review stopped."
    ok "$kind: Esc stopped Review, kept the accepted Correction and released its keys"

    # 5. Typing after Review began makes the next accept refuse ("Text changed").
    open_fixture "$kind"
    await 'Review 1/2' card review
    keys -k End -k x
    local typed
    typed=$(field_text)
    await 'Text changed. Press again.' result enter
    [[ $(field_text) == "$typed" ]] || fail "Accept overwrote text typed during Review in $kind."
    ok "$kind: Review refused to write over text typed meanwhile"

    close_fixture
}

lease_case() { # the add-on lets go of Enter on its own when the daemon stalls
    open_fixture gtk3
    await 'Review 1/2' card review
    daemon_stopped=1
    kill -STOP "$daemon_pid"
    # Within the lease Enter is eaten by the add-on (the daemon is stalled, so nothing lands).
    enter
    ! app_got_key 'Return' || fail 'Enter reached the app before the lease ended.'
    sleep 62
    enter
    app_got_key 'Return' || fail 'Enter did not reach the app after the lease, with the daemon stalled.'
    resume_daemon
    close_fixture
    ok 'gtk3: the add-on let go of Enter after the 60 s lease with the daemon stalled'
}

fallback_case() { # Qt5: no key catching, so Super+. accepts and Super+Shift+. skips
    open_fixture qt5
    gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
        --method org.gram.Addon3.CanCatch | rg -q 'false' ||
        fail 'The add-on can catch keys in the Qt5 field, so this is not the fallback case.'
    await 'Review 1/2' result review
    # Review armed nothing: Enter and Esc belong to the app.
    enter
    app_got_key 'Return|16777220' || fail 'Enter did not reach the Qt5 app during fallback Review.'
    # Super+. is `gram trigger fix`; Super+Shift+. is `gram trigger review`.
    await 'Review 2/2' result fix
    wait_for_text "$accepted_first"
    await '1 fixed · 1 skipped' result review
    [[ $(field_text) == "$accepted_first" ]] || fail 'Skipping changed the Qt5 field.'
    ok 'qt5: with no key catching, Super+. accepted and Super+Shift+. skipped'
    close_fixture
}

cases=${GRAM_CHECK_CASES:-gtk3 qt5 chromium}
for name in $cases; do
    case $name in
        gtk3)
            if build_gtk3; then caught_case gtk3; else skip 'gtk3: needs cc and the GTK3 headers'; fi
            ;;
        qt5)
            if build_qt5; then fallback_case; else skip 'qt5: needs g++ and the Qt5 widgets headers'; fi
            ;;
        chromium)
            if command -v chromium >/dev/null; then
                make_chromium_page
                caught_case chromium
            else
                skip 'chromium: not installed'
            fi
            ;;
        *) fail "Unknown case $name." ;;
    esac
done
if [[ -n ${GRAM_CHECK_LEASE:-} ]]; then
    if build_gtk3; then lease_case; else skip 'lease: needs the GTK3 fixture'; fi
fi

kill -0 "$daemon_pid" 2>/dev/null || fail 'gram stopped during the run.'
echo 'Not covered here, pending on the user laptop (GRAM-48): Firefox. Qt5 and Chromium count only when their cases ran above, not skipped.'
if (( ${#skipped[@]} )); then
    printf 'Review live check finished with %d skipped case(s). Skipped cases are NOT passed.\n' "${#skipped[@]}"
else
    echo 'Review live check finished.'
fi
