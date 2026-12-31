"""Run only on a separately authorized, disposable gramqa console."""
from contextlib import contextmanager
import fcntl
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


def trusted(command, env, running):
    result = subprocess.run([*command, "doctor"], env=env, capture_output=True, timeout=10)
    if (result.returncode or (running and b"gram is not running" in result.stdout)
            or "Accessibility: ✓" not in result.stdout.decode().splitlines()):
        raise Blocked("Gram doctor could not confirm Accessibility and setup readiness.")


def first_run(command, env, helper, data, report):
    trusted(command, env, False)
    marker = data / "welcome-shown"
    with child(command, env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
               stderr=subprocess.DEVNULL) as app:
        deadline = time.monotonic() + 25
        while app.poll() is None and time.monotonic() < deadline:
            if marker.is_file():
                check = subprocess.run([*helper, "welcome", str(app.pid)], env=env,
                                       timeout=5, capture_output=True)
                if check.returncode == 2:
                    raise Blocked("Lost console or fixture permission during Setup.")
                if check.returncode == 0:
                    report.event("setup", welcome_marker=True, focused_app_window=True)
                    return True
            time.sleep(0.25)
    report.record("setup", "fail", "First launch did not create the Welcome marker and focus a window.")
    return False


class Driver:
    def __init__(self, editor, app, data, trace, report):
        self.editor, self.app = editor, app
        self.data, self.trace, self.report = data, trace, report
        self.log = data.parents[1] / "Logs/gram/gram.log"
        self.window = None
        self.case = "focus"
        self.flow = None

    def begin(self, case):
        self.case = case

    def state(self, **request):
        if self.app.poll() is not None or self.editor.poll() is not None:
            raise Blocked("Owned process exited.")
        self.editor.stdin.write(json.dumps(request).encode() + b"\n")
        self.editor.stdin.flush()
        if not select.select([self.editor.stdout], [], [], 5)[0]:
            raise Blocked("AppKit did not acquire or confirm focus.")
        reply = json.loads(self.editor.stdout.readline())
        if "blocked" in reply:
            raise Blocked(reply["blocked"])
        if (reply["pid"] != self.editor.pid or not reply["focused"] or reply["window"] <= 0
                or self.window not in (None, reply["window"])):
            raise Blocked("AppKit window identity or focus changed.")
        self.window = reply["window"]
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
        self.state(key=action)
        start = time.monotonic()
        deadline = start + 36
        settle = None
        while True:
            time.sleep(0.1)
            actual = self.state()
            labels = re.findall(r"^surface: (.+)$", read(self.trace)[surface_start:], re.M)
            matches = [label for label in labels if re.fullmatch(pattern, label)]
            now = time.monotonic()
            if matches and settle is None:
                # The first Review card can precede later sentences. Wait out
                # CORRECTION_DEADLINE (30 s) inside the 60 s Review lease.
                # Other cards can precede capture. The helper also checks the tap.
                settle = now + (31 if action == "review" else 0.3)
                deadline = settle
            if actual["leak"] or now >= deadline:
                break
        log = read(self.log)[log_start:]
        triggers = re.findall(r"trigger flow=(\w+) result=started", log)
        writes = re.findall(r"replace flow=(\w+) count=(\d+) result=(\w+)", log)
        self.report.event(self.case, key=action, labels=labels, actual=actual, tone=self.tone(),
                          triggers=triggers, writes=writes, elapsed_ms=round((now - start) * 1000))
        if actual["leak"]:
            self.report.record("focus", "fail", "A shortcut or captured key reached the editor.")
            raise Failure("A shortcut or captured key reached the editor.")
        expect(matches, "No expected Gram response to " + action + ".")
        label = matches[-1]
        expect(labels[-1] == label, "Gram left the expected state before the next key.")
        shortcut = action in ("fix", "review", "rewrite")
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
        elif action == "fix" and label != "Nothing to fix":
            expect(writes, "Fix reported changes without a confirmed write.")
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
                report.record("setup", "review", "Welcome marker and window observed. Check sharing, layout, "
                              "model choice, Practice and readiness manually.")
            with child([*helper, "editor", str(app.pid)], env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                       stderr=subprocess.DEVNULL) as editor:
                driver = Driver(editor, app, data, trace, report)
                try:
                    run_cases(driver, report)
                except Blocked as error:
                    if "focus" in str(error).lower() and driver.window is not None:
                        report.record("focus", "fail", str(error))
                    raise
