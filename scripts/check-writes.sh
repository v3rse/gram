#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/development.md, section 5).
# Live write check for gram-linux (GRAM-49): fix a word in GTK 3, GTK 4, Qt 6 widget and
# Qt Quick fields, then check the field text, selection and caret. GTK text views are also
# checked for kept formatting and native undo (the `rich` fixtures). Qt 6, and Qt 5 when its
# headers are there, are checked for what the app's own Ctrl+Z does after a write (the `undo`
# cases; docs/linux-writes.md records the answer).
# From an Omarchy session: cargo build --locked -p gram --example write_check
# Then run scripts/check-writes.sh target/debug/gram.
# Needs GTK 3 and 4 headers, Qt 6 base, widgets and declarative (qml6), Hyprland, a private
# headless parent compositor (see scripts/lib/private-session.sh), wtype, at-spi2-core,
# dbus, jq and cc/g++.
# The script takes the shared desktop lock itself; don't wrap it in flock.
# It runs a private session that cannot reach yours, so nothing opens on your desktop.
# Fixtures hold fake text only ("teh quick fox").
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

fail() {
    printf '%s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        { echo '-- gram.log (tail)'; tail -20 "$scratch/gram.log"; } >&2 2>/dev/null || true
    fi
    exit 1
}

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    [[ -x $gram ]] || fail 'Build gram first with cargo build --locked -p gram.'
    check=$(dirname -- "$gram")/examples/write_check
    [[ -x $check ]] || fail 'Build the driver first with cargo build --locked -p gram-linux --example write_check.'
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$check"
fi
shift
scratch=$1
gram=$2
check=$3
ps_begin "$scratch"
ps_stage_local_model

# --- Fixtures -------------------------------------------------------------------
cat > "$scratch/gtk.c" <<'C'
#include <gtk/gtk.h>
#include <glib-unix.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>

/* Modes: view (text view, "teh" selected, caret at its end), entry (plain entry),
   limit (entry that holds at most 8 characters), rich (a text view with bold text
   outside "teh" and a user edit in its undo history; SIGUSR1 writes a report). */
static GtkWidget *view;
static const char *mode;

/* After gram fixed the word: the bold must still be there, and undo must still
   reach the user's earlier edit. SetTextContents would drop both. */
static gboolean report(gpointer unused) {
    GtkTextBuffer *buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));
    GtkTextIter at;
    const char *verdict = "ok";
    gtk_text_buffer_get_iter_at_offset(buffer, &at, 14);
    GtkTextTag *bold = gtk_text_tag_table_lookup(gtk_text_buffer_get_tag_table(buffer), "bold");
    if (!gtk_text_iter_has_tag(&at, bold)) verdict = "formatting lost";
#if GTK_MAJOR_VERSION >= 4
    GtkTextIter from, to;
    for (int step = 0; step < 20 && gtk_text_buffer_get_can_undo(buffer); step++)
        gtk_text_buffer_undo(buffer);
    gtk_text_buffer_get_bounds(buffer, &from, &to);
    char *text = gtk_text_buffer_get_text(buffer, &from, &to, FALSE);
    if (g_str_has_suffix(text, " end")) verdict = "native undo lost";
    g_free(text);
#endif
    const char *path = getenv("GRAM_FIXTURE_REPORT");
    FILE *file = path ? fopen(path, "w") : NULL;
    if (file) { fputs(verdict, file); fclose(file); }
    return G_SOURCE_CONTINUE;
}

static gboolean seed_selection(gpointer unused) {
    if (strcmp(mode, "view") == 0 || strcmp(mode, "rich") == 0) {
        GtkTextBuffer *buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));
        GtkTextIter start, end;
        gtk_text_buffer_get_iter_at_offset(buffer, &start, 10);
        gtk_text_buffer_get_iter_at_offset(buffer, &end, 13);
        gtk_text_buffer_select_range(buffer, &end, &start);
    } else {
        gtk_editable_select_region(GTK_EDITABLE(view), 0, 3);
    }
    return G_SOURCE_REMOVE;
}

static void activate(GtkApplication *app, gpointer unused) {
    GtkWidget *window = gtk_application_window_new(app);
    gtk_window_set_title(GTK_WINDOW(window), "gram write fixture");
    gtk_window_set_default_size(GTK_WINDOW(window), 400, 200);
    if (strcmp(mode, "view") == 0 || strcmp(mode, "rich") == 0) {
        view = gtk_text_view_new();
        GtkTextBuffer *buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(view));
        if (strcmp(mode, "rich") == 0) {
#if GTK_MAJOR_VERSION >= 4
            gtk_text_buffer_set_enable_undo(buffer, TRUE);
            gtk_text_buffer_begin_irreversible_action(buffer);
#endif
            gtk_text_buffer_set_text(buffer, "some text\nteh quick fox\nlast line", -1);
#if GTK_MAJOR_VERSION >= 4
            gtk_text_buffer_end_irreversible_action(buffer);
#endif
            GtkTextIter from, to, last;
            gtk_text_buffer_create_tag(buffer, "bold", "weight", 700, NULL);
            gtk_text_buffer_get_iter_at_offset(buffer, &from, 14);
            gtk_text_buffer_get_iter_at_offset(buffer, &to, 23);
            gtk_text_buffer_apply_tag_by_name(buffer, "bold", &from, &to);
            /* The user's own edit, which native undo must still reach. */
            gtk_text_buffer_get_end_iter(buffer, &last);
            gtk_text_buffer_insert_interactive(buffer, &last, " end", -1, TRUE);
        } else {
            gtk_text_buffer_set_text(buffer, "some text\nteh quick fox\nlast line", -1);
        }
    } else {
        view = gtk_entry_new();
        if (strcmp(mode, "limit") == 0) {
            gtk_entry_set_max_length(GTK_ENTRY(view), 8);
#if GTK_MAJOR_VERSION >= 4
            gtk_editable_set_text(GTK_EDITABLE(view), "teh fox");
#else
            gtk_entry_set_text(GTK_ENTRY(view), "teh fox");
#endif
        } else {
#if GTK_MAJOR_VERSION >= 4
            gtk_editable_set_text(GTK_EDITABLE(view), "teh quick fox");
#else
            gtk_entry_set_text(GTK_ENTRY(view), "teh quick fox");
#endif
        }
    }
#if GTK_MAJOR_VERSION >= 4
    gtk_window_set_child(GTK_WINDOW(window), view);
    gtk_window_present(GTK_WINDOW(window));
#else
    gtk_container_add(GTK_CONTAINER(window), view);
    gtk_widget_show_all(window);
#endif
    gtk_widget_grab_focus(view);
    g_timeout_add(300, seed_selection, NULL);
}

int main(int argc, char **argv) {
    mode = argc > 1 ? argv[1] : "view";
    g_unix_signal_add(SIGUSR1, report, NULL);
    GtkApplication *app = gtk_application_new("org.gram.WriteFixture", G_APPLICATION_DEFAULT_FLAGS);
    g_signal_connect(app, "activate", G_CALLBACK(activate), NULL);
    return g_application_run(G_APPLICATION(app), 1, argv);
}
C
cat > "$scratch/qt.cpp" <<'CPP'
#include <QApplication>
#include <QLineEdit>
#include <QPlainTextEdit>
#include <QTextEdit>
#include <QTimer>
#include <QVBoxLayout>
#include <cstdio>
#include <cstring>

// `undo line|rich|plain TEXT`: one widget holding TEXT. The last line of
// GRAM_FIXTURE_REPORT is always what it holds now.
static int undo_fixture(QApplication &app, const char *kind, const QString &text) {
    FILE *report = fopen(qgetenv("GRAM_FIXTURE_REPORT").constData(), "w");
    auto put = [report](const QString &now) {
        fprintf(report, "%s\n", now.toUtf8().constData());
        fflush(report);
    };
    QWidget window;
    QVBoxLayout layout(&window);
    QWidget *edit;
    if (!strcmp(kind, "line")) {
        auto *line = new QLineEdit(text);
        QObject::connect(line, &QLineEdit::textChanged, put);
        edit = line;
    } else if (!strcmp(kind, "rich")) {
        auto *rich = new QTextEdit;
        rich->setPlainText(text);
        rich->moveCursor(QTextCursor::End);
        QObject::connect(rich, &QTextEdit::textChanged, [rich, put] { put(rich->toPlainText()); });
        edit = rich;
    } else {
        auto *plain = new QPlainTextEdit;
        plain->setPlainText(text);
        plain->moveCursor(QTextCursor::End);
        QObject::connect(plain, &QPlainTextEdit::textChanged,
                         [plain, put] { put(plain->toPlainText()); });
        edit = plain;
    }
    layout.addWidget(edit);
    put(text);
    window.resize(400, 200);
    window.show();
    edit->setFocus();
    return app.exec();
}

int main(int argc, char **argv) {
    QApplication app(argc, argv);
    if (argc > 3 && !strcmp(argv[1], "undo")) return undo_fixture(app, argv[2], argv[3]);
    if (argc > 1 && !strcmp(argv[1], "multi")) {
        // A text edit inside a top-level window matches how Qt editors expose it in AT-SPI.
        QWidget window;
        QVBoxLayout layout(&window);
        QTextEdit edit;
        layout.addWidget(&edit);
        edit.setPlainText("some text\nteh quick fox\nlast line");
        window.resize(400, 200);
        window.show();
        edit.setFocus();
        QTimer::singleShot(300, [&edit] {
            auto cursor = edit.textCursor();
            cursor.setPosition(10);
            cursor.setPosition(13, QTextCursor::KeepAnchor);
            edit.setTextCursor(cursor);
        });
        return app.exec();
    }
    QLineEdit edit;
    edit.setText("teh quick fox");
    edit.resize(400, 100);
    edit.show();
    edit.setFocus();
    QTimer::singleShot(300, [&edit] { edit.setSelection(0, 3); });
    return app.exec();
}
CPP
# Stock Qt Quick Controls only: no Accessible.* overrides.
cat > "$scratch/quick.qml" <<'QML'
import QtQuick
import QtQuick.Controls

ApplicationWindow {
    title: "gram write fixture"
    visible: true
    width: 400
    height: 200
    property string mode: Qt.application.arguments[Qt.application.arguments.length - 1]
    Loader {
        anchors.fill: parent
        sourceComponent: mode === "password" ? passwordField : mode === "field" ? textField : textArea
        onLoaded: item.forceActiveFocus()
    }
    Component {
        id: textArea
        TextArea {
            text: "teh quick fox"
            readOnly: mode === "readonly"
            Timer { interval: 300; running: true; onTriggered: parent.select(0, 3) }
        }
    }
    Component {
        id: textField
        TextField {
            text: "teh quick fox"
            Timer { interval: 300; running: true; onTriggered: parent.select(0, 3) }
        }
    }
    Component {
        id: passwordField
        TextField { text: "teh quick fox"; echoMode: TextInput.Password }
    }
}
QML
cc "$scratch/gtk.c" -o "$scratch/gtk3" $(pkg-config --cflags --libs gtk+-3.0)
cc "$scratch/gtk.c" -o "$scratch/gtk4" $(pkg-config --cflags --libs gtk4)
g++ -std=c++17 -fPIC "$scratch/qt.cpp" -o "$scratch/qt6" $(pkg-config --cflags --libs Qt6Widgets)
qt_undo=(qt6)
if pkg-config --exists Qt5Widgets; then
    g++ -std=c++17 -fPIC "$scratch/qt.cpp" -o "$scratch/qt5" $(pkg-config --cflags --libs Qt5Widgets)
    qt_undo+=(qt5)
else
    echo 'SKIPPED: qt5 undo: needs the Qt5 widgets headers'
fi

# --- Private desktop ------------------------------------------------------------
cat > "$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
ps_start_a11y

ps_spawn "$gram" daemon >"$scratch/gram.log" 2>&1
gdbus wait --session --timeout=40 org.gram.Gram

failures=0
# run_fixture <label> <driver mode> <fixer: fix|none> <command...>
run_fixture() {
    local label=$1 mode=$2 fixer=$3 summary=ok
    shift 3
    ps_spawn env GRAM_FIXTURE_REPORT="$scratch/$label.report" "$@" >"$scratch/$label.log" 2>&1
    local pid=$PS_PID
    local focused=
    for attempt in {1..100}; do
        if ps_hyprctl -j activewindow 2>/dev/null | jq -e --argjson pid "$pid" '.pid == $pid' >/dev/null; then
            focused=1
            break
        fi
        sleep 0.1
    done
    sleep 2
    if [[ -z $focused ]]; then
        summary='fixture never took focus'
    elif [[ $fixer == fix || $fixer == fix-report ]]; then
        # Fix the word, then read the field back: the text, selection and caret must hold.
        local reply
        reply=$("$gram" trigger fix 2>&1) || true
        [[ $reply == '1 fixed' ]] || summary="gram said: $reply"
        "$check" "$mode" >"$scratch/$label.check" 2>&1 || summary='read-back failed'
        if [[ $fixer == fix-report && $summary == ok ]]; then
            # The fixture checks its own formatting and undo history on SIGUSR1.
            rm -f "$scratch/$label.report"
            kill -USR1 "$pid"
            for attempt in {1..30}; do
                [[ -s $scratch/$label.report ]] && break
                sleep 0.1
            done
            [[ $(cat "$scratch/$label.report" 2>/dev/null) == ok ]] ||
                summary="fixture said: $(cat "$scratch/$label.report" 2>/dev/null || echo nothing)"
        fi
    else
        "$check" "$mode" >"$scratch/$label.check" 2>&1 || summary='driver failed'
    fi
    if [[ $summary == ok ]]; then
        printf '%s: PASS\n' "$label"
    else
        printf '%s: FAIL (%s)\n' "$label" "$summary"
        sed 's/^/    /' "$scratch/$label.check" 2>/dev/null | head -5 || true
        failures=$((failures + 1))
    fi
    ps_stop "$pid"
}

# The compositor drops the first key of each new virtual keyboard, hence the Shift tap.
keys() { wtype -k Shift_L -s 150 "$@"; sleep 0.5; }
ctrl_z() { keys -M ctrl -k z -m ctrl; }

# run_undo <qt5|qt6> <line|rich|plain> <replace|delete> <text> <reply> <fixed>: the app's own Ctrl+Z after gram
# wrote <fixed> over <text>. Qt's accessibility bridge sets a line edit's whole text, which
# drops its undo history; the text edits change theirs through a cursor, which keeps it.
run_undo() {
    local qt=$1 kind=$2 change=$3 text=$4 reply=$5 fixed=$6 label=$1-$2-undo-$3 summary=ok
    local report=$scratch/$label.report
    ps_spawn env GRAM_FIXTURE_REPORT="$report" QT_QPA_PLATFORM=wayland "$scratch/$qt" \
        undo "$kind" "$text" >"$scratch/$label.log" 2>&1
    local pid=$PS_PID
    for attempt in {1..100}; do
        ps_hyprctl -j activewindow 2>/dev/null |
            jq -e --argjson pid "$pid" '.pid == $pid' >/dev/null && break
        sleep 0.1
    done
    sleep 2
    now() { tail -n 1 "$report"; }
    # The user's own edit first: it shows that Ctrl+Z works in this field.
    keys -k End -k z
    [[ $(now) == "${text}z" ]] || summary="typing gave: $(now)"
    ctrl_z
    [[ $summary != ok || $(now) == "$text" ]] || summary="Ctrl+Z did not undo typing: $(now)"
    keys -k End -k z
    if [[ $summary == ok ]]; then
        local said
        said=$("$gram" trigger fix 2>&1) || true
        sleep 1
        if [[ $said != "$reply" || $(now) != "${fixed}z" ]]; then
            summary="gram said '$said' and the field reads: $(now)"
        fi
    fi
    if [[ $summary == ok ]]; then
        ctrl_z
        if [[ $kind == line ]]; then
            ctrl_z
            [[ $(now) == "${fixed}z" ]] || summary="Ctrl+Z changed a line edit: $(now)"
        else
            # A replacement is two undo steps (remove, insert); a deletion is one.
            if [[ $change == replace ]]; then
                [[ -z $(now) ]] || summary="first Ctrl+Z gave: $(now)"
                ctrl_z
            fi
            [[ $summary != ok || $(now) == "${text}z" ]] || summary="Ctrl+Z gave: $(now)"
        fi
    fi
    if [[ $summary == ok ]]; then
        printf '%s: PASS\n' "$label"
    else
        printf '%s: FAIL (%s)\n' "$label" "$summary"
        failures=$((failures + 1))
    fi
    ps_stop "$pid"
}

quick=(env QT_QPA_PLATFORM=wayland QT_QUICK_BACKEND=software qml6 "$scratch/quick.qml" --)
run_fixture gtk3-text-view fixed fix "$scratch/gtk3" view
run_fixture gtk4-text-view fixed fix "$scratch/gtk4" view
run_fixture gtk4-text-view-position position none "$scratch/gtk4" view
run_fixture gtk3-text-view-rich fixed fix-report "$scratch/gtk3" rich
run_fixture gtk4-text-view-rich fixed fix-report "$scratch/gtk4" rich
run_fixture gtk3-entry fixed fix "$scratch/gtk3" entry
run_fixture gtk4-entry fixed fix "$scratch/gtk4" entry
run_fixture gtk3-entry-limit limit none "$scratch/gtk3" limit
run_fixture gtk4-entry-limit limit none "$scratch/gtk4" limit
run_fixture qt6-line-edit fixed fix env QT_QPA_PLATFORM=wayland "$scratch/qt6"
run_fixture qt6-text-edit fixed fix env QT_QPA_PLATFORM=wayland "$scratch/qt6" multi
run_fixture qt6-text-edit-newline newline none env QT_QPA_PLATFORM=wayland "$scratch/qt6" multi
run_fixture quick-text-area fixed fix "${quick[@]}" area
run_fixture quick-text-area-newline newline none "${quick[@]}" area
run_fixture quick-text-field fixed fix "${quick[@]}" field
run_fixture quick-text-area-readonly refused none "${quick[@]}" readonly
run_fixture quick-password refused none "${quick[@]}" password
for qt in "${qt_undo[@]}"; do
    for kind in line rich plain; do
        run_undo "$qt" "$kind" replace 'We was waiting. Fix teh quick fox.' '2 fixed' \
            'We were waiting. Fix the quick fox.'
        run_undo "$qt" "$kind" delete 'We saw the the fox.' '1 fixed' 'We saw the fox.'
    done
done

((failures == 0)) || fail "$failures write check(s) failed."
printf '%s\n' 'All write checks passed.'
