"""Private-session worker. All field observations come from the owned fixture."""
from datetime import datetime, timezone
import difflib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import base64

PASSAGE = "Teh peoples jumps evertime their workin were they are staying.\n\ni’ve been thinging about christmas allday"
FIXED = "The people jump every time they're working where they are staying.\n\nI’ve been thinking about Christmas all day."
CLEAN = "The meeting starts at noon."
TYPO = "I can recieve it."
CORRECT = "I can receive it."
REVIEW = "I can recieve it. I will recieve it. I must recieve it."
SELECTION = "Keep teh draft. " + PASSAGE + " Keep teh ending."
BATCH = "I can recieve it.\n\nI will recieve it."


class Incomplete(ValueError):
    """The prerequisite for this observation did not hold."""


def require(ok, message):
    if not ok:
        raise ValueError(message)


def wait(description, condition, seconds=5):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = condition()
        if value:
            return value
        time.sleep(0.08)
    raise ValueError("Timed out waiting for " + description)


def read(path):
    return path.read_text() if path.exists() else ""


def log(file, **data):
    with (out / file).open("a") as stream:
        print(json.dumps(dict(time=datetime.now(timezone.utc).isoformat(), **data),
                         ensure_ascii=False), file=stream)


def record(case, status, detail):
    log("cases.jsonl", id=case, status=status, detail=detail)
    print(case, status, detail, flush=True)


def owned_window():
    window = json.loads(subprocess.check_output(["hyprctl", "-j", "activewindow"], timeout=4))
    if window.get("pid") != pid:
        return None
    if editor == "setup":
        return window if window["class"] == "gram" else None
    if window["title"].startswith("gram-fixture:"):
        return window
    return None


def shot(label):
    win = owned_window()
    require(win, "Fixture lost the active window")
    x, y = win["at"]
    w, h = win["size"]
    subprocess.run(["grim", "-g", f"{x},{y} {w}x{h}", out / (label + ".png")],
                   check=True, timeout=5)


def field():
    win = owned_window()
    require(win, "Expected the private editor to own the active window")
    encoded, marker, engine = win["title"].split(":", 1)[1].partition("|")
    require(marker, "The browser truncated its report")
    sample, text, selection, focus, keys, blurs, offset = json.loads(base64.b64decode(encoded))
    return dict(sample=sample, text=text, selection=PASSAGE if selection is True else selection,
                focus=focus, keys=keys, blurs=blurs, engine=engine, dom_text_offset=offset)


def leaked(label, state):
    expected = ["Enter", "Enter", "."] if label in ("append-before", "append-after") else []
    return state["keys"] != expected


def observe(label, before=None):
    time.sleep(0.25)
    state = field()
    diff = list(difflib.unified_diff(before.split("\n"), state["text"].split("\n"),
                                     lineterm="")) if before is not None else []
    log("actions.jsonl", result=label, diff=diff, **state)
    shot(label)
    require(state["focus"] and not state["blurs"] and state["dom_text_offset"] is not None,
            "Focus or caret left the field")
    require(not leaked(label, state), "Unexpected key reached the field")
    return state


def keys(*args):
    require(owned_window(), "Refusing input outside the fixture")
    if editor != "setup":
        require(field()["focus"], "Refusing input after focus loss")
    log("actions.jsonl", wtype=args)
    # Hyprland can drop the first key on a new virtual keyboard.
    subprocess.run(["wtype", "-k", "Shift_L", "-s", "150", *args], check=True, timeout=5)


def reset(key, text, selection=""):
    keys("-k", key)
    wait(key, lambda: field()["sample"] == key)
    state = field()
    log("actions.jsonl", reset=key, **state)
    require(state["text"] == text + suffix and state["focus"], "Fixture failed to reset")
    require(state["selection"] == selection, "Unexpected initial selection")
    time.sleep(0.3)


def fix(label):
    replies = scratch / "keys.log"
    offset = len(read(replies))
    before = field()["text"]
    keys("-M", "logo", "-k", "period", "-m", "logo")
    reply = wait("Fix reply", lambda: read(replies)[offset:].strip(), 36)
    log("actions.jsonl", reply=reply)
    state = observe(label, before)
    return state["text"], reply


def applied(reply):
    return re.fullmatch(r"[1-9]\d* fixed", reply) is not None


def check_passage(after, reply, signature):
    require(applied(reply) and after in (FIXED + signature, FIXED.replace("they're", "they’re") + signature),
            f"Fix returned {reply!r}. Expected both complete paragraphs and the original boundaries")


def first_fix():
    state = observe("fix-before")
    require(state["text"] == PASSAGE + suffix and not state["selection"], "Wrong cold fixture")
    after, reply = fix("fix-first")
    check_passage(after, reply, suffix)
    return reply + ". Both paragraphs match"


def check_repeat(first_ok, first, before, after, reply):
    require(first == before == after, f"Second Fix or the wait changed the first result ({reply})")
    require(reply == "Nothing to fix" or applied(reply), f"Second Fix returned {reply!r}")
    if not first_ok:
        raise Incomplete(f"Second press preserved an incomplete first Fix ({reply})")
    require(reply == "Nothing to fix", f"Second Fix reported new edits ({reply})")
    return "Second Fix found nothing and preserved both corrected paragraphs"


def repeat(first_ok):
    first = next((row["text"] for row in observations() if row.get("result") == "fix-first"), None)
    if first is None:
        raise Incomplete("No first press to repeat")
    # During the Undo window a press can replay the previous summary.
    time.sleep(5)
    before = observe("repeat-before", first)["text"]
    after, reply = fix("repeat-second")
    return check_repeat(first_ok, first, before, after, reply)


def selection():
    reset("F2", SELECTION, PASSAGE)
    after, reply = fix("selection-after")
    require(after.startswith("Keep teh draft. ") and after.endswith(" Keep teh ending." + suffix),
            "Fix changed text outside the selection")
    check_passage(after.removeprefix("Keep teh draft. "), reply, " Keep teh ending." + suffix)
    return reply + ". Outside typos intact"


def restore(label, after, before):
    log("actions.jsonl", undo_attempt=label)
    wait("Undo cue", lambda: "Undo" in read(daemon).split("capture: held ")[-1], 2)
    offset = len(read(daemon))
    keys("-M", "ctrl", "-k", "z", "-m", "ctrl")
    wait("Undo result", lambda: field()["text"] == before + suffix or "surface:" in read(daemon)[offset:])
    state = observe(label, after)
    require(state["text"] == before + suffix and "z" not in state["keys"],
            "One captured Ctrl+Z did not restore the original")
    log("actions.jsonl", restored=label)


def undo():
    reset("F4", BATCH)
    after, reply = fix("undo-fixed")
    require(applied(reply) and after == BATCH.replace("recieve", "receive") + suffix,
            f"Batch correction prerequisite failed ({reply})")
    restore("undo-restored", after, BATCH)
    return "One Ctrl+Z restored both paragraphs"


def clean():
    reset("F5", CLEAN)
    after, reply = fix("clean-after")
    require(after == CLEAN + suffix and reply == "Nothing to fix", f"Clean control returned {reply}")
    return reply


def append():
    reset("F4", BATCH)
    prior, reply = fix("append-fixed")
    body = BATCH.replace("recieve", "receive")
    require(applied(reply) and prior == body + suffix, f"Prior correction failed ({reply})")
    keys("-M", "shift", "-k", "Return", "-k", "Return", "-m", "shift", TYPO)
    state = observe("append-before")
    require(state["text"] == body + "\n\n" + TYPO + suffix, "Appending changed the existing text or break")
    after, reply = fix("append-after")
    require(applied(reply) and after == body + "\n\n" + CORRECT + suffix,
            f"{reply}. Expected correction only in the added paragraph")
    return reply + ". Prior paragraph intact"


def card(offset, label, key=None):
    def ready():
        trace = read(daemon)[offset:]
        labels = re.findall(r"^surface: (.+)$", trace, re.M)
        if label in labels:
            return key is None or re.search(r"capture: held .*\b" + key + r"\b", trace)
        for result in labels:
            # Review publishes its first step before later sentences finish.
            # Both cards redraw the old state as captured keys change hands.
            if result.startswith("Review ") or result in ("Rewrite waiting", "Rewrite streaming", "Rewrite ready"):
                continue
            if result not in ("busy", "idle"):
                raise ValueError(f"Expected {label}, got {result}")
        return False
    wait(label, ready, 36)
    return len(read(daemon))


def review_total(trace):
    counts = [int(n) for n in re.findall(r"^surface: Review 1/(\d+)$", trace, re.M)]
    require(counts and 2 <= counts[-1] <= len(PASSAGE), "Expected several Review steps")
    require(counts == sorted(counts), "Review lost an earlier step")
    return counts[-1]


def check_last(original, actual, signature):
    expected = (original.replace("allday", "all day.") if original == PASSAGE
                else original.replace("must recieve", "must receive"))
    require(actual == expected + signature,
            "Expected only 'allday' to change to 'all day.' in the draft" if original == PASSAGE
            else "Control did not apply only the final correction")


def review_run(control):
    original = REVIEW if control else PASSAGE
    prefix = "review-control" if control else "review-passage"
    reset("F3" if control else "F8", original)
    offset = len(read(daemon))
    keys("-M", "logo", "-M", "shift", "-k", "period", "-m", "shift", "-m", "logo")
    if control:
        card(offset, "Review 1/3", "ShiftEnter")
    else:
        wait("first Review card", lambda: "surface: Review 1/" in read(daemon)[offset:], 36)
        # Later sentences extend the live count until CORRECTION_DEADLINE (30s).
        time.sleep(31)
    total = review_total(read(daemon)[offset:])
    log("actions.jsonl", review=prefix, total=total)
    for step in range(1, total + 1):
        offset = card(offset, f"Review {step}/{total}", "Enter" if step == total else "ShiftEnter")
        state = observe(f"{prefix}-{step}")
        require(state["text"] == original + suffix, "Review changed the draft before Accept")
        if step < total:
            keys("-M", "shift", "-k", "Return", "-m", "shift")
    keys("-k", "Return")
    card(offset, f"1 fixed · {total - 1} skipped")
    accepted = observe(prefix + "-accepted", state["text"])["text"]
    if accepted != state["text"]:
        restore(prefix + "-undo", accepted, original)
    check_last(original, accepted, suffix)
    return total


def review():
    results = []
    failed = False
    for control in (False, True):
        name = "control" if control else "passage"
        try:
            total = review_run(control)
            results.append(f"{name} applied only step {total} and Undo restored the draft")
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            failed = True
            results.append(f"{name} failed ({error})")
            if not owned_window():
                break
            shot(f"review-{name}-failure")
            keys("-k", "Escape")
            time.sleep(0.4)
    detail = ". ".join(results)
    require(not failed, detail)
    return detail


def rewrite():
    reset("F6", PASSAGE, PASSAGE)
    tone = scratch / "state/gram/last-tone"
    offset = len(read(daemon))
    keys("-M", "logo", "-M", "alt", "-k", "period", "-m", "alt", "-m", "logo")
    card(offset, "Rewrite ready", "Tab")
    original = observe("rewrite-concise")
    require(original["text"] == PASSAGE + suffix and original["selection"] == PASSAGE, "Changed before Tab")
    offset = len(read(daemon))
    keys("-k", "Tab")
    wait("Friendly on first Tab", lambda: read(tone).strip() == "Friendly")
    card(offset, "Rewrite ready", "Enter")
    preview = observe("rewrite-friendly")
    require(preview["text"] == PASSAGE + suffix and preview["selection"] == PASSAGE, "Changed before Enter")
    offset = len(read(daemon))
    keys("-k", "Return")
    card(offset, "Rewritten")
    state = observe("rewrite-accepted", preview["text"])
    body = state["text"].removesuffix(suffix)
    require(state["text"].endswith(suffix) and body != PASSAGE and not state["keys"]
            and body.count("\n") == 2 and "\n\n" in body, "Enter leaked or altered layout or signature")
    restore("rewrite-undo", state["text"], PASSAGE)
    return "First Tab selected Friendly. One Enter replaced the selection. Compare the preview screenshot with the field"


def observations():
    return [json.loads(line) for line in read(out / "actions.jsonl").splitlines()]


def meaning():
    changes = {row["result"]: row["text"] for row in observations()
               if "result" in row}
    for label in ("rewrite-accepted", "fix-first"):
        if label in changes:
            check_meaning(changes[label].removesuffix(suffix))
    if "fix-first" not in changes or "rewrite-accepted" not in changes:
        raise Incomplete("No accepted Fix or Rewrite to evaluate")
    return "Read rewrite-accepted against the original for added facts and changed intent"


def check_meaning(text):
    require(not re.search(r"\btrains?\b", text, re.I), "Rewrite invented a train")
    require(all(word in text.lower() for word in ("people", "jump", "work", "stay", "christmas"))
            and re.search(r"all ?day", text, re.I), "Missing a required fact or time span")


def writing():
    wait("focused field", lambda: field()["focus"])
    completed = set()
    for case, check in [
        ("fix", first_fix), ("repeat", lambda: repeat("fix" in completed)), ("selection", selection),
        ("undo", undo), ("clean", clean), ("append", append),
        ("review", review), ("rewrite", rewrite), ("meaning", meaning),
    ]:
        try:
            detail = check()
            completed.add(case)
            if case != "undo":
                record(case, "review" if case in ("meaning", "rewrite") else "pass", detail)
        except (ValueError, OSError, subprocess.SubprocessError) as error:
            record(case, "blocked" if isinstance(error, Incomplete) else "fail", str(error))
            if not owned_window():
                break
            try:
                log("actions.jsonl", failure=case, **field())
            except ValueError:
                log("actions.jsonl", failure=case, error="Could not read the field")
            shot(case + "-failure")
            if case in ("review", "rewrite"):
                keys("-k", "Escape")
                time.sleep(0.4)
    focused = [s for s in observations() if "focus" in s]
    if "undo" in completed:
        restored = {s["restored"] for s in observations() if "restored" in s}
        attempted = {s["undo_attempt"] for s in observations() if "undo_attempt" in s}
        if attempted - restored:
            record("undo", "fail", "Undo did not restore " + ", ".join(sorted(attempted - restored)))
        elif {"review-passage-undo", "review-control-undo", "rewrite-undo"} <= restored:
            record("undo", "pass", "One Ctrl+Z restored each of Fix, both Reviews and Rewrite")
        else:
            record("undo", "review", "One Ctrl+Z restored the Fix batch. Check Review and Rewrite separately")
    if not focused or not owned_window() or any(not s["focus"] or s["blurs"] or s["dom_text_offset"] is None for s in focused):
        record("focus", "fail", "Field or window lost focus")
    elif any(leaked(s["result"], s) for s in focused if "result" in s):
        record("focus", "fail", "An unexpected key reached the editor")
    elif not {"review", "rewrite"} <= completed:
        record("focus", "review", "Focus held for observed actions. Card checks incomplete")
    else:
        record("focus", "pass", "Editor kept focus through both cards without leaked keys")


def setup():
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    Atspi.init()
    listener = Atspi.EventListener.new(lambda *_: None)
    listener.register("object:state-changed:focused")

    def walk(node):
        yield node
        for index in range(node.get_child_count()):
            child = node.get_child_at_index(index)
            if child:
                yield from walk(child)

    def find(prefix, state=None):
        try:
            desktop = Atspi.get_desktop(0)
            for i in range(desktop.get_child_count()):
                app = desktop.get_child_at_index(i)
                if app and app.get_process_id() == pid:
                    for node in walk(app):
                        if (node.get_name() or "").startswith(prefix) and (
                                not state or node.get_state_set().contains(state)):
                            return node
        except GLib.Error:
            return None

    focused = Atspi.StateType.FOCUSED
    checked = Atspi.StateType.CHECKED
    wait("Welcome", lambda: find("Welcome to gram"), 15)
    button = wait("Continue", lambda: find("Continue", focused))
    time.sleep(0.5)
    shot("setup-welcome")
    footer = button.get_extents(Atspi.CoordType.WINDOW)
    for _ in range(3):
        keys("-k", "Tab")
        time.sleep(0.2)
        switch = find("Share anonymous reliability stats", focused)
        if switch:
            break
    require(switch and not switch.get_state_set().contains(checked), "Expected stats switch off")
    box = switch.get_extents(Atspi.CoordType.WINDOW)
    right = footer.x + footer.width
    log("actions.jsonl", switch_right=box.x + box.width, continue_right=right)
    shot("setup-switch")
    for _ in range(3):
        keys("-k", "Tab")
        time.sleep(0.2)
        if find("Continue", focused):
            break
    require(find("Continue", focused), "Continue lost focus")
    keys("-k", "Return")
    wait("model picker", lambda: find("Choose your model"))
    wait("default Fast", lambda: find("Fast · Qwen3.5-0.8B", checked))
    if tier == "balanced":
        keys("-k", "Down")
        wait("Balanced", lambda: find("Balanced · Qwen3.5-2B", checked))
    time.sleep(0.5)
    shot("setup-model")
    def activate(name):
        for _ in range(10):
            if find(name, focused):
                keys("-k", "Return")
                return
            keys("-k", "Tab")
            time.sleep(0.15)
        raise ValueError(f"Could not focus {name}")

    activate("Back")
    wait("return to Welcome", lambda: find("Welcome to gram"))
    activate("Continue")
    chosen = wait("model selection after Back", lambda: find(tier.title() + " ·", checked))
    require("Ready" in chosen.get_name(), "Selected model is not ready")
    shot("setup-return")
    activate("Continue")
    practice = wait("Practice field", lambda: find("Practice text", focused))
    keys("-k", "Return")
    wait("Practice correction", lambda: Atspi.Text.get_text(practice, 0, -1) == "Keep the dog running today.")
    keys("-M", "ctrl", "-k", "z", "-m", "ctrl")
    wait("Practice Undo", lambda: find("Original restored."))
    shot("setup-practice")
    activate("Continue")
    wait("Setup guide", lambda: find("Settings pages"))
    scale = json.loads(subprocess.check_output(["hyprctl", "-j", "monitors"]))[0]["scale"]
    require(scale == float(os.environ["SCALE"]), f"Unexpected scale {scale}")
    # AT-SPI rounds positions and widths separately to whole pixels.
    require(box.width > 0 and box.y + box.height <= footer.y and box.x + box.width <= right + 1,
            "Welcome switch overlaps or extends past the footer")
    record("setup", "review", f"Stats off, {tier} ready after Back, Practice completed. "
           f"Compare label and switch (edge {box.x + box.width}) to footer (edge {right})")


if __name__ == "__main__":
    scratch, out = map(Path, sys.argv[1:3])
    editor, pid, tier = sys.argv[3], int(sys.argv[4]), sys.argv[5]
    require(scratch.parent == Path("/tmp") and scratch.name.startswith("g.")
            and Path(os.environ["XDG_RUNTIME_DIR"]) == scratch / "runtime"
            and (scratch / "runtime" / os.environ["WAYLAND_DISPLAY"]).is_socket()
            and (scratch / "runtime/hypr" / os.environ["HYPRLAND_INSTANCE_SIGNATURE"]).is_dir(),
            "Private session required")
    daemon = out / "daemon.log"
    suffix = "\n\nBest, Team" if editor == "chromium" else ""
    wait("owned window", owned_window, 25)
    if editor == "setup":
        try:
            setup()
        except ValueError as error:
            record("setup", "fail", str(error))
    else:
        writing()
