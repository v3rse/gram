#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/development.md, section 5).
# Live placement check (GRAM-32). From an Omarchy session:
#   cargo build --locked -p gram --bins --examples && scripts/check-placement.sh target/debug
# Needs GTK3 and GTK4 headers, Hyprland, a private headless parent compositor
# (see scripts/lib/private-session.sh), wtype, grim, quickshell, at-spi2-core,
# dbus, jq, python3 and cc. Zen (a Gecko browser) and Chromium are optional.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# ONLY=<regex> runs just the cases whose names match, e.g. ONLY=gecko.
#
# It runs in a private session that cannot reach yours: nothing opens on your
# desktop. Inside it starts a Hyprland with two virtual displays and a 26 px top bar:
#   HEADLESS-1  scale 1.25, at 0,0
#   HEADLESS-2  scale 1.5, rotated a quarter turn, at 1536,0
# and checks, per case, that the field bounds gram reads match what the fixture
# app reports, that the surfaces gram places stay outside the field and inside
# the field's display, and that the real layer surface lands exactly there.
#
# The Gecko caret case runs in Zen; the tall-field cases (checklist 2.5) use real
# Firefox. Because Gecko reports field bounds some seconds
# after start, that case and one GTK case switch the bounds off with a debug-only
# hook (GRAM_DEBUG_NO_FIELD_BOUNDS, debug builds only) so that the caret path
# always runs. A case that expects the caret path fails if it did not run.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() { ps_fail "$@"; }

if [[ ${1:-} != --inside ]]; then
    bin=$(realpath -- "${1:-target/debug}")
    [[ -x $bin/gram && -x $bin/examples/place_check ]] ||
        fail 'Build first: cargo build --locked -p gram --bins --examples'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$bin" "${OUT:-}"
fi
shift
scratch=$1
bin=$2
out=${3:-}
ps_begin "$scratch"
ps_stage_local_model
cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.monitor({ output = "HEADLESS-1", mode = "1920x1080@60", position = "0x0", scale = 1.25 })
hl.monitor({ output = "HEADLESS-2", mode = "1920x1080@60", position = "1536x0", scale = 1.5, transform = 1 })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 2
sleep 1
ps_assert_headless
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

# A 26 px top bar on both displays, like Omarchy's.
cat > "$scratch/bar.qml" <<'QML'
import Quickshell
import QtQuick
Variants {
    model: Quickshell.screens
    PanelWindow {
        required property var modelData
        screen: modelData
        anchors { top: true; left: true; right: true }
        implicitHeight: 26
        color: "#303030"
    }
}
QML
ps_spawn env QT_QPA_PLATFORM=wayland quickshell -p "$scratch/bar.qml" >"$scratch/bar.log" 2>&1
for attempt in {1..100}; do
    [[ $(ps_hyprctl -j monitors | jq '[.[] | select(.reserved[1] == 26)] | length') == 2 ]] && break
    sleep 0.1
done
[[ $(ps_hyprctl -j monitors | jq '[.[] | select(.reserved[1] == 26)] | length') == 2 ]] ||
    fail 'The test bar did not reserve 26 px on both displays.'

# Fixture: a GTK entry. Prints its window-relative position: ENTRY x y w h.
# mode "scroll" puts it in a scrolled box and scrolls it half out of view.
common='
static gboolean report(gpointer entry) {
    int x, y;
    GtkWidget *top = gtk_widget_get_toplevel(entry);
    gtk_widget_translate_coordinates(entry, top, 0, 0, &x, &y);
    printf("ENTRY %d %d %d %d\n", x, y, gtk_widget_get_allocated_width(entry),
           gtk_widget_get_allocated_height(entry));
    fflush(stdout);
    return FALSE;
}'
cc -x c - -o "$scratch/fx-gtk3" $(pkg-config --cflags --libs gtk+-3.0) <<C
#include <stdlib.h>
#include <string.h>
#include <gtk/gtk.h>
$common
static GtkAdjustment *scroll_to;
static gboolean scroll_away(gpointer unused) { gtk_adjustment_set_value(scroll_to, 0); return FALSE; }
static gboolean clicked(GtkWidget *w, GdkEventButton *ev, gpointer unused) {
    (void)w; (void)unused;
    printf("CLICK %d %d\n", (int)ev->x, (int)ev->y);
    fflush(stdout);
    return FALSE;
}
int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    int top = atoi(argv[1]);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "gram placement fixture");
    gtk_widget_add_events(window, GDK_BUTTON_PRESS_MASK);
    g_signal_connect(window, "button-press-event", G_CALLBACK(clicked), NULL);
    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    GtkWidget *entry = gtk_entry_new();
    gtk_entry_set_text(GTK_ENTRY(entry), "teh quick fox");
    gtk_widget_set_margin_start(entry, 40);
    gtk_widget_set_margin_end(entry, 40);
    gtk_widget_set_margin_top(entry, top);
    gtk_box_pack_start(GTK_BOX(box), entry, FALSE, FALSE, 0);
    GtkWidget *root = box;
    if (argc > 2 && strcmp(argv[2], "scroll") == 0) {
        GtkWidget *scrolled = gtk_scrolled_window_new(NULL, NULL);
        gtk_scrolled_window_set_min_content_height(GTK_SCROLLED_WINDOW(scrolled), 100);
        gtk_scrolled_window_set_max_content_height(GTK_SCROLLED_WINDOW(scrolled), 100);
        gtk_scrolled_window_set_propagate_natural_height(GTK_SCROLLED_WINDOW(scrolled), FALSE);
        gtk_widget_set_valign(scrolled, GTK_ALIGN_START);
        gtk_container_add(GTK_CONTAINER(scrolled), box);
        scroll_to = gtk_scrolled_window_get_vadjustment(GTK_SCROLLED_WINDOW(scrolled));
        GtkWidget *tail = gtk_label_new("below");
        gtk_widget_set_margin_top(tail, 300);
        gtk_box_pack_start(GTK_BOX(box), tail, FALSE, FALSE, 0);
        root = scrolled;
        g_timeout_add(500, scroll_away, NULL);
    }
    gtk_container_add(GTK_CONTAINER(window), root);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_widget_grab_focus(entry);
    g_timeout_add(1500, report, entry);
    gtk_main();
    return 0;
}
C
cc -x c - -o "$scratch/fx-gtk4" $(pkg-config --cflags --libs gtk4) <<C
#include <stdlib.h>
#include <gtk/gtk.h>
static gboolean report(gpointer entry) {
    graphene_point_t in = GRAPHENE_POINT_INIT(0, 0), out;
    gtk_widget_compute_point(entry, GTK_WIDGET(gtk_widget_get_root(entry)), &in, &out);
    printf("ENTRY %d %d %d %d\n", (int)out.x, (int)out.y, gtk_widget_get_width(entry),
           gtk_widget_get_height(entry));
    fflush(stdout);
    return FALSE;
}
static void activate(GtkApplication *app, gpointer top) {
    GtkWidget *window = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(window), "gram placement fixture");
    GtkWidget *entry = gtk_entry_new();
    gtk_editable_set_text(GTK_EDITABLE(entry), "teh quick fox");
    gtk_widget_set_margin_start(entry, 40);
    gtk_widget_set_margin_end(entry, 40);
    gtk_widget_set_margin_top(entry, GPOINTER_TO_INT(top));
    gtk_widget_set_valign(entry, GTK_ALIGN_START);
    gtk_window_set_child(GTK_WINDOW(window), entry);
    gtk_window_present(GTK_WINDOW(window));
    gtk_widget_grab_focus(entry);
    g_timeout_add(1500, report, entry);
}
int main(int argc, char **argv) {
    GtkApplication *app = gtk_application_new("org.gram.placement", G_APPLICATION_NON_UNIQUE);
    g_signal_connect(app, "activate", G_CALLBACK(activate), GINT_TO_POINTER(atoi(argv[1])));
    return g_application_run(G_APPLICATION(app), 1, argv);
}
C

ps_spawn "$bin/gram" daemon >"$scratch/gram.log" 2>&1
gdbus wait --session --timeout=60 org.gram.Gram

passed=0
failed=0
# check CASE FIXTURE-OUTPUT-FILE LAYER-IF-ANY: compares what gram computed with
# what the fixture and the compositor report.
verify() {
    python3 -I - "$@" <<'PY'
import json, sys
name, window_f, entry_f, geom_f, layer_f, expect = sys.argv[1:7]
window = json.load(open(window_f))
entry = [int(v) for v in open(entry_f).read().splitlines()[0].split()[1:5]] if entry_f != '-' else None
geom = json.load(open(geom_f))
layer = json.load(open(layer_f)) if layer_f != '-' else None
problems = []
def close(a, b, tol=1.5): return all(abs(x - y) <= tol for x, y in zip(a, b))
def inter(a, b):
    x, y = max(a[0], b[0]), max(a[1], b[1])
    r, bt = min(a[0] + a[2], b[0] + b[2]), min(a[1] + a[3], b[1] + b[3])
    return [x, y, r - x, bt - y] if r > x and bt > y else None
if entry and geom['bounds']:
    want = [window['at'][0] + entry[0], window['at'][1] + entry[1], entry[2], entry[3]]
    if not close(geom['bounds'], want): problems.append(f"bounds {geom['bounds']} != fixture {want}")
work = geom['work_area']
cap, orb, vis = geom['capsule'], geom['orb'], geom['visible']
# Chromium and the clipping cases must report the field's bounds. Without them the
# checks below would pass without comparing anything.
if ('chromium' in expect or 'clipped' in expect) and expect != 'hidden' and geom['bounds'] is None:
    problems.append('the field bounds are missing')
if 'chromium' in expect and geom['bounds']:
    b = geom['bounds']
    # The input is 360 px wide plus border and 40 px high. At scale 1.25 Chromium's own
    # numbers are device pixels, so a missing conversion would give about 457 x 57.
    if not (355 <= b[2] <= 375 and 38 <= b[3] <= 50): problems.append(f'bounds {b} are not logical pixels')
if 'viewport' in expect:
    browser = json.JSONDecoder().raw_decode(window['title'].removeprefix('gram-caret '))[0]
    top = browser['outerHeight'] - browser['viewportHeight']
    if browser['dpr'] != 1.25 or top < 40:
        problems.append(f'expected 125% scale with browser chrome, got {browser}')
    mode = name.removeprefix('chromium-viewport-')
    if mode == 'scrolled' and browser['scroll'] <= 200:
        problems.append('the fixture did not scroll the editor')
    if mode == 'clipped' and browser['y'] + 24 > browser['clipTop']:
        problems.append('the fixture did not scroll the caret out of view')
    if not geom['bounds'] or not vis:
        problems.append('expected both the field bounds and their visible part')
    if 'tall' in expect:
        c = geom['caret']
        wanted = [window['at'][0] + browser['x'], window['at'][1] + top + browser['y']]
        if c is None or not close(c[:2], wanted, 4):
            problems.append(f'caret {c} does not match the fixture line at {wanted}')
        if c and cap and abs((cap[0] + cap[2] / 2) - (c[0] + c[2] / 2)) > 1:
            problems.append(f'capsule {cap} is not centred on the caret {c}')
    elif geom['caret'] is not None:
        problems.append(f"expected field placement, got caret {geom['caret']}")
if expect == 'hidden':
    if cap is not None: problems.append(f'capsule {cap} shown for a hidden field')
else:
    if cap is None: problems.append('no capsule placed')
    else:
        anchor = vis or geom['caret'] or None
        def inside(r, area):
            i = inter(r, area)
            return i is not None and abs(i[2] - r[2]) <= .01 and abs(i[3] - r[3]) <= .01
        for label, r in (('capsule', cap), ('orb', orb)):
            if r is None: continue
            if not inside(r, work):
                problems.append(f'{label} {r} leaves the work area {work}')
            # A tall field holds the surfaces: they go next to the caret line instead.
            if 'tall' in expect: continue
            if anchor and inter(r, anchor): problems.append(f'{label} {r} covers the field {anchor}')
        if 'tall' in expect:
            # Checklist 2.5: the caret sits on line 40 of a field taller than the window.
            c, b = geom['caret'], geom['bounds']
            win = [window['at'][0], window['at'][1], window['size'][0], window['size'][1]]
            if c is None or b is None:
                problems.append('a tall field needs both its bounds and the caret')
            else:
                if b[3] <= win[3]: problems.append(f'field {b} is not taller than the window {win}')
                line = [b[0], c[1], b[2], c[3]]
                for label, r in (('capsule', cap), ('orb', orb)):
                    if r is None: problems.append(f'no {label} placed'); continue
                    if inter(r, line): problems.append(f'{label} {r} covers the caret line {line}')
                    gap = max(line[1] - (r[1] + r[3]), r[1] - (line[1] + line[3]))
                    if gap > 12: problems.append(f'{label} {r} is {gap:.0f} px from the caret line {line}')
                    if not inside(r, win): problems.append(f'{label} {r} leaves the window {win}')
                where = (c[1] + c[3] / 2 - win[1]) / win[3]
                if 'middle' in expect and not 0.3 <= where <= 0.7:
                    problems.append(f'caret {c} is not in the middle of the window {win}')
                if 'bottom' in expect and where < 0.75:
                    problems.append(f'caret {c} is not near the bottom of the window {win}')
        if 'clipped' in expect:
            if not vis or not geom['bounds']:
                problems.append('a clipped field needs both its bounds and its visible part')
            elif vis[3] >= geom['bounds'][3] - 1:
                problems.append(f"visible {vis} is not smaller than bounds {geom['bounds']}")
        if 'caret' in expect:
            c = geom['caret']
            # The debug hook switches the field bounds off, so only the caret can anchor
            # the surfaces. If bounds are present anyway, the caret path did not run and
            # a pass would prove nothing.
            if geom['bounds'] is not None:
                problems.append('the caret path did not run: the field bounds were not switched off')
            elif c is None: problems.append('expected a caret anchor')
            elif not (window['at'][0] + 95 <= c[0] <= window['at'][0] + 130):
                problems.append(f"caret {c} is not at the input's start")
            elif abs((cap[0] + cap[2] / 2) - (c[0] + c[2] / 2)) > 1:
                problems.append(f'capsule {cap} is not centred on the caret {c}')
        if layer is None: problems.append('gram-status layer missing')
        else:
            import math
            def canvas(card):
                # The tight visible surface bounds: apply capsule, orb + halo, and card.
                rects = [r for r in (geom['apply'], geom['apply_orb_halo'], card) if r]
                x = math.floor(min(r[0] for r in rects)); y = math.floor(min(r[1] for r in rects))
                right = math.ceil(max(r[0] + r[2] for r in rects)); bottom = math.ceil(max(r[1] + r[3] for r in rects))
                return [x, y, right - x, bottom - y]
            def layer_with_shadow(card):
                # Transparent shadow margin on the three sides away from the field, clamped to
                # work_area; 0 px extra margin on the field-facing side.
                rects = [r for r in (geom['apply'], geom['apply_orb_halo'], card) if r]
                sm = geom['shadow_margin']
                min_x = max(min(r[0] for r in rects) - sm['side'], work[0])
                max_r = min(max(r[0] + r[2] for r in rects) + sm['side'], work[0] + work[2])
                min_y = min(r[1] for r in rects)
                max_b = max(r[1] + r[3] for r in rects)
                if sm['above']:
                    min_y = max(min_y - sm['away'], work[1])
                else:
                    max_b = min(max_b + sm['away'], work[1] + work[3])
                x = math.floor(min_x); y = math.floor(min_y)
                right = math.ceil(max_r); bottom = math.ceil(max_b)
                return [x, y, right - x, bottom - y]
            # (a) Visible rectangles equal the current geometry (14 px orb reserve & card placement).
            ap, cb, crd = geom['apply'], geom['capsule'], geom['cards'][0]
            if geom['orb'] is not None:
                if abs((ap[0] + ap[2]) - (cb[0] + cb[2] - 14.0)) > 0.01 and ap[0] > work[0] + 0.01:
                    problems.append(f'apply capsule {ap} lost 14 px orb reserve relative to {cb}')
                halo = geom['apply_orb_halo']
                if halo is not None and ap[0] > work[0] + 0.01:
                    if abs((halo[0] + halo[2]) - (cb[0] + cb[2])) > 0.01:
                        problems.append(f'orb halo {halo} right edge shifted from {cb}')
                if crd is not None:
                    gap = (ap[1] - (crd[1] + crd[3])) if geom['shadow_margin']['above'] else (crd[1] - (ap[1] + ap[3]))
                    if abs(gap - 4.0) > 0.01:
                        problems.append(f'card {crd} gap from apply {ap} is {gap}, expected 4.0')
                    if crd[0] + crd[2] < cb[0] + cb[2] - 0.01:
                        problems.append(f'card {crd} right edge sits left of capsule {cb}')
            got = [layer['x'], layer['y'], layer['w'], layer['h']]
            tight = canvas(geom['cards'][0])
            wanted = layer_with_shadow(geom['cards'][0])
            if got != wanted:
                problems.append(f"layer {got} != placement + shadow margin {wanted} (visible {tight})")
            # The expanded layer must still never cross the field or caret line.
            if 'tall' in expect:
                c, b = geom['caret'], geom['bounds']
                if c is not None and b is not None:
                    line = [b[0], c[1], b[2], c[3]]
                    if inter(got, line):
                        problems.append(f'layer {got} crosses the caret line {line}')
            elif anchor and inter(got, anchor):
                problems.append(f'layer {got} crosses the field {anchor}')
print(('FAIL ' if problems else 'PASS ') + name + ('' if not problems else ': ' + '; '.join(problems)))
sys.exit(1 if problems else 0)
PY
}

# case NAME FIXTURE ARGS X Y W H EXPECT: open a floating fixture window at the
# given global logical position and size, then run gram's placement and a real Fix.
case_gtk() {
    local name=$1 fixture=$2 args=$3 x=$4 y=$5 w=$6 h=$7 expect=$8
    [[ -z ${ONLY:-} || $name =~ $ONLY ]] || return 0
    ps_assert_keyboard
    ps_spawn "$scratch/$fixture" $args >"$scratch/$name.entry" 2>"$scratch/$name.err"
    local pid=$PS_PID
    for attempt in {1..100}; do
        ps_hyprctl -j activewindow | jq -e --argjson p "$pid" '.pid == $p' >/dev/null 2>&1 && break
        sleep 0.1
    done
    ps_hyprctl dispatch "hl.dsp.window.float({ action = \"set\", window = \"pid:$pid\" })" >/dev/null
    ps_hyprctl dispatch "hl.dsp.window.resize({ x = $w, y = $h, exact = true, window = \"pid:$pid\" })" >/dev/null
    ps_hyprctl dispatch "hl.dsp.window.move({ x = $x, y = $y, exact = true, window = \"pid:$pid\" })" >/dev/null
    sleep 2.5
    ps_hyprctl -j activewindow > "$scratch/$name.window"
    "$bin/examples/place_check" --no-show > "$scratch/$name.geom" 2>"$scratch/$name.err" ||
        { cat "$scratch/$name.err"; failed=$((failed + 1)); echo "FAIL $name: place_check"; ps_stop "$pid"; return; }
    local layer=-
    if [[ $expect != hidden ]]; then
        "$bin/gram" trigger fix >/dev/null 2>&1 || true
        for attempt in {1..40}; do
            ps_hyprctl -j layers | jq -c '[.. | objects | select(.namespace? == "gram-status" and .w > 150) | {x,y,w,h}] | first // empty' \
                > "$scratch/$name.layer"
            [[ -s $scratch/$name.layer ]] && break
            sleep 0.1
        done
        [[ -s $scratch/$name.layer ]] && layer=$scratch/$name.layer
        if [[ $name == gtk3-scale-1.25 && -s $scratch/$name.layer ]] && command -v wlrctl >/dev/null; then
            # Click inside the expanded transparent shadow margin over the window to prove
            # clicks still pass through gram-status to the app below.
            read -r lx ly lw lh < <(jq -r '"\(.x) \(.y) \(.w) \(.h)"' "$scratch/$name.layer")
            ps_hyprctl dispatch "hl.dsp.cursor.move({ x = $((lx + 4)), y = $((ly + lh - 4)) })" >/dev/null
            wlrctl pointer move 1 0
            wlrctl pointer move -1 0
            wlrctl pointer click
            sleep 0.2
            if ! grep -q '^CLICK ' "$scratch/$name.entry"; then
                echo "FAIL $name: click inside shadow margin ($((lx + 4)),$((ly + lh - 4))) did not pass through to $fixture" >&2
                failed=$((failed + 1))
                ps_stop "$pid"
                sleep 4
                return
            fi
        elif [[ $name == gtk3-scale-1.25 && -s $scratch/$name.layer ]]; then
            echo "NOTE $name: skipping click-through check (wlrctl is not installed)"
        fi
        if [[ -n $out ]]; then
            sleep 1   # let the capsule finish its entrance
            # Capture the window and a margin around it, in global logical coordinates.
            grim -g "$(jq -r '"\([.at[0] - 20, 0] | max),\([.at[1] - 40, 0] | max) \(.size[0] + 60)x\(.size[1] + 100)"' \
                "$scratch/$name.window")" "$out/$name.png" 2>/dev/null || true
        fi
    fi
    # GTK4 measures from a surface that includes its invisible shadow, so its own
    # report of the entry's position is not comparable. Its screenshot is the check.
    local entry=$scratch/$name.entry
    [[ $fixture == fx-gtk4 ]] && entry=-
    if verify "$name" "$scratch/$name.window" "$entry" "$scratch/$name.geom" "$layer" "$expect"; then
        passed=$((passed + 1))
    else
        failed=$((failed + 1))
        jq -c '{at,size,monitor,class}' "$scratch/$name.window" >&2
        cat "$scratch/$name.entry" "$scratch/$name.geom" >&2
    fi
    ps_stop "$pid"
    sleep 4   # the previous capsule's undo window must pass
}
# At-spi turns accessibility on for apps only while some client listens for
# events, as gram's watcher will. Chromium decides at startup, so listen first.
start_listener() {
    cat > "$scratch/listener.py" <<'PY'
import gi
gi.require_version('Atspi', '2.0')
from gi.repository import Atspi
Atspi.init()
listener = Atspi.EventListener.new(lambda event: None)
listener.register('object:text-changed')
Atspi.event_main()
PY
    ps_spawn python3 -I "$scratch/listener.py" >"$scratch/listener.log" 2>&1
    sleep 1
}

start_listener

# case_browser NAME EXPECT COMMAND...: a browser window with one input, placed by
# the compositor. A browser cannot take a Fix yet, so show the surfaces with
# place_check instead, and read the layer it makes.
case_browser() {
    local name=$1 expect=$2
    shift 2
    [[ -z ${ONLY:-} || $name =~ $ONLY ]] || return 0
    ps_assert_keyboard
    ps_spawn "$@" >"$scratch/$name.log" 2>&1
    local pid=$PS_PID
    local ok= shower=
    # A case that expects the caret path switches the field bounds off (debug builds only).
    local -a force=()
    [[ $expect == *caret* ]] && force=(env GRAM_DEBUG_NO_FIELD_BOUNDS=1)
    for attempt in {1..120}; do
        sleep 1
        if "${force[@]}" "$bin/examples/place_check" --no-show > "$scratch/$name.geom" 2>"$scratch/$name.err"; then
            # Gecko reports a field's bounds some seconds after start. A tall field is
            # only checked once gram has both its bounds and the caret.
            [[ $expect != *tall* || $expect == *viewport* ]] ||
                jq -e '.bounds and .caret' "$scratch/$name.geom" >/dev/null || continue
            ok=1
            break
        fi
    done
    ps_hyprctl -j activewindow > "$scratch/$name.window"
    if [[ -z $ok ]]; then
        cat "$scratch/$name.err" >&2
        { echo "-- $name.log (tail)"; tail -20 "$scratch/$name.log"; } >&2
        [[ -z $out ]] || grim "$out/$name-failed.png" 2>/dev/null || true
        failed=$((failed + 1))
        echo "FAIL $name: no focused field found"
        ps_stop "$pid"
        return
    fi
    local layer=-
    if [[ $expect != hidden ]]; then
        ps_spawn "${force[@]}" "$bin/examples/place_check" > /dev/null 2>&1
        shower=$PS_PID
        # The first layer to appear is the Busy one (orb + capsule, no card).
        # Waiting for it only proves place_check is drawing: place_check holds
        # it for 3 s and then shows the Apply layer, whose canvas carries the
        # one-change card the verifier compares. Read the layer after the swap.
        for attempt in {1..40}; do
            ps_hyprctl -j layers | jq -c --argjson p "$shower" \
                '[.. | objects | select(.namespace? == "gram-status" and .pid == $p) | {x,y,w,h}] | first // empty' \
                > "$scratch/$name.layer"
            [[ -s $scratch/$name.layer ]] && break
            sleep 0.25
        done
        sleep 3.5
        ps_hyprctl -j layers | jq -c --argjson p "$shower" \
            '[.. | objects | select(.namespace? == "gram-status" and .pid == $p) | {x,y,w,h}] | first // empty' \
            > "$scratch/$name.layer"
        sleep 1   # let the capsule finish its entrance
        [[ -s $scratch/$name.layer ]] && layer=$scratch/$name.layer
        if [[ -n $out ]]; then
            grim -g "$(jq -r '"\([.at[0] - 20, 0] | max),\([.at[1] - 40, 0] | max) \(.size[0] + 60)x\(.size[1] + 100)"' \
                "$scratch/$name.window")" "$out/$name.png" 2>/dev/null || true
        fi
    fi
    if verify "$name" "$scratch/$name.window" - "$scratch/$name.geom" "$layer" "$expect"; then
        passed=$((passed + 1))
    else
        failed=$((failed + 1))
        jq -c '{at,size,monitor,class}' "$scratch/$name.window" >&2
        cat "$scratch/$name.geom" >&2
    fi
    [[ -z $shower ]] || ps_stop "$shower"
    ps_stop "$pid"
    sleep 3
}

[[ -n $out ]] && mkdir -p "$out"
# Scale 1.25, field with room on both sides, under the bar.
case_gtk gtk3-scale-1.25 fx-gtk3 "120" 100 100 700 320 shown
# Rotated display at scale 1.5, global position on the second display.
case_gtk gtk3-rotated-1.5 fx-gtk3 "120" 1570 300 600 320 shown
# GTK4 entry (no caret extents).
case_gtk gtk4-scale-1.25 fx-gtk4 "120" 100 100 700 320 shown
# Field half under the top bar: the visible part starts at the work area.
case_gtk gtk3-under-bar fx-gtk3 "20" 100 0 700 320 shown
# Field flush with the work area's top edge: capsule goes below.
case_gtk gtk3-top-edge fx-gtk3 "0" 100 26 700 320 shown
# Field half scrolled out of a scroll pane.
case_gtk gtk3-scrolled fx-gtk3 "80 scroll" 100 100 700 320 clipped

# Gecko (Zen here; real Firefox runs the tall-field cases below) reports
# no field bounds at first, so the caret anchors the surfaces. The case forces that
# path with the debug hook, whatever Gecko reports later. A throwaway profile; no
# password store is used.
if command -v zen-browser >/dev/null; then
    cat > "$scratch/page.html" <<'HTML'
<!doctype html><meta charset=utf-8><title>gram placement</title>
<body style="margin:0"><input id=f value="teh quick fox"
 style="position:absolute;left:100px;top:200px;width:400px;height:30px;font-size:16px">
<script>document.getElementById('f').focus()</script>
HTML
    zen_profile=$(mktemp -d "$scratch/zen.XXXX")
    cat > "$zen_profile/user.js" <<'JS'
user_pref("browser.aboutwelcome.enabled", false);
user_pref("zen.welcome-screen.seen", true);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
JS
    echo 'NOTE gecko-caret: run in Zen with the field bounds switched off by GRAM_DEBUG_NO_FIELD_BOUNDS (debug hook); real Firefox is checked in GRAM-48'
    case_browser gecko-caret-scale-1.25 caret env GNOME_ACCESSIBILITY=1 MOZ_ENABLE_WAYLAND=1 \
        zen-browser --no-remote --profile "$zen_profile" "file://$scratch/page.html"
else
    echo 'SKIP gecko-caret: zen-browser is not installed'
fi

# Checklist 2.5: Firefox, a field taller than the window, the caret on line 40. Gram must
# put the surfaces next to the caret line, not over it and not at the field's edge, inside
# the window: first with that line in the middle of the window, then near its bottom. A
# throwaway profile; no password store is used.
if command -v firefox >/dev/null; then
    fields=$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/fixtures/acceptance-fields.html
    for at in middle bottom; do
        ff_profile=$(mktemp -d "$scratch/firefox.XXXX")
        cat > "$ff_profile/user.js" <<'JS'
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("toolkit.telemetry.reportingpolicy.firstRun", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("signon.rememberSignons", false);
user_pref("browser.preonboarding.enabled", false);
user_pref("termsofuse.bypassNotification", true);
user_pref("datareporting.policy.dataSubmissionPolicyBypassNotification", true);
JS
        case_browser "firefox-tall-$at" "tall $at" env GNOME_ACCESSIBILITY=1 MOZ_ENABLE_WAYLAND=1 \
            firefox --no-remote --profile "$ff_profile" "file://$fields?caret=40&at=$at#tall"
    done
else
    echo 'SKIP firefox-tall: firefox is not installed'
fi

# Chromium reports web content in device pixels. One input half cut off by an
# overflow box, then the same input scrolled out of sight.
if command -v chromium >/dev/null; then
    for scroll in 195 400; do
        cat > "$scratch/clip$scroll.html" <<HTML
<!doctype html><meta charset=utf-8><title>gram clip</title>
<body style="margin:0;background:#fff">
<div id=box style="position:absolute;left:100px;top:100px;width:400px;height:200px;overflow:auto;border:1px solid #888">
 <div style="height:180px">filler</div>
 <input id=f value="teh quick fox" style="width:360px;height:40px;font-size:16px;display:block">
 <div style="height:400px">more</div>
</div>
<script>f.focus(); box.scrollTop = $scroll;</script>
HTML
        if [[ $scroll == 195 ]]; then expect='chromium clipped'; else expect=hidden; fi
        case_browser chromium-scroll-$scroll "$expect" env ACCESSIBILITY_ENABLED=1 \
            chromium --ozone-platform=wayland --force-renderer-accessibility --password-store=basic \
            --user-data-dir="$scratch/chrome$scroll" --no-first-run --no-default-browser-check \
            --app="file://$scratch/clip$scroll.html"
    done
    fixture="$scratch/chromium-caret.html"
    cp -- "$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")/fixtures/chromium-caret.html" "$fixture"
    for mode in first scrolled clipped empty short rich; do
        case $mode in
            first | scrolled | rich) expect='viewport tall' ;;
            *) expect='viewport fallback' ;;
        esac
        case_browser "chromium-viewport-$mode" "$expect" env ACCESSIBILITY_ENABLED=1 \
            chromium --ozone-platform=wayland --force-renderer-accessibility --password-store=basic \
            --user-data-dir="$scratch/viewport-$mode" --no-first-run --no-default-browser-check \
            "file://$fixture#$mode"
    done
else
    echo 'SKIP chromium cases: chromium is not installed'
fi

printf '%s passed, %s failed\n' "$passed" "$failed"
if [[ $failed -ne 0 ]]; then exit 1; fi
# ONLY can match nothing, or every matching case can be missing its browser.
if [[ $passed -eq 0 ]]; then
    echo 'SKIP: no case ran.'
    exit 77
fi
