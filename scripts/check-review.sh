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
# widgets headers (and g++) run the fallback case. chromium runs the Chromium case. wlrctl
# runs the Review button-click and click-through cases on GTK3 and Chromium. A case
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
# GRAM_CHECK_SHOT=<file.png> keeps a screenshot of the Qt5 fallback card.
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
            echo '--- clicks ---'; cat "$scratch/clicks"
            echo '--- layers ---'; ps_hyprctl -j layers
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
# The default shortcuts, as Setup binds them. The Qt5 case presses them, and its card names them.
# wtype's virtual keyboard has its own keycodes, so binds must match by key symbol.
cat >> "$scratch/hyprland.lua" <<LUA
hl.config({ input = { resolve_binds_by_sym = true } })
hl.bind("SUPER + PERIOD", hl.dsp.exec_cmd("'$gram' trigger fix"), { description = "gram fix" })
hl.bind("SUPER + SHIFT + PERIOD", hl.dsp.exec_cmd("'$gram' trigger review"), { description = "gram review" })
hl.bind("SUPER + ALT + PERIOD", hl.dsp.exec_cmd("'$gram' trigger rewrite"), { description = "gram rewrite" })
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
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <glib-unix.h>
#include <gtk/gtk.h>
static FILE *texts, *keys, *clicks;
static const char *state_path = NULL;
static void write_state(GtkWidget *entry) {
    if (!state_path) return;
    FILE *f = fopen(state_path, "w");
    if (!f) return;
    gint sb = -1, se = -1;
    gboolean has_sel = gtk_editable_get_selection_bounds(GTK_EDITABLE(entry), &sb, &se);
    fprintf(f, "focus=%d pos=%d has_sel=%d sel=%d..%d\n",
            gtk_widget_has_focus(entry) ? 1 : 0,
            gtk_editable_get_position(GTK_EDITABLE(entry)),
            has_sel ? 1 : 0, sb, se);
    fclose(f);
}
static gboolean sigusr1_state(gpointer entry) {
    write_state(GTK_WIDGET(entry));
    return G_SOURCE_CONTINUE;
}
static void changed(GtkEditable *entry, gpointer unused) {
    (void)unused;
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
    write_state(GTK_WIDGET(entry));
}
static gboolean key_press(GtkWidget *window, GdkEventKey *event, gpointer unused) {
    (void)window; (void)unused;
    const char *name = gdk_keyval_name(event->keyval);
    if (name && !strcmp(name, "Shift_L")) return FALSE;
    fprintf(keys, "%s%s%s\n", (event->state & GDK_CONTROL_MASK) ? "ctrl+" : "",
            (event->state & GDK_SHIFT_MASK) ? "shift+" : "", name ? name : "?");
    fflush(keys);
    return FALSE;
}
static gboolean key_release(GtkWidget *w, GdkEventKey *ev, gpointer entry) {
    (void)w; (void)ev;
    write_state(GTK_WIDGET(entry));
    return FALSE;
}
static gboolean button_press(GtkWidget *window, GdkEventButton *ev, gpointer entry) {
    (void)window; (void)entry;
    if (clicks && ev->type == GDK_BUTTON_PRESS) {
        fprintf(clicks, "CLICK x=%.0f y=%.0f\n", ev->x_root, ev->y_root);
        fflush(clicks);
    }
    return TRUE;
}
static gboolean focus_in(GtkWidget *entry, GdkEventFocus *ev, gpointer unused) {
    (void)ev; (void)unused;
    write_state(entry);
    return FALSE;
}
static gboolean focus_out(GtkWidget *entry, GdkEventFocus *ev, gpointer unused) {
    (void)ev; (void)unused;
    if (clicks) {
        fprintf(clicks, "FOCUS_OUT\n");
        fflush(clicks);
    }
    write_state(entry);
    return FALSE;
}
int main(int argc, char **argv) {
    texts = fopen(argv[1], "w");
    keys = fopen(argv[2], "w");
    clicks = argc > 4 ? fopen(argv[4], "w") : NULL;
    state_path = argc > 5 ? argv[5] : NULL;
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram review fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 640, 320);
    gtk_widget_add_events(window, GDK_BUTTON_PRESS_MASK);
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    GtkWidget *entry = gtk_entry_new();
    gtk_widget_set_margin_top(entry, 40);
    gtk_entry_set_text(GTK_ENTRY(entry), argv[3]);
    fprintf(texts, "%s\n", gtk_entry_get_text(GTK_ENTRY(entry)));
    fflush(texts);
    GtkWidget *pad = gtk_label_new("");
    gtk_widget_set_size_request(pad, 600, 220);
    gtk_box_pack_start(GTK_BOX(box), entry, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(box), pad, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(window), box);
    g_signal_connect(entry, "changed", G_CALLBACK(changed), NULL);
    g_signal_connect(entry, "focus-in-event", G_CALLBACK(focus_in), NULL);
    g_signal_connect(entry, "focus-out-event", G_CALLBACK(focus_out), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(key_press), NULL);
    g_signal_connect(window, "key-release-event", G_CALLBACK(key_release), entry);
    g_signal_connect(window, "button-press-event", G_CALLBACK(button_press), entry);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    g_unix_signal_add(SIGUSR1, sigusr1_state, entry);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    write_state(entry);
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
# "K:<keys>|F:<1 when focused>|C:<pointerdown count>|S:<selStart..selEnd>|T:<the text>".
# This is the only evidence from the browser: no file, no extra tools.
make_chromium_page() {
    cat > "$scratch/editor.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>K:|F:0|C:0|S:0..0|T:</title>
<style>html, body { margin: 0; min-height: 100vh; }</style>
<textarea id="t" rows="4" cols="60" autofocus style="margin:24px"></textarea>
<script>
const t = document.getElementById('t');
t.value = decodeURIComponent(location.hash.slice(1));
const keys = [];
let clicks = 0;
const publish = () => {
  document.title = 'K:' + keys.join(',') + '|F:' + (document.activeElement === t ? 1 : 0) +
    '|C:' + clicks + '|S:' + t.selectionStart + '..' + t.selectionEnd + '|T:' + t.value;
};
document.addEventListener('pointerdown', () => { clicks++; publish(); });
t.addEventListener('input', publish);
t.addEventListener('focus', publish);
t.addEventListener('blur', publish);
t.addEventListener('select', publish);
t.addEventListener('keyup', publish);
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
    : >"$scratch/texts"; : >"$scratch/keys"; : >"$scratch/clicks"; : >"$scratch/gtk_state"
    case $kind in
        gtk3)
            ps_spawn "$scratch/fixture-gtk3" "$scratch/texts" "$scratch/keys" "$original" \
                "$scratch/clicks" "$scratch/gtk_state"
            ;;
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
            [[ $(page_title) == K:*'|F:1|'* ]] && break
            sleep 0.1
        done
        [[ $(page_title) == K:*'|F:1|'* ]] || fail 'The Chromium textarea never took focus.'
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
        page_title | sed -E 's/^K:[^|]*\|F:[01]\|C:[0-9]+\|S:[0-9]+\.\.[0-9]+\|T://'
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
# The same actions by their shortcuts, through the compositor's binds.
fix_keys() { keys -M logo -k period -m logo; }
skip_keys() { keys -M logo -M shift -k period -m shift -m logo; }
# Two presses 100 ms apart: a double press of the Rewrite shortcut.
rewrite_keys_twice() { keys -M logo -M alt -k period -s 100 -k period -m alt -m logo; }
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
        [[ $(page_title) == *'|F:1|'* ]] || fail 'Focus left the Chromium textarea.'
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

fallback_case() { # Qt5: no key catching, so the three shortcuts accept, skip and close
    open_fixture qt5
    gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
        --method org.gram.Addon3.CanCatch | rg -q 'false' ||
        fail 'The add-on can catch keys in the Qt5 field, so this is not the fallback case.'
    await 'Review 1/2' result review
    # Review armed nothing: Enter and Esc belong to the app.
    enter
    app_got_key 'Return|16777220' || fail 'Enter did not reach the Qt5 app during fallback Review.'
    escape
    app_got_key '16777216' || fail 'Esc did not reach the Qt5 app during fallback Review.'
    await 'Review 2/2' result fix_keys
    wait_for_text "$accepted_first"
    sleep 0.5
    await '1 fixed · 1 skipped' result skip_keys
    [[ $(field_text) == "$accepted_first" ]] || fail 'Skipping changed the Qt5 field.'
    ok 'qt5: with no key catching, Super+. accepted and Super+Shift+. skipped'

    open_fixture qt5
    await 'Review 1/2' result review
    sleep 0.5
    await 'Review 2/2' result fix_keys
    wait_for_text "$accepted_first"
    sleep 1
    [[ -z ${GRAM_CHECK_SHOT:-} ]] || grim "$GRAM_CHECK_SHOT"
    local idle surfaces
    idle=$(surface_count idle)
    surfaces=$(rg -c '^surface: ' "$scratch/gram.log")
    rewrite_keys_twice
    wait_for_surface idle "$idle"
    sleep 1.5
    [[ $(rg -c '^surface: ' "$scratch/gram.log") == "$((surfaces + 1))" ]] ||
        fail "The Rewrite shortcut did more than close Review: $(rg '^surface: ' "$scratch/gram.log" | tail -n 4)"
    [[ $(field_text) == "$accepted_first" ]] || fail "Closing changed the Qt5 field: $(field_text)"
    ok 'qt5: a double press of Super+Alt+. closed Review, kept the accepted text and started no Rewrite'

    # A one-line Qt field drops its undo history when gram writes it (docs/linux-writes.md).
    ctrl_z
    app_got_key 'ctrl\+90' || fail 'Ctrl+Z did not reach the Qt5 app.'
    [[ $(field_text) == "$accepted_first" ]] || fail "The Qt5 app's Ctrl+Z changed the field: $(field_text)"
    ok "qt5: the app's own Ctrl+Z does not undo gram's write in a one-line field"
    close_fixture
}

pointer_ready=0
setup_pointer() {
    (( pointer_ready )) && return 0
    command -v cc >/dev/null && command -v wlrctl >/dev/null || return 1
    cc -x c - -o "$scratch/hold-pointer" -lwayland-client <<'C'
#include <string.h>
#include <wayland-client.h>
static const struct wl_interface zwlr_vp_iface = { "zwlr_virtual_pointer_v1", 2, 0, NULL, 0, NULL };
static const struct wl_interface *create_types[] = { &wl_seat_interface, &zwlr_vp_iface };
static const struct wl_message mgr_requests[] = { { "create_virtual_pointer", "?on", create_types } };
static const struct wl_interface zwlr_vp_mgr_iface = { "zwlr_virtual_pointer_manager_v1", 2, 1, mgr_requests, 0, NULL };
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
    struct wl_proxy *vp = wl_proxy_marshal_flags(mgr, 0, &zwlr_vp_iface, wl_proxy_get_version(mgr), 0, NULL, NULL);
    if (!vp) return 3;
    wl_display_roundtrip(dpy);
    while (wl_display_dispatch(dpy) != -1) {}
    return 0;
}
C
    ps_spawn "$scratch/hold-pointer"
    sleep 0.2
    pointer_ready=1
}

click_at() {
    local cx=$1 cy=$2
    ps_hyprctl dispatch "hl.dsp.cursor.move({ x = $cx, y = $cy })" >/dev/null
    wlrctl pointer move 1 0
    wlrctl pointer move -1 0
    sleep 0.05
    wlrctl pointer click
    sleep 0.25
}

double_click_at() {
    local cx=$1 cy=$2
    ps_hyprctl dispatch "hl.dsp.cursor.move({ x = $cx, y = $cy })" >/dev/null
    wlrctl pointer move 1 0
    wlrctl pointer move -1 0
    sleep 0.05
    wlrctl pointer click
    sleep 0.15
    wlrctl pointer click
    sleep 0.25
}

app_clicks() {
    if [[ $kind == chromium ]]; then
        page_title | sed -E 's/^K:[^|]*\|F:[01]\|C:([0-9]+)\|S:.*$/\1/'
    else
        local count
        count=$(rg -c '^CLICK ' "$scratch/clicks" || true)
        echo "${count:-0}"
    fi
}

sel_state() {
    if [[ $kind == chromium ]]; then
        page_title | sed -E 's/^K:[^|]*\|F:[01]\|C:[0-9]+\|S:([0-9]+\.\.[0-9]+)\|T:.*$/\1/'
    else
        kill -USR1 "$fixture_pid"
        sleep 0.05
        rg -o 'sel=[-0-9]+\.\.[-0-9]+' "$scratch/gtk_state" | tail -n 1 | sed 's/^sel=//'
    fi
}

# Wait until gram logs 3 review-hit-regions after line $1 and print global click centers:
# accept_x accept_y skip_x skip_y close_x close_y card_nonhit_x card_nonhit_y
review_click_coords() {
    local since=$1 layers line regions
    for _ in {1..100}; do
        line=$(tail -n +"$((since + 1))" "$scratch/gram.log" | rg -F 'review-hit-regions: ' | tail -n 1 || true)
        if [[ -n $line ]]; then
            regions=${line#*review-hit-regions: }
            layers=$(ps_hyprctl -j layers)
            python3 - "$regions" "$layers" <<'PY' && return 0
import json, sys
rects = json.loads(sys.argv[1])
layers = json.loads(sys.argv[2])
if len(rects) != 3 or any((y1 - y0) < 24.0 for _x0, y0, _x1, y1 in rects):
    sys.exit(1)
lx, ly = 0.0, 0.0
for mon in layers.values():
    for level in mon.get('levels', {}).values():
        for layer in level:
            if layer.get('namespace') == 'gram-status':
                lx, ly = float(layer['x']), float(layer['y'])
pts = []
for x0, y0, x1, y1 in rects:
    pts.append(str(round(lx + (x0 + x1) / 2.0)))
    pts.append(str(round(ly + (y0 + y1) / 2.0)))
# Non-button header/body point inside the card (centered horizontally, 45 px above buttons).
pts.append(str(round(lx + rects[0][0] + 180.0)))
pts.append(str(round(ly + rects[0][1] - 45.0)))
print(' '.join(pts))
PY
        fi
        sleep 0.05
    done
    fail "gram never logged 3 review-hit-regions for $kind click test."
}

click_case() { # click_case KIND: click Accept, Skip, Close, double-click, and click-through
    local kind=$1
    setup_pointer || { skip "$kind click: needs cc and wlrctl"; return 0; }
    open_fixture "$kind"
    focus_stays
    keys -M ctrl -k a -m ctrl
    local before_sel log_since
    before_sel=$(sel_state)
    [[ $before_sel != '0..0' && $before_sel != '-1..-1' ]] || fail "Failed to set initial selection in $kind: $before_sel"

    # 1. Click Skip: advances to 2/2 while keeping text, focus, caret, and selection intact.
    log_since=$(wc -l < "$scratch/gram.log")
    await 'Review 1/2' card review
    read -r ax ay sx sy cx cy hx hy < <(review_click_coords "$log_since")
    await 'Review 2/2' card click_at "$sx" "$sy"
    [[ $(field_text) == "$original" ]] || fail "Clicking Skip changed the $kind field."
    [[ $(app_clicks) == 0 ]] || fail "Clicking Skip leaked to the $kind app."
    [[ $(sel_state) == "$before_sel" ]] || fail "Clicking Skip changed $kind selection ($before_sel -> $(sel_state))."
    [[ $kind != gtk3 ]] || ! rg -q '^FOCUS_OUT' "$scratch/clicks" || fail 'GTK3 entry lost focus on Skip click.'
    focus_stays
    ok "$kind: clicking Skip kept text, focus, caret, and selection"

    # 2. Click Close: stops Review without leaking to app, then clears button input region at once.
    click_at "$cx" "$cy"
    sleep 0.3
    [[ $(field_text) == "$original" ]] || fail "Clicking Close changed the $kind field."
    [[ $(app_clicks) == 0 ]] || fail "Clicking Close leaked to the $kind app."
    [[ $(sel_state) == "$before_sel" ]] || fail "Clicking Close changed $kind selection ($before_sel -> $(sel_state))."
    focus_stays
    # Clicking where Accept was now falls straight through to the app.
    click_at "$ax" "$ay"
    (( $(app_clicks) > 0 )) || fail "Button input region remained active after Close in $kind."
    ok "$kind: clicking Close stopped Review and cleared overlay input immediately"

    # 3. A 150 ms double click on Skip only skips card 1, leaving card 2 open.
    open_fixture "$kind"
    log_since=$(wc -l < "$scratch/gram.log")
    await 'Review 1/2' card review
    read -r ax ay sx sy cx cy hx hy < <(review_click_coords "$log_since")
    local shown2 skipped_summary
    shown2=$(surface_count 'Review 2/2')
    skipped_summary=$(surface_count 'No changes')
    double_click_at "$sx" "$sy"
    wait_for_surface 'Review 2/2' "$shown2"
    sleep 0.4
    (( $(surface_count 'No changes') == skipped_summary )) || fail "Double-clicking Skip answered card 2 in $kind."
    [[ $(field_text) == "$original" ]] || fail "Double-clicking Skip changed the $kind field."
    ok "$kind: 150 ms double-click on Skip kept card 2 open"

    # 4. A 150 ms double click on Accept only accepts card 1, leaving card 2 open; non-hit card area passes through.
    open_fixture "$kind"
    log_since=$(wc -l < "$scratch/gram.log")
    await 'Review 1/2' card review
    read -r ax ay sx sy cx cy hx hy < <(review_click_coords "$log_since")
    shown2=$(surface_count 'Review 2/2')
    double_click_at "$ax" "$ay"
    wait_for_surface 'Review 2/2' "$shown2"
    wait_for_text "$accepted_first"
    sleep 0.4
    [[ $(field_text) == "$accepted_first" ]] || fail "Double-clicking Accept answered card 2 in $kind: $(field_text)"
    focus_stays
    local clicks_before
    clicks_before=$(app_clicks)
    click_at "$hx" "$hy"
    (( $(app_clicks) > clicks_before )) || fail "Click on non-button Review card area did not reach $kind app."
    [[ $(field_text) == "$accepted_first" ]] || fail "Non-button card click altered Review state in $kind."
    ok "$kind: double-click only accepted 1/2 and non-button card area stayed click-through"

    close_fixture
}

cases=${GRAM_CHECK_CASES:-gtk3 qt5 chromium}
for name in $cases; do
    case $name in
        gtk3)
            if build_gtk3; then
                caught_case gtk3
                click_case gtk3
            else
                skip 'gtk3: needs cc and the GTK3 headers'
            fi
            ;;
        qt5)
            if build_qt5; then fallback_case; else skip 'qt5: needs g++ and the Qt5 widgets headers'; fi
            ;;
        chromium)
            if command -v chromium >/dev/null; then
                make_chromium_page
                caught_case chromium
                click_case chromium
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
