#!/usr/bin/env bash
# Set GRAM_ACCEPTANCE_REWRITE_DIR to the Fast model fixture (docs/development.md, section 5).
# Live check for Chromium and Electron text access (GRAM-34).
#
# From an Omarchy session:
#   cargo build --locked -p gram
#   cargo build --locked -p gram-linux --example write_check (for the position suite)
#   cmake -S addon -B target/addon -G Ninja && cmake --build target/addon
#   scripts/check-chromium.sh target/debug/gram target/addon
#
# Needs labwc (the private headless parent compositor), Hyprland, fcitx5, chromium, wtype,
# at-spi2-core, dbus, gdbus, jq and rg. If labwc is missing the script prints UNRUN and
# exits 77: the check did not run, which is not a pass.
# The script takes the shared desktop lock itself; don't wrap it in flock.
#
# Everything runs in a private session built by scripts/lib/private-session.sh: its own
# headless Hyprland inside a headless labwc, its own D-Bus, accessibility bus and fcitx5,
# and a throwaway Chromium profile with --password-store=basic. Nothing opens in your
# session. Your Chromium, Slack, Discord and fcitx5 are never touched: the private
# XDG_CONFIG_HOME means your chromium-flags.conf is not read either.
#
# What it checks, in Chromium and in a Chromium app window (how Omarchy runs Discord):
#   * Fix corrects the field; the reply counts the changes
#   * gram's Ctrl+Z inside four seconds restores the original in one step
#   * a deletion-only Correction is one native undo step after the four-second window
#   * Corrections in a rich editor keep the formatting between them
#   * Typing after Fix starts at the original caret before a focusable URL
#   * A refused Fix in an inline preview leaves the next keystroke at the original caret
#   * Fix and undo cover multiple paragraphs with a caret or a selection across blocks
#   * A new Fix after adding a paragraph checks it and undoes only the new edit
#   * Fix and undo work after emoji and other characters outside the Basic Multilingual
#     Plane, in one paragraph and across paragraphs
#   * a user selection after an emoji limits Fix to the selected word in either direction
#   * Fix refuses a user selection when Chromium cannot report its offsets
#   * a selection across an empty paragraph limits Fix to the selected text in both directions
#   * Fix and Undo keep a blank line in a compose body, with or without a signature
#   * gram's undo restores all of three paragraphs with the caret in the first, and every
#     Correction in a field of 300 paragraphs, in the same page used for manual acceptance
#   * Fix and undo work with a caret or a selection within a paragraph beside a list
#   * Fix changes nothing when only the break between two paragraphs is selected, with or without a list
#   * Fix gives up quickly when that selection appears after its first edit
#   * a field of more than 4000 bytes: only the text near the caret is corrected, and the
#     capsule says "Only part of this field was checked"
# With GRAM_CHECK_ELECTRON=<electron binary> it also runs an Electron window (the stand-in
# for Slack). It never starts your Slack: that needs your login.
#
# A third argument picks another suite instead of the one above:
#   cold  First Fix and Undo without an accessibility probe. Set GRAM_CHECK_ELECTRON
#         to run Electron instead of Chromium, each in its own fresh session.
#   lexical  Fix and undo in a Lexical composer set up like T3 Code's (checklist 3.2):
#            S1, Shift+Enter, S2, Fix gives "4 fixed", both paragraphs are corrected with
#            the break kept, and one Ctrl+Z restores both. scripts/qa/prepare-lexical.sh
#            stages a pinned Lexical from npm first (or set GRAM_LEXICAL_DIR to a staged
#            copy); without npm or the network the suite skips with exit 77.
#   position  Stale caret, fresh correction and undo, plus compose Rewrite and Undo.
#   typing   Typing feel with Always-on (checklist 2.4): see scripts/qa/typing-feel.py.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/check-logs.sh"
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/chromium-undo.sh"

if [[ ${1:-} != --inside ]]; then
    gram=$(realpath -- "${1:-target/debug/gram}")
    addon=$(realpath -- "${2:-target/addon}")
    if ! command -v labwc >/dev/null; then
        echo 'UNRUN: labwc is not installed, so there is no private parent compositor.' >&2
        echo 'Install labwc and run this again. No live check ran.' >&2
        exit 77
    fi
    for tool in Hyprland fcitx5 chromium wtype jq rg gdbus dbus-run-session flock; do
        command -v "$tool" >/dev/null || { echo "FAIL: $tool is required." >&2; exit 1; }
    done
    [[ -x $gram ]] || { echo 'FAIL: Build gram first with cargo build --locked -p gram.' >&2; exit 1; }
    [[ -f $addon/libgramaddon.so && -f $addon/gram.conf ]] || {
        echo 'FAIL: Build the add-on first: cmake -S addon -B target/addon -G Ninja && cmake --build target/addon.' >&2
        exit 1
    }
    electron=${GRAM_CHECK_ELECTRON:-}
    [[ -z $electron ]] || electron=$(realpath -- "$electron")
    suite=${3:-all}
    lexical=
    case $suite in
        all | typing | cold) ;;
        position)
            [[ -x $(dirname -- "$gram")/examples/write_check ]] || {
                echo 'FAIL: Build the driver first with cargo build --locked -p gram-linux --example write_check.' >&2
                exit 1
            }
            ;;
        lexical)
            lexical=${GRAM_LEXICAL_DIR:-}
            if [[ -z $lexical ]]; then
                lexical=$("$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")/qa/prepare-lexical.sh") || {
                    echo 'SKIP: could not stage Lexical (needs npm and the network once).' >&2
                    exit 77
                }
            fi
            lexical=$(realpath -- "$lexical")
            [[ -f $lexical/index.html ]] || { echo "FAIL: $lexical/index.html is missing." >&2; exit 1; }
            ;;
        *) echo "FAIL: unknown suite '$suite' (all, lexical, position or typing)." >&2; exit 2 ;;
    esac
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$gram" "$addon" "$electron" "$suite" "$lexical"
fi
shift
scratch=$1
gram=$2
control_path=/org/gram/Gram
if [[ $("$gram" build-info) == local-only ]]; then control_path+=/Local; fi
addon=$3
electron=${4:-}
suite=${5:-all}
lexical=${6:-}
ps_begin "$scratch"
if [[ $suite != position ]]; then ps_stage_local_model; fi

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    if [[ -n ${scratch:-} && -d $scratch ]]; then
        qa_log_tails 20 >&2 2>/dev/null || true
        qa_addon_bus_tail 80 >&2 2>/dev/null || true
    fi
    exit 1
}
pass() { printf 'ok: %s\n' "$*"; }

# The private parent compositor and the private Hyprland on top of it.
mkdir "$scratch/labwc"
printf '<labwc_config><core><xwayland>false</xwayland></core></labwc_config>\n' >"$scratch/labwc/rc.xml"
export PS_PARENT_CMD="env WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 labwc --config-dir $scratch/labwc"
cat >"$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
hl.layer_rule({ name = "gram_status", match = { namespace = "gram-status" }, no_anim = true })
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1
ps_start_keyboard
# Let the private launcher and gram see the same saved accessibility choice.
if [[ $suite == cold ]]; then export GSETTINGS_BACKEND=keyfile; fi
ps_start_a11y

# gram's add-on loads from the private data dir through an absolute Library path.
mkdir -p "$XDG_DATA_HOME/fcitx5/addon"
cp "$addon/gram.conf" "$XDG_DATA_HOME/fcitx5/addon/gram.conf"
ps_spawn fcitx5 --disable clipboard,notificationitem,superwhisper >"$scratch/fcitx5.log" 2>&1
gdbus wait --session --timeout=15 org.gram.Addon || fail 'fcitx5 did not load the gram add-on.'
ps_spawn stdbuf -oL dbus-monitor --session \
    "destination='org.gram.Addon'" \
    "type='method_return',sender='org.gram.Addon'" \
    "type='error',sender='org.gram.Addon'" \
    "interface='org.gram.Addon3'" \
    >"$scratch/addon-bus" 2>&1

if [[ $suite == typing || $suite == cold ]]; then
    # The typing suite switches Always-on on and off through this file while gram runs.
    mkdir -p "$XDG_CONFIG_HOME/gram"
    printf '[always_on]\nenabled = false\npause_ms = 700\n' >"$XDG_CONFIG_HOME/gram/config.toml"
fi
# The position driver owns the daemon's name on the private bus so the add-on
# applies its normal sender check to the driver.
if [[ $suite != position ]]; then
    ps_spawn env GRAM_TRACE_SURFACES=1 GRAM_LOG=trace "$gram" daemon >"$scratch/gram.log" 2>&1
    gram_pid=$PS_PID
    gdbus wait --session --timeout=60 org.gram.Gram || fail 'The gram daemon did not start.'
fi

# One page, with plain and rich fields. The page copies the field into its title, so the check reads
# the field's text from the window title and needs no extra tools in the browser.
# #short: an empty field. #long: about 7000 bytes with a typo at byte 3500 (where the
# caret sits) and another at the very end, which is more than 2000 bytes from the caret
# and so outside what gram reads.
cat >"$scratch/page.html" <<'HTML'
<!doctype html>
<meta charset="utf-8">
<title>ready</title>
<textarea id="short" rows="4" cols="60"></textarea>
<textarea id="plain" rows="4" cols="60">I can recieve it.

I will recieve it.</textarea>
<textarea id="long" rows="8" cols="60"></textarea>
<div id="rich" contenteditable="true" role="textbox">teh <strong>dog</strong> and recieve it</div>
<div id="growing" contenteditable="true" role="textbox" aria-multiline="true"
  ><p>teh cat</p><p>The dog sat.</p></div>
<!-- The URL is a focusable object in the paragraph, as in an inline preview. -->
<div id="linked" contenteditable="true" role="textbox"
  ><div>Please send teh notes. <span tabindex="-1">https://example.invalid/teh</span></div></div>
<div id="preview" contenteditable="true" role="textbox"
  ><div>Please send <span style="background: silver">teh</span> and teh notes.</div></div>
<div id="blocks" contenteditable="true" role="textbox" aria-multiline="true"
  ><p>I can recieve it. teh first <code>cargo check</code> and recieve it.</p
  ><p>teh dog and recieve it <a href="https://example.test/">here</a>.</p></div>
<div id="emoji" contenteditable="true" role="textbox">I love it 😂😂😂 teh 👩‍💻 dog 🇩🇪 and recieve it</div>
<textarea id="emoji-selection" rows="4" cols="60"></textarea>
<div id="emojiblocks" contenteditable="true" role="textbox" aria-multiline="true"
  ><p>I love it 😀 teh end 👋🏽 and recieve it.</p
  ><p>teh dog and recieve it.</p></div>
<div id="emptyblocks" contenteditable="true" role="textbox" aria-multiline="true"
  ><p>I can recieve it.</p><p><br></p><p>teh dog and recieve it.</p></div>
<div id="compose" contenteditable="true" role="textbox" aria-multiline="true"
  ><div dir="ltr">I can recieve it.<br><br>I will recieve it.</div></div>
<div id="bigdom" style="display:none"><div id="msgs"></div><div id="biged" contenteditable="true" role="textbox" aria-multiline="true"><p dir="ltr"><span>teh dog and recieve it</span></p></div></div>
<script>
  const [which = 'short', selection] = (location.hash.slice(1) || 'short').split(':');
  let field = document.getElementById(which);
  if (which === 'compose' && selection === 'unsafe') {
    field.firstChild.innerHTML = 'I can recieve it.<br><br>I <span style="background: silver">will</span> recieve it.';
  }
  if (which === 'compose' && selection === 'single') {
    field.firstChild.textContent = 'I can recieve it.';
  }
  if (which === 'compose' && selection === 'signature') {
    field.insertAdjacentHTML('beforeend', '<div><br></div><div>Best, Team</div>');
  }
  if (which === 'preview' && selection === 'break') {
    field.firstChild.insertAdjacentHTML('beforeend', '<br><br>Done.');
  }
  const withList = which === 'blocks' && selection?.startsWith('list');
  if (withList) {
    field.insertAdjacentHTML('beforeend', '<ul><li>teh list item</li></ul>');
  }
  if (which === 'bigdom') {
    field.style.display = 'block';
    const msgs = document.getElementById('msgs');
    for (let i = 0; i < 600; i++) {
      const d = document.createElement('div');
      d.innerHTML = `<article><span>User ${i}</span><p>Message body ${i}</p></article>`;
      msgs.appendChild(d);
    }
    field = document.getElementById('biged');
    field.scrollIntoView();
  }
  const filler = 'word '.repeat(700);
  function report() {
    const v = field.value ?? field.textContent;
    if (which === 'long') {
      document.title = 'near=' + v.slice(3500, 3515) + '|far=' + v.slice(-15) + '|len=' + v.length;
    } else if (which === 'compose') {
      const cursor = getSelection();
      const { firstChild: first, lastChild: last } = field.firstChild;
      const atEnd = cursor.focusNode === last && cursor.focusOffset === last.length;
      const whole = cursor.anchorNode === first && cursor.anchorOffset === 0;
      const position = atEnd && (cursor.isCollapsed ? 'caret' : whole && 'selected');
      document.title = 'T:' + field.innerText.replaceAll('\n', '|') + '|' + position;
    } else if (which === 'linked') {
      const cursor = getSelection();
      const caret = document.activeElement === field && cursor.isCollapsed &&
        cursor.focusNode === field.firstChild.firstChild ? cursor.focusOffset : -1;
      const url = field.querySelector('span[tabindex="-1"]')?.textContent;
      document.title = 'T:' + v + '|caret=' + caret + '|url=' + url;
    } else if (['blocks', 'emojiblocks', 'emptyblocks', 'growing'].includes(which)) {
      const ps = [...field.querySelectorAll('p')].map(p => p.textContent);
      const code = field.querySelector('code')?.textContent ?? '';
      const link = field.querySelector('a')?.getAttribute('href') ?? '';
      document.title = which === 'blocks'
        ? 'T:' + ps.join('|') + '|code=' + code + '|link=' + link
        : 'T:' + ps.join('|');
      if (withList) document.title += '|list=' + field.querySelector('ul > li')?.textContent;
    } else {
      const bold = field.querySelector('strong')?.textContent ?? '';
      document.title = which === 'rich' ? 'T:' + v + '|bold=' + bold : 'T:' + v;
    }
  }
  function positionCaret() {
    if (which === 'long') {
      field.setSelectionRange(3508, 3508);
    } else if (which === 'plain') {
      field.select();
    } else if (which === 'emoji-selection') {
      const start = field.value.indexOf('teh');
      field.setSelectionRange(start + Number(selection === 'unreadable'), start + 3,
        selection === 'reverse' ? 'backward' : 'forward');
    } else if (which === 'linked') {
      getSelection().collapse(field.firstChild.firstChild, 7);
    } else if (which === 'compose') {
      const { firstChild: first, lastChild: last } = field.firstChild;
      if (selection === 'unsafe') getSelection().collapse(first, 0);
      else if (selection !== 'caret') getSelection().setBaseAndExtent(first, 0, last, last.length);
      else getSelection().collapse(last, last.length);
    } else if (which === 'preview') {
      const end = field.firstChild.lastChild;
      getSelection().collapse(end, end.length);
    } else if (which === 'rich' || which === 'emoji') {
      getSelection().collapse(field, field.childNodes.length);
    } else if (which === 'emojiblocks' || which === 'growing') {
      const last = field.lastElementChild;
      getSelection().collapse(last.firstChild, last.firstChild.length);
    } else if (which === 'emptyblocks') {
      const [first, , last] = field.querySelectorAll('p');
      const start = first.firstChild.data.indexOf('recieve');
      const end = last.firstChild.data.indexOf(' and');
      if (selection === 'reverse') {
        getSelection().setBaseAndExtent(last.firstChild, end, first.firstChild, start);
      } else {
        getSelection().setBaseAndExtent(first.firstChild, start, last.firstChild, end);
      }
    } else if (which === 'blocks') {
      const [first, second] = field.querySelectorAll('p');
      if (selection === 'across') {
        getSelection().setBaseAndExtent(first.firstChild, first.firstChild.data.indexOf("teh"),
          second.firstChild, second.firstChild.length);
      } else if (selection === 'break' || selection === 'listbreak') {
        getSelection().setBaseAndExtent(first.lastChild, first.lastChild.length,
          second.firstChild, 0);
      } else if (selection === 'listselection') {
        const text = second.firstChild;
        getSelection().setBaseAndExtent(text, 0, text, text.data.indexOf(' and '));
      } else {
        getSelection().collapse(second.firstChild, second.firstChild.length);
      }
    } else if (which === 'bigdom') {
      const span = field.querySelector('span');
      getSelection().collapse(span.firstChild, span.firstChild.length);
    }
  }
  if (which === 'long') {
    field.value = filler + 'teh dog ' + filler + 'and recieve it';
  } else if (which === 'emoji-selection') {
    field.value = selection === 'unreadable'
      ? '😀😀😀 teh dog and recieve it'
      : 'I love it 😀 teh dog and recieve it';
  }
  field.addEventListener('input', report);
  if (which === 'linked' || which === 'compose') document.addEventListener('selectionchange', report);
  if (which === 'preview') {
    // Reveal the delimiters when the selection enters the inline text.
    // The selected letters stay the same but their offsets change.
    const span = field.querySelector('span');
    document.addEventListener('selectionchange', () => {
      if (!span.contains(getSelection().focusNode) || span.dataset.open) return;
      span.dataset.open = 'true';
      span.before('`');
      span.after('`');
      report();
    });
  }
  field.addEventListener('keydown', (event) => {
    if (which === 'growing' && event.key === 'F9') {
      event.preventDefault();
      const paragraph = document.createElement('p');
      paragraph.textContent = 'I can recieve it.';
      field.append(paragraph);
      positionCaret();
      report();
    }
    if (event.key === 'F8') {
      event.preventDefault();
      positionCaret();
    }
  });
  if (selection === 'latebreak') {
    // Select only the paragraph break as soon as gram's first Correction arrives.
    field.addEventListener('input', () => {
      const [first, second] = field.querySelectorAll('p');
      if (!first.textContent.includes('receive')) return;
      getSelection().setBaseAndExtent(first.lastChild, first.lastChild.length,
        second.firstChild, 0);
    });
  }
  function focusField() {
    field.focus();
    positionCaret();
    report();
  }
  if (which === 'bigdom') {
    setTimeout(() => {
      field.scrollIntoView();
      focusField();
    }, 100);
  } else {
    focusField();
  }
</script>
HTML
cp -- "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/fixtures/acceptance-fields.html" "$scratch/"
cat >"$scratch/electron-main.js" <<'JS'
const { app, BrowserWindow } = require('electron');
app.whenReady().then(() => {
  const window = new BrowserWindow({ width: 700, height: 400 });
  window.loadURL(process.argv[process.argv.length - 1]);
});
JS

app_pid=
stop_app() {
    [[ -z $app_pid ]] || ps_stop "$app_pid"
    app_pid=
}

# The title of the one window in the private compositor, without the browser's suffix.
window_title() {
    ps_hyprctl -j clients | jq -r '.[0].title // ""' | sed 's/ - Chromium$//'
}

wait_for_title() {
    local pattern=$1 title
    for _ in {1..150}; do
        title=$(window_title)
        # shellcheck disable=SC2053 # the pattern is meant as a glob
        [[ $title == $pattern ]] && return
        sleep 0.1
    done
    fail "${FUNCNAME[1]}: the browser field did not reach the expected state."
}

# launch_page KIND FIELD: start the page in a fresh private browser, wait until its field
# has the keyboard and the add-on sees an input context for it.
launch_page() {
    local kind=$1 field=$2 url="file://$scratch/page.html#$2"
    local extra=()
    case $field in
        growing) extra=(--disable-background-networking) ;;
        three | lines) url="file://$scratch/acceptance-fields.html?check=1#$field" ;;
        # The page loads Lexical's modules from file://, which Chromium allows only with this flag.
        lexical) url="file://$lexical/index.html" extra=(--allow-file-access-from-files) ;;
        typing) url="file://$scratch/typing.html" ;;
    esac
    stop_app
    rm -f "$scratch/reply"
    local profile
    profile=$(mktemp -d "$scratch/profile.XXXXXX")
    local flags=(--user-data-dir="$profile" --password-store=basic --no-first-run
        --no-default-browser-check --ozone-platform=wayland
        --enable-wayland-ime --wayland-text-input-version=3 --force-renderer-accessibility
        "${extra[@]}")
    case $kind in
        chromium) ps_spawn env ACCESSIBILITY_ENABLED=1 chromium "${flags[@]}" "$url" >"$scratch/chromium.log" 2>&1 ;;
        app) ps_spawn env ACCESSIBILITY_ENABLED=1 chromium "${flags[@]}" --app="$url" >"$scratch/chromium.log" 2>&1 ;;
        electron) ps_spawn env -u ELECTRON_RUN_AS_NODE ACCESSIBILITY_ENABLED=1 "$electron" \
            --user-data-dir="$profile" --password-store=basic --ozone-platform=wayland \
            --enable-wayland-ime --wayland-text-input-version=3 --force-renderer-accessibility \
            "$scratch/electron-main.js" "$url" >"$scratch/chromium.log" 2>&1 ;;
    esac
    app_pid=$PS_PID
    for _ in {1..300}; do
        [[ $(ps_hyprctl -j activewindow | jq -r '.title // ""') == '' ]] || break
        sleep 0.1
    done
    if [[ $field == long ]]; then wait_for_title 'near=*'; else wait_for_title 'T:*'; fi
    for _ in {1..300}; do
        gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
            --method org.gram.Addon3.CanCatch 2>"$scratch/addon-error" | rg -q true && break
        sleep 0.1
    done
    gdbus call --session --dest org.gram.Addon --object-path /org/gram/Addon \
        --method org.gram.Addon3.CanCatch 2>"$scratch/addon-error" | rg -q true ||
        fail "$kind: the add-on never saw an input context for the page's field."
    # An AT-SPI client can wake the renderer and hide a first-press failure.
    # The cold check uses only the page title and input context before Fix.
    if [[ $suite == cold ]]; then return; fi
    # Wait for Chromium's renderer accessibility tree to publish the focused editable node.
    python3 - "$app_pid" <<'PY' || fail "$kind: AT-SPI never exposed the focused editable field."
import sys, time
import gi
gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib
Atspi.init()
desktop = Atspi.get_desktop(0)
pid = int(sys.argv[1])
def has_focused_editable():
    ss = Atspi.StateSet()
    ss.add(Atspi.StateType.FOCUSED)
    rule = Atspi.MatchRule.new(
        ss, Atspi.CollectionMatchType.ALL,
        {}, Atspi.CollectionMatchType.ALL,
        [], Atspi.CollectionMatchType.ALL,
        [], Atspi.CollectionMatchType.ALL,
        False,
    )
    for i in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(i)
        if not app or app.get_process_id() != pid:
            continue
        for w_idx in range(app.get_child_count()):
            win = app.get_child_at_index(w_idx)
            if not win or "Collection" not in win.get_interfaces():
                continue
            for m in Atspi.Collection.get_matches(win, rule, Atspi.CollectionSortOrder.CANONICAL, 16, True):
                if m.get_state_set().contains(Atspi.StateType.EDITABLE):
                    return True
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
    if [[ $field != short && $field != lexical && $field != typing && $field != compose:* ]]; then
        # A prefilled field can omit surrounding text until keyboard input: always in some
        # Electron fields, and now and then in Chromium on a busy machine. gram refuses a Fix
        # there ("Text changed"). So this key press hides that first-use refusal: these
        # checks do not cover a Fix in a prefilled field that nobody has typed in.
        # Type and remove one character, then restore the fixture's caret or selection.
        keys -M ctrl -k End -m ctrl
        type_text x
        keys -k BackSpace -k F8
    fi
    return
}

# The compositor drops the first key of a new virtual keyboard, so every call starts with
# a throwaway Shift tap.
keys() { wtype -k Shift_L -s 150 "$@"; sleep 0.4; }
type_text() { wtype -k Shift_L -s 150 -s 150 "$1"; sleep 0.4; }
ctrl_z() { keys -M ctrl -k z -m ctrl; }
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
fix() {
    mark_undo
    "$gram" trigger fix >"$scratch/reply" 2>&1 || fail 'Fix failed.'
}

# The daemon answers a Fix and ends an undo when it is done, however slow a busy machine
# makes that. Only a daemon that hangs gets as far as this many seconds.
hang_guard=300

original='teh dog and recieve it'
fixed='The dog and receive it'

check_short() {
    local kind=$1
    launch_page "$kind" short
    type_text "$original"
    wait_for_title "T:$original"

    # 1. Fix corrects the field.
    fix
    rg -q '2 fixed' "$scratch/reply" || fail "$kind: unexpected Fix reply."
    wait_for_title "T:$fixed"
    pass "$kind: Fix corrected the field."

    # 2. gram's own Ctrl+Z inside four seconds puts the original back.
    gram_undo "$kind: short field" 2
    wait_for_title "T:$original"
    pass "$kind: Ctrl+Z inside 4 s restored the original."

    [[ -f $XDG_STATE_HOME/gram/gram.log ]] || fail "$kind: gram state log was not created."
    qa_assert_no_field_text -e 'recieve' -e 'teh dog' "$scratch/reply"
}

check_deletion() {
    local kind=$1 repeated='I saw the the movie last night.' corrected='I saw the movie last night.'
    launch_page "$kind" short
    type_text "$repeated"
    wait_for_title "T:$repeated"
    fix
    rg -q '1 fixed' "$scratch/reply" || fail "$kind: unexpected deletion reply."
    wait_for_title "T:$corrected"
    sleep 5
    ctrl_z
    wait_for_title "T:$repeated"
    pass "$kind: one app Ctrl+Z undid the deletion-only Correction."
}

check_linked() {
    local kind=$1 url='https://example.invalid/teh'
    launch_page "$kind" linked
    wait_for_title "T:Please send teh notes. $url|caret=7|url=$url"
    fix
    rg -q '1 fixed' "$scratch/reply" || fail "$kind: expected one Fix before the link."
    wait_for_title "T:Please send the notes. $url|caret=7|url=$url"
    type_text x
    wait_for_title "T:Please xsend the notes. $url|caret=8|url=$url"
    pass "$kind: typing after Fix stayed in the editor before a link."
}

check_preview() {
    local kind=$1 status=0 original='Please send teh and teh notes.'
    if [[ ${2:-} == preview:break ]]; then original+='Done.'; fi
    launch_page "$kind" "${2:-preview}"
    wait_for_title "T:$original"
    "$gram" trigger fix >"$scratch/reply" 2>&1 || status=$?
    (( status != 0 )) && rg -q 'Text changed' "$scratch/reply" ||
        fail "$kind: expected a refusal before selecting inline text."
    sleep 2
    type_text x
    wait_for_title "T:${original}x"
    pass "$kind: typing after a refused Fix appended to the inline preview."
}

check_rich() {
    local kind=$1
    launch_page "$kind" rich
    wait_for_title "T:$original|bold=dog"
    fix
    wait_for_title "T:$fixed|bold=dog"
    gram_undo "$kind: rich field" 2
    wait_for_title "T:$original|bold=dog"
    pass "$kind: Fix and gram undo kept the formatting between Corrections."
}

check_new_paragraph() {
    local kind=$1 first='T:The cat|The dog sat.'
    launch_page "$kind" growing
    fix
    wait_for_title "$first"
    # Keep focus on the same editor while its accessible children change.
    keys -k F9
    wait_for_title "$first|I can recieve it."
    [[ $(undo_surface_status) == applied ]] || fail "$kind: first Undo expired before the next Fix."
    fix
    rg -q '1 fixed' "$scratch/reply" || fail "$kind: Fix missed the added paragraph."
    wait_for_title "$first|I can receive it."
    gram_undo "$kind: added paragraph" 1
    wait_for_title "$first|I can recieve it."
    type_text x
    wait_for_title "$first|I can recieve it.x"
    pass "$kind: Fix and Undo used the new paragraph and left the caret there."
}

check_blocks() {
    local kind=$1
    local mode=$2
    local suffix='|code=cargo check|link=https://example.test/'
    local original_blocks="T:I can recieve it. teh first cargo check and recieve it.|$original here.$suffix"
    local prefix='I can receive it. the' count=5 description='a caret in the last paragraph'
    if [[ $mode == across ]]; then
        prefix='I can recieve it. The'
        count=4
        description='a cross-paragraph selection'
    fi
    local fixed_blocks="T:$prefix first cargo check and receive it.|$fixed here.$suffix"
    launch_page "$kind" "blocks:$mode"
    wait_for_title "$original_blocks"
    fix
    rg -q "$count fixed" "$scratch/reply" || fail "$kind: unexpected multi-block Fix reply."
    wait_for_title "$fixed_blocks"
    gram_undo "$kind: blocks ($mode)" "$count"
    wait_for_title "$original_blocks"
    pass "$kind: Fix and gram undo worked across paragraphs with $description."
}

check_list_paragraph() {
    local kind=$1 mode=$2
    local first='I can recieve it. teh first cargo check and recieve it.'
    local suffix=' here.|code=cargo check|link=https://example.test/|list=teh list item'
    local corrected=$fixed count=2 description='a caret'
    if [[ $mode == listselection ]]; then
        corrected='The dog and recieve it'
        count=1
        description='a selection'
    fi
    launch_page "$kind" "blocks:$mode"
    wait_for_title "T:$first|$original$suffix"
    fix
    rg -q "$count fixed" "$scratch/reply" || fail "$kind: unexpected Fix reply for $description beside a list."
    wait_for_title "T:$first|$corrected$suffix"
    gram_undo "$kind: $description beside a list" "$count"
    wait_for_title "T:$first|$original$suffix"
    qa_assert_no_field_text -e 'recieve' -e 'teh dog' -e 'teh list item' "$scratch/reply"
    pass "$kind: Fix and gram undo worked with $description in a paragraph beside a list."
}

# Only the break between two paragraphs is selected: no block holds any of the selection,
# so Fix must not treat it as a caret and correct text around it.
check_break() {
    local kind=$1 mode=$2
    local original_blocks="T:I can recieve it. teh first cargo check and recieve it.|$original here.|code=cargo check|link=https://example.test/"
    local fixture='paragraphs'
    if [[ $mode == listbreak ]]; then
        original_blocks+='|list=teh list item'
        fixture='paragraphs and a list'
    fi
    launch_page "$kind" "blocks:$mode"
    wait_for_title "$original_blocks"
    local commits status=0
    commits=$(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true)
    "$gram" trigger fix >"$scratch/reply" 2>&1 || status=$?
    sleep 1
    [[ $(window_title) == "$original_blocks" ]] ||
        fail "$kind: Fix edited text outside a selected paragraph break in $fixture."
    [[ $(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true) == "$commits" ]] ||
        fail "$kind: Fix sent an edit while only a paragraph break was selected."
    ((status != 0)) && rg -q 'Text changed' "$scratch/reply" ||
        fail "$kind: unexpected reply for a selected paragraph break."
    qa_assert_no_field_text -e 'recieve' -e 'teh dog' -e 'teh list item' "$scratch/reply"
    pass "$kind: Fix changed nothing while only a paragraph break was selected in $fixture."
}

# The same selection appears right after Fix's first edit. gram waits for its own edit to
# show, so it must give up within its one-second budget, and send nothing more.
check_late_break() {
    local kind=$1
    local original_blocks="T:I can recieve it. teh first cargo check and recieve it.|$original here.|code=cargo check|link=https://example.test/"
    launch_page "$kind" blocks:latebreak
    wait_for_title "$original_blocks"
    local before after started elapsed reply
    before=$(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true)
    started=$(date +%s%N)
    reply=$(gdbus call --session --timeout=40 --dest org.gram.Gram --object-path "$control_path" \
        --method org.gram.Gram.Fix 2>"$scratch/fix-error") || fail "$kind: the daemon request did not complete."
    elapsed=$(( ($(date +%s%N) - started) / 1000000 ))
    sleep 1
    after=$(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true)
    [[ $reply == *'Text changed'* ]] || fail "$kind: unexpected reply for a late paragraph break."
    (( ${after:-0} - ${before:-0} == 1 )) ||
        fail "$kind: expected one edit before the late paragraph break, saw $(( ${after:-0} - ${before:-0} ))."
    (( elapsed < 4000 )) || fail "$kind: Fix took $elapsed ms to give up on a late paragraph break."
    pass "$kind: Fix gave up after one edit when a paragraph break was selected ($elapsed ms)."
}

# Emoji, a ZWJ sequence, a skin-tone modifier and a flag are each more than one UTF-16
# unit and some are several characters. Corrections after them must still apply, and
# a typo after an emoji in one paragraph must not stop Corrections in another.
check_emoji() {
    local kind=$1
    local before='I love it 😂😂😂 teh 👩‍💻 dog 🇩🇪 and recieve it'
    local after='I love it 😂😂😂 the 👩‍💻 dog 🇩🇪 and receive it'
    launch_page "$kind" emoji
    wait_for_title "T:$before"
    fix
    rg -q '2 fixed' "$scratch/reply" || fail "$kind: unexpected emoji Fix reply."
    wait_for_title "T:$after"
    gram_undo "$kind: emoji" 2
    wait_for_title "T:$before"
    pass "$kind: Fix and gram undo worked after emoji, a ZWJ sequence and a flag."
}

check_emoji_blocks() {
    local kind=$1
    local before='T:I love it 😀 teh end 👋🏽 and recieve it.|teh dog and recieve it.'
    local after='T:I love it 😀 the end 👋🏽 and receive it.|The dog and receive it.'
    launch_page "$kind" emojiblocks
    wait_for_title "$before"
    fix
    rg -q '4 fixed' "$scratch/reply" || fail "$kind: unexpected emoji paragraphs Fix reply."
    wait_for_title "$after"
    gram_undo "$kind: emoji paragraphs" 4
    wait_for_title "$before"
    pass "$kind: Fix and gram undo worked across paragraphs when one has emoji."
}

check_emoji_selection() {
    local kind=$1 direction=$2
    local before='T:I love it 😀 teh dog and recieve it'
    local after='T:I love it 😀 the dog and recieve it'
    launch_page "$kind" "emoji-selection:$direction"
    wait_for_title "$before"
    fix
    rg -q '1 fixed' "$scratch/reply" || fail "$kind: expected one Fix inside the $direction selection."
    wait_for_title "$after"
    gram_undo "$kind: $direction emoji selection" 1
    wait_for_title "$before"
    pass "$kind: Fix and gram undo respected the $direction selection after an emoji."
}

check_unreadable_selection() {
    local kind=$1 status=0 commits
    local before='T:😀😀😀 teh dog and recieve it'
    launch_page "$kind" emoji-selection:unreadable
    wait_for_title "$before"
    commits=$(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true)
    "$gram" trigger fix >"$scratch/reply" 2>&1 || status=$?
    ((status != 0)) && rg -q 'Text changed' "$scratch/reply" ||
        fail "$kind: unexpected reply for an unreadable user selection."
    [[ $(window_title) == "$before" ]] ||
        fail "$kind: Fix changed the field with an unreadable selection."
    [[ $(rg -c 'member=GuardedCommit' "$scratch/addon-bus" || true) == "$commits" ]] ||
        fail "$kind: Fix sent an edit with an unreadable selection."
    pass "$kind: Fix refused an unreadable user selection without sending an edit."
}

check_compose() {
    local kind=$1 mode=$2 suffix='' position=caret
    local before='T:I can recieve it.||I will recieve it.'
    local after='T:I can receive it.||I will receive it.'
    if [[ $mode == signature ]]; then suffix='|||Best, Team'; position=selected; fi
    launch_page "$kind" "compose:$mode"
    wait_for_title "$before$suffix|$position"
    fix
    wait_for_title "$after$suffix|caret"
    gram_undo "$kind: compose body" 2
    wait_for_title "$before$suffix|caret"
    pass "$kind: compose $mode kept the blank line and caret through Fix and Undo."
}

check_empty_middle_paragraph() {
    local kind=$1 direction=$2
    local before='T:I can recieve it.||teh dog and recieve it.'
    local after='T:I can receive it.||The dog and recieve it.'
    launch_page "$kind" "emptyblocks:$direction"
    wait_for_title "$before"
    fix
    rg -q '2 fixed' "$scratch/reply" ||
        fail "$kind: expected two Corrections across the empty paragraph."
    wait_for_title "$after"
    gram_undo "$kind: $direction selection across an empty paragraph" 2
    wait_for_title "$before"
    pass "$kind: Fix and gram undo respected the $direction selection across an empty paragraph."
}

# The caret sits in the first paragraph, so gram's undo moves its selection from one
# paragraph to the next for every Correction it takes back.
check_three() {
    local kind=$1 round
    local before='T:I will recieve the first one.|I will recieve the second one.|I will recieve the third one.|caret=1'
    local after='T:I will receive the first one.|I will receive the second one.|I will receive the third one.|caret=1'
    launch_page "$kind" three
    # The partial undo was a race, seen in 1 of 8 runs. Every round has to start with the
    # caret in the first paragraph, which the title shows.
    for round in {1..8}; do
        wait_for_title "$before"
        fix
        rg -q '3 fixed' "$scratch/reply" || fail "$kind: unexpected three-paragraph Fix reply in round $round."
        wait_for_title "$after"
        gram_undo "$kind: three paragraphs, round $round" 3
        wait_for_title "$before"
    done
    pass "$kind: gram undo restored all three paragraphs with the caret in the first, $round times."
}

check_lines() {
    local kind=$1 round=$2
    local rest='|lines=300|rest=true' reply partial_before partial_after
    local before="T:I will recieve it.|I can recieve one and recieve two.$rest"
    local after="T:I will receive it.|I can receive one and receive two.$rest"
    launch_page "$kind" lines
    wait_for_title "$before"
    partial_before=$(rg -c '^surface: .*Only part of this field was checked' "$scratch/gram.log" || true)
    # A Fix here can take longer than the CLI's five-second wait, so ask the daemon.
    mark_undo
    # On a busy machine the Correction engine can miss gram's 30 s limit. gram has then edited
    # nothing, and this case is about the undo, so ask again a few times.
    for _ in {1..5}; do
        reply=$(gdbus call --session --timeout="$hang_guard" --dest org.gram.Gram --object-path "$control_path" \
            --method org.gram.Gram.Fix 2>"$scratch/fix-error") || fail "$kind: the 300-line daemon request did not complete."
        [[ $reply == *'Correction timed out'* ]] || break
        [[ $(window_title) == "$before" ]] || fail "$kind: a Fix that timed out changed the field."
        echo "note: $kind: the Correction engine timed out; asking again."
    done
    [[ $reply == *'3 fixed'* ]] || fail "$kind: unexpected 300-paragraph Fix reply in round $round."
    wait_for_title "$after"
    partial_after=$(rg -c '^surface: .*Only part of this field was checked' "$scratch/gram.log" || true)
    (( ${partial_after:-0} > ${partial_before:-0} )) || fail "$kind: missing partial-field cue in round $round."
    gram_undo "$kind: 300 paragraphs, round $round" 3
    # gram's word is not enough: the field has to show it too.
    wait_for_title "$before"
    pass "$kind: gram undo restored every Correction in a 300-paragraph field in round $round."
}

check_bigdom() {
    local kind=$1
    launch_page "$kind" bigdom
    wait_for_title "T:$original"
    fix
    rg -q '2 fixed' "$scratch/reply" || fail "$kind: unexpected bigdom Fix reply."
    wait_for_title "T:$fixed"
    pass "$kind: Fix found and corrected the composer in a 2,500+ node DOM via AT-SPI Collection."
}

check_long() {
    local kind=$1
    launch_page "$kind" long
    local before
    before=$(rg -c 'Only part of this field was checked' "$scratch/gram.log" || true)
    # A debug build can take longer than the CLI's five-second wait on this passage.
    # Ask the same daemon method and give it time to reach its own Correction deadline.
    local reply
    reply=$(gdbus call --session --timeout=40 --dest org.gram.Gram --object-path "$control_path" \
        --method org.gram.Gram.Fix 2>"$scratch/fix-error") || fail "$kind: long-field daemon request did not complete."
    [[ $reply == "(true,"* ]] || fail "$kind: the long-field daemon request was refused."
    # The typo at the caret is fixed; the typo at the far end is not, and the field is
    # otherwise untouched ("teh" -> "the" keeps the length).
    wait_for_title 'near=the dog*|far= and recieve it|len=7022'
    local after
    after=$(rg -c 'Only part of this field was checked' "$scratch/gram.log" || true)
    (( ${after:-0} > ${before:-0} )) || fail "$kind: the capsule did not say only part of the field was checked."
    pass "$kind: a field over the cap was corrected near the caret only, and the capsule said so."
}

run_kind() {
    check_new_paragraph "$1"
    check_short "$1"
    check_deletion "$1"
    check_rich "$1"
    check_linked "$1"
    check_preview "$1"
    check_preview "$1" preview:break
    check_blocks "$1" caret
    check_blocks "$1" across
    check_list_paragraph "$1" listcaret
    check_list_paragraph "$1" listselection
    check_break "$1" break
    check_break "$1" listbreak
    check_late_break "$1"
    check_emoji "$1"
    check_emoji_blocks "$1"
    check_emoji_selection "$1" forward
    check_emoji_selection "$1" reverse
    check_unreadable_selection "$1"
    check_empty_middle_paragraph "$1" forward
    check_empty_middle_paragraph "$1" reverse
    check_compose "$1" caret
    check_compose "$1" signature
    check_three "$1"
    check_lines "$1" 1
    if [[ $1 == chromium ]]; then
        check_lines "$1" 2
        check_lines "$1" 3
    fi
    check_bigdom "$1"
    check_long "$1"
    stop_app
}

# Checklist 3.2: T3 Code's composer is Lexical. Lexical redraws the field from its own
# copy of the text, so gram's edits and its undo must go through Lexical's input handling.
check_lexical() {
    local kind=$1
    local s1='teh dog and recieve it' s2='teh cat and recieve it'
    local f1='The dog and receive it' f2='The cat and receive it'
    launch_page "$kind" lexical
    type_text "$s1"
    keys -M shift -k Return -m shift
    type_text "$s2"
    wait_for_title "T:$s1|$s2"
    # Ask the daemon, not the CLI: gram waits for Lexical to show each edit, which can take
    # longer than the CLI's five-second wait.
    local reply started elapsed
    mark_undo
    started=$(date +%s%N)
    reply=$(gdbus call --session --timeout="$hang_guard" --dest org.gram.Gram --object-path "$control_path" \
        --method org.gram.Gram.Fix 2>"$scratch/fix-error") || fail "$kind: the Lexical Fix request did not complete."
    elapsed=$(( ($(date +%s%N) - started) / 1000000 ))
    [[ $reply == *'4 fixed'* ]] || fail "$kind: unexpected Lexical Fix reply after $elapsed ms."
    wait_for_title "T:$f1|$f2"
    pass "$kind: Fix corrected both Lexical paragraphs and kept the break ($elapsed ms)."
    gram_undo "$kind: Lexical" 4
    wait_for_title "T:$s1|$s2"
    pass "$kind: one Ctrl+Z restored both Lexical paragraphs."
    stop_app
}

# Checklist 2.4: a plain textarea on a white page. The page copies its length and the
# arrival time of the latest keys into its title; typing-feel.py reads them back.
check_typing() {
    cat >"$scratch/typing.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>T:0:0::E</title>
<style>body{margin:0;padding:24px;background:#fff;color:#000;font:16px/1.5 sans-serif}
textarea{width:640px;height:320px;font:inherit}</style>
<textarea id="f" aria-label="typing field"></textarea>
<script>
  const field = document.getElementById('f');
  const times = [];
  let timer = 0;
  field.addEventListener('input', () => {
    times.push(Date.now());
    if (times.length > 16) times.shift();
    clearTimeout(timer);
    // A window title can be cut short, so keep it small and end it with a marker.
    timer = setTimeout(() => {
      document.title = `T:${field.value.length}:${times[0]}:${times.map((t) => t - times[0]).join(',')}:E`;
    }, 120);
  });
  field.focus();
</script>
HTML
    launch_page chromium typing
    python3 -I "$(dirname -- "$(realpath -- "${BASH_SOURCE[0]}")")/qa/typing-feel.py" \
        "$XDG_CONFIG_HOME/gram/config.toml" "$scratch/gram.log" "$XDG_STATE_HOME/gram/gram.log" ||
        fail 'Typing feel with Always-on is outside its limits (see above).'
    stop_app
}

case $suite in
    cold)
        if [[ -n $electron ]]; then check_short electron; else check_short chromium; fi
        ;;
    lexical)
        check_lexical chromium
        ;;
    position)
        launch_page chromium compose:unsafe
        "$(dirname -- "$gram")/examples/write_check" commit-unsafe ||
            fail 'compose: unsafe second line did not stop the whole Rewrite.'
        if rg -q 'member=GuardedCommit' "$scratch/addon-bus"; then
            fail 'compose: sent an edit before checking the styled second line.'
        fi
        pass 'compose: unsafe second line stopped Rewrite before any commit.'
        launch_page chromium short
        type_text "$original"
        wait_for_title "T:$original"
        "$(dirname -- "$gram")/examples/write_check" commit-position || fail 'textarea position check failed.'
        pass 'textarea: stale caret refused, fresh correction and undo applied.'
        launch_page chromium emoji
        "$(dirname -- "$gram")/examples/write_check" commit-position || fail 'contenteditable position check failed.'
        pass 'contenteditable: stale caret refused, fresh correction and undo applied.'
        launch_page chromium compose:single
        "$(dirname -- "$gram")/examples/write_check" commit-single ||
            fail 'compose: Rewrite inserted a break in a single line.'
        pass 'compose: Rewrite refused a new break before writing.'
        launch_page chromium plain
        "$(dirname -- "$gram")/examples/write_check" commit-textarea ||
            fail 'textarea: Rewrite could not change a blank line.'
        pass 'textarea: Rewrite changed a blank line and Undo restored it.'
        for mode in caret all signature; do
            launch_page chromium "compose:$mode"
            "$(dirname -- "$gram")/examples/write_check" commit-compose ||
                fail "compose $mode: Rewrite or Undo changed the layout."
            pass "compose $mode: Rewrite and Undo kept the blank line and surrounding text."
        done
        ;;
    typing)
        check_typing
        ;;
    all)
        run_kind chromium
        run_kind app
        if [[ -n $electron ]]; then
            run_kind electron
        else
            echo 'skipped: Electron (set GRAM_CHECK_ELECTRON=<electron binary> to run it).'
        fi
        ;;
esac
echo 'PASS'
