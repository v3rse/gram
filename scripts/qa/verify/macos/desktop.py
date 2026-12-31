"""Run only on a separately authorized, disposable gramqa console."""
from contextlib import contextmanager
import fcntl
from itertools import groupby
import json
import os
from pathlib import Path
import pwd
import re
import select
import stat
import subprocess
import time

from model import Blocked
from scenarios import Failure, run_cases, expect

FLAG = "--macos-isolated-session"


class FocusLost(Blocked):
    """The editor lost focus or changed identity after acquisition."""


def console():
    uid = os.getuid()
    if (uid == 0 or uid != os.geteuid() or pwd.getpwuid(uid).pw_name != "gramqa"
            or os.stat("/dev/console").st_uid != uid):
        raise Blocked("Requires the dedicated gramqa test console.")


@contextmanager
def lock():
    console()
    fd = os.open(f"/tmp/gram-desktop-{os.getuid()}.lock",
                 os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise Blocked("Unsafe desktop lock.")
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Blocked("Test console is already in use.")
        yield
    finally:
        os.close(fd)


@contextmanager
def child(args, env, **streams):
    with subprocess.Popen(args, env=env, **streams) as proc:
        try:
            yield proc
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise Blocked("Owned child did not exit promptly.")


def read(path):
    return path.read_text(encoding="utf-8", errors="replace") if path.exists() else ""


def fix_problem(labels, pattern, log, changed):
    # Moving the caret can redraw the previous result. A new Fix emits
    # busy before reading the passage, even when it finds nothing to fix.
    if "busy" not in labels:
        return "No busy state for this Fix."
    # Starting Undo capture can redraw the same result.
    states = [label for label, _ in groupby(labels[labels.index("busy"):])]
    if len(states) != 2 or not re.fullmatch(pattern, states[-1]):
        return "Expected one complete Fix result after busy."

    events = re.findall(r"\b(?:trigger|replace) flow=.*", log)
    if not events or events[0] != "trigger flow=fix result=started":
        return "Missing or unexpected Fix trigger."
    # The model can write each sentence separately.
    total = 0
    for event in events[1:]:
        write = re.fullmatch(r"replace flow=fix count=([1-9]\d*) result=ok", event)
        if not write:
            return "Unexpected trigger or incomplete Fix write."
        total += int(write[1])
    if states[-1] == "Nothing to fix":
        if total or changed:
            return "Clean Fix changed the field or logged a write."
    elif not changed or not total or states[-1] != f"{total} fixed":
        return "Fix count, confirmed writes and field change do not agree."
    return None


def trusted(command, env, running):
    result = subprocess.run([*command, "doctor"], env=env, capture_output=True, timeout=10)
    if (result.returncode or (running and b"gram is not running" in result.stdout)
            or "Accessibility: ✓" not in result.stdout.decode().splitlines()):
        raise Blocked("Gram doctor could not confirm Accessibility and setup readiness.")


def first_run(command, env, helper, data, report):
    trusted(command, env, False)
    marker = data / "welcome-shown"
    observed = False
    focus = "not-checked"
    with child(command, env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
               stderr=subprocess.DEVNULL) as app:
        deadline = time.monotonic() + 25
        print("If Gram's Welcome window appears inactive, click its title bar once within 25 seconds.",
              flush=True)
        try:
            while time.monotonic() < deadline:
                observed = observed or marker.is_file()
                if app.poll() is not None:
                    break
                if observed:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        break
                    focus = "unconfirmed"
                    check = subprocess.run([*helper, "welcome", str(app.pid)], env=env,
                                           timeout=min(5, remaining), capture_output=True)
                    if check.returncode == 2:
                        raise Blocked("Could not confirm the session, permissions or Gram process ownership.")
                    if check.returncode == 0:
                        if time.monotonic() <= deadline:
                            focus = "confirmed"
                        break
                    if check.returncode != 1:
                        raise Blocked("Welcome focus probe failed.")
                time.sleep(max(0, min(0.25, deadline - time.monotonic())))
        except subprocess.TimeoutExpired:
            raise Blocked("Welcome focus probe timed out.") from None
        finally:
            # Sample before child() stops the app, even if a guard refused the probe.
            exited = app.poll() is not None
            report.event("setup", action="welcome", marker_observed=observed,
                         window_focus=focus, app_exited=exited)

    if focus == "confirmed" and not exited:
        return True
    reason = "Gram exited during first launch." if exited else "First launch timed out after 25 seconds."
    marker_detail = "Welcome marker observed." if observed else "Welcome marker not observed."
    focus_detail = "not checked" if focus == "not-checked" else focus
    report.record("setup", "fail", f"{reason} {marker_detail} Gram window focus {focus_detail}.")
    return False


class Driver:
    def __init__(self, editor, app, data, trace, report):
        self.editor, self.app = editor, app
        self.data, self.trace, self.report = data, trace, report
        self.log = data.parents[1] / "Logs/gram/gram.log"
        self.pending = b""
        self.window = None
        self.case = "focus"
        self.flow = None

    def begin(self, case):
        self.case = case

    def receive(self, seconds, timeout):
        # Both startup messages can arrive in one read. A partial line must
        # never turn the bounded wait into a blocking readline().
        deadline = time.monotonic() + seconds
        while b"\n" not in self.pending:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([self.editor.stdout], [], [], remaining)[0]:
                raise Blocked(timeout)
            chunk = self.editor.stdout.read1(4096)
            if not chunk:
                raise Blocked("AppKit editor exited before completing its reply.")
            self.pending += chunk
        line, self.pending = self.pending.split(b"\n", 1)
        try:
            reply = json.loads(line)
        except ValueError:
            raise Blocked("Invalid AppKit reply.")
        if not isinstance(reply, dict):
            raise Blocked("Invalid AppKit reply.")
        if reply.get("blocked") == "Fixture focus lost.":
            raise FocusLost(reply["blocked"])
        if "blocked" in reply:
            raise Blocked(reply["blocked"])
        if self.app.poll() is not None:
            raise Blocked("Private Gram daemon exited.")
        if (type(reply.get("pid")) is not int or reply["pid"] != self.editor.pid
                or type(reply.get("window")) is not int
                or reply["window"] <= 0):
            if self.window is not None:
                raise FocusLost("AppKit window identity changed.")
            raise Blocked("Invalid AppKit window identity.")
        return reply

    def start(self):
        ready = self.receive(20, "AppKit window was not ready within 20 seconds.")
        if ready.keys() != {"pid", "window", "ready"} or ready["ready"] is not True:
            raise Blocked("Expected AppKit window readiness.")
        self.report.event("focus", action="window-ready", window=ready["window"])
        focused = self.receive(60, "AppKit did not acquire initial focus within 60 seconds.")
        if (focused.keys() != {"pid", "window", "focused"} or focused["focused"] is not True
                or focused["window"] != ready["window"]):
            raise Blocked("Could not confirm initial focus on the same AppKit window.")
        self.window = focused["window"]
        self.report.event("focus", action="initial-focus", window=self.window)

    def run(self):
        self.start()
        try:
            run_cases(self, self.report)
        except FocusLost as error:
            self.report.record("focus", "fail", str(error))
            raise

    def state(self, **request):
        if self.window is None:
            raise Blocked("AppKit initial focus is unconfirmed.")
        if self.app.poll() is not None:
            raise Blocked("Private Gram daemon exited.")
        # On exit, drain the helper's final guard failure before reporting EOF.
        sent = False
        if self.editor.poll() is None and not self.pending:
            try:
                self.editor.stdin.write(json.dumps(request).encode() + b"\n")
                self.editor.stdin.flush()
                sent = True
            except BrokenPipeError:
                pass
        reply = self.receive(5, "AppKit response timed out after 5 seconds.")
        if self.editor.poll() is not None:
            raise Blocked("AppKit editor exited.")
        if not sent:
            raise Blocked("Unexpected AppKit reply without a request.")
        if reply.get("focused") is not True or reply["window"] != self.window:
            raise FocusLost("AppKit window identity or focus changed.")
        return reply

    def seed(self, text, start=None, length=0):
        start = len(text) if start is None else start  # All fixture characters use one UTF-16 unit.
        actual = self.state(seed=text, start=start, length=length)
        self.report.event(self.case, action="seed", actual=actual)
        if (actual["text"], actual["start"], actual["length"]) != (text, start, length):
            raise Blocked("Could not establish the requested AppKit text and selection.")

    def append(self, text):
        before = self.state()
        actual = self.state(append=text)
        self.report.event(self.case, action="append", before=before, actual=actual)
        if actual["text"] != before["text"] + text:
            raise Blocked("AppKit did not append the paragraph.")

    def tone(self):
        return read(self.data / "last-tone").strip() or None

    def wait_idle(self):
        # Wait out the full Undo lease even if the previous notice was short.
        time.sleep(8)
        self.state()

    def press(self, action, pattern):
        before = self.state()
        self.report.event(self.case, action=action, before=before, tone=self.tone())
        surface_start = len(read(self.trace))
        log_start = len(read(self.log))
        actual = self.state(key=action)
        start = time.monotonic()
        deadline = start + 36
        settle = None
        settled_text = None
        while True:
            if not actual["leak"]:
                time.sleep(0.1)
                actual = self.state()
            labels = re.findall(r"^surface: (.+)$", read(self.trace)[surface_start:], re.M)
            if action == "fix":
                log = read(self.log)[log_start:]
                problem = fix_problem(labels, pattern, log, actual["text"] != before["text"])
                now = time.monotonic()
                if problem:
                    settle = None
                elif settle is None or actual["text"] != settled_text:
                    settled_text = actual["text"]
                    settle = now + 0.3
                if settle is not None and settle <= now <= deadline:
                    break
                if actual["leak"] or now >= deadline:
                    problem = problem or "Fix did not settle within 36 seconds."
                    break
                continue

            matches = [label for label in labels if re.fullmatch(pattern, label)]
            now = time.monotonic()
            if matches and settle is None:
                # The first Review card can precede later sentences. Wait out
                # CORRECTION_DEADLINE (30 s) inside the 60 s Review lease.
                # Other cards can precede capture. The helper also checks the tap.
                settle = now + (31 if action == "review" else 0.3)
                deadline = settle
            if actual["leak"] or now >= deadline:
                log = read(self.log)[log_start:]
                break
        triggers = re.findall(r"trigger flow=(\w+) result=started", log)
        writes = re.findall(r"replace flow=(\w+) count=(\d+) result=(\w+)", log)
        self.report.event(self.case, key=action, labels=labels, actual=actual, tone=self.tone(),
                          triggers=triggers, writes=writes, elapsed_ms=round((now - start) * 1000))
        if actual["leak"]:
            problem = "A shortcut or captured key reached the editor."
            self.report.record("focus", "fail", problem)
            if action != "fix":
                raise Failure(problem)
        if action == "fix":
            if problem:
                # Failure alone would let run_cases seed the next document
                # while this shortcut could still write to it.
                self.report.record(self.case, "fail", problem)
                raise Blocked(problem)
            self.flow = action
            return labels[-1], actual["text"]
        expect(matches, "No expected Gram response to " + action + ".")
        label = matches[-1]
        expect(labels[-1] == label, "Gram left the expected state before the next key.")
        shortcut = action in ("review", "rewrite")
        expect(triggers == ([action] if shortcut else []), "Missing or unexpected Gram trigger.")
        if shortcut:
            self.flow = action
        expect(all(flow == self.flow and status == "ok" for flow, _, status in writes),
               "Unexpected or incomplete editor write.")
        if action in ("rewrite", "tab"):
            expect("Rewrite waiting" in labels, "No new preview request before Rewrite ready.")
            expect(before["length"] and all(before[k] == actual[k] for k in ("start", "length", "text")),
                   "The preview changed the draft or selection before Enter.")
        if action == "enter":
            expect(len(writes) == 1 and writes[0][1] == "1", "Expected one accepted edit.")
        elif action == "undo":
            expect(len(writes) == 1, "No single confirmed Undo batch.")
        else:
            expect(not writes, "Unexpected write during " + action + ".")
        return label, actual["text"]


def compile_editor(output, env=None):
    subprocess.run(["/usr/bin/clang", "-fobjc-arc", "-fblocks", "-framework", "Cocoa",
                    "-framework", "Carbon", "-framework", "ApplicationServices",
                    Path(__file__).with_name("editor.m"), "-o", output],
                   check=True, env=env, timeout=60, capture_output=env is not None)


def verify(command, env, data, report):
    home = Path(env["HOME"])
    helper = [home / "editor", FLAG]
    with lock():
        compile_editor(helper[0], env)
        result = subprocess.run([*helper, "preflight"], env=env, capture_output=True, timeout=5)
        if result.returncode:
            if result.stdout:
                raise Blocked(json.loads(result.stdout)["blocked"])
            raise Blocked("Isolated session, Accessibility or posting permission unavailable.")
        welcome = first_run(command, env, helper, data, report)
        config = home / ".config/gram/config.toml"
        config.parent.mkdir(parents=True, exist_ok=True)
        tier = report.meta["model"]
        config.write_text('[general]\nsounds = false\nupdate_check = false\n[telemetry]\nenabled = false\n'
                          f'[rewrite]\nlocal_model = "{tier}"\n')
        env.update(GRAM_TRACE_SURFACES="1", GRAM_LOG="info")
        trace = home / "surfaces"
        with trace.open("wb") as stream, child([*command, "daemon"], env, stdin=subprocess.DEVNULL,
                                              stdout=subprocess.DEVNULL, stderr=stream) as app:
            deadline = time.monotonic() + 20
            while not (data / "run/control.sock").is_socket():
                if app.poll() is not None or time.monotonic() > deadline:
                    raise Blocked("No private daemon socket.")
                time.sleep(0.1)
            trusted(command, env, True)
            if welcome:
                report.record("setup", "review", "Observed the Welcome marker and a focused Gram window. "
                              "Check sharing, layout, model choice, Practice and readiness manually.")
            with child([*helper, "editor", str(app.pid)], env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                       stderr=subprocess.DEVNULL) as editor:
                Driver(editor, app, data, trace, report).run()
