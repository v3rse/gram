"""Verify a trusted local-only Mac tester. The default has no desktop access."""
import argparse
import json
import os
from pathlib import Path
import platform
import plistlib
import signal
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

import desktop
import model
from model import Blocked
from scenarios import CASES, PASSAGE

ROOT = Path(__file__).resolve().parents[4]
OFFLINE = ["/usr/bin/sandbox-exec", "-p",
           '(version 1) (allow default) (deny network-bind (local ip "*:*")) '
           '(deny network-outbound (remote ip "*:*"))']


def save(path, data):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


class Report:
    def __init__(self, output, tier):
        self.output = output
        self.meta = dict(schema=1, platform="macos", version="", sha256="", model=tier)
        self.rows = {}
        self.reason = "Prerequisite incomplete or attempt interrupted."
        self.event("setup", action="preflight")
        self.flush()

    def event(self, case, **fields):
        with (self.output / "events.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps(dict(case=case, **fields), ensure_ascii=False) + "\n")

    def record(self, case, status, detail, evidence=None):
        self.rows[case] = dict(status=status, detail=detail)
        self.event(case, status=status, detail=detail, source=evidence or case)
        self.flush()

    def passed(self, case):
        return self.rows.get(case, {}).get("status") == "pass"

    def flush(self):
        cases = []
        for case in CASES:
            setup = case == "setup"
            result = self.rows.get(case, dict(status="blocked", detail=self.reason))
            cases.append(dict(id=case, editor="setup" if setup else "appkit",
                              kind="app" if setup else "fixture",
                              input="other" if setup else "shortcut",
                              evidence=["events.jsonl"], **result))
        save(self.output / "results.json", dict(**self.meta, cases=cases))
        statuses = {row["status"] for row in cases}
        return 1 if "fail" in statuses else 0 if statuses == {"pass"} else 2


def check_build(build, report, env):
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise Blocked("Requires Apple Silicon macOS.")
    if int(platform.mac_ver()[0].split(".")[0]) < 14:
        raise Blocked("Requires macOS 14 or newer.")
    binary = build / "Contents/MacOS/gram"
    if (build.suffix != ".app" or not binary.is_file() or binary.resolve() != binary
            or not os.access(binary, os.X_OK)):
        raise Blocked("Missing or redirected Gram app executable.")
    info = plistlib.loads((build / "Contents/Info.plist").read_bytes())
    report.meta.update(sha256=model.digest(binary), version=info.get("CFBundleShortVersionString", ""))
    if info.get("CFBundleIdentifier") != "io.github.v3rse.gram" or info.get("CFBundleExecutable") != "gram":
        raise Blocked("Unexpected bundle identity.")
    signature = subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", build],
                               capture_output=True, timeout=30, env=env)
    if signature.returncode:
        raise Blocked("App signature verification failed.")
    command = [*OFFLINE, binary]
    for arg, expected in (("target", "aarch64-apple-darwin"), ("build-info", "local-only"),
                          ("version", report.meta["version"])):
        actual = subprocess.check_output([*command, arg], env=env, timeout=10,
                                         stderr=subprocess.DEVNULL, text=True).strip()
        if not actual or actual != expected:
            raise Blocked("Unexpected build " + arg + ".")
    report.event("setup", build="signed local-only arm64", **report.meta)
    report.flush()
    return command


def verify(args, report, home):
    env = dict(PATH="/usr/bin:/bin", HOME=str(home), CFFIXED_USER_HOME=str(home),
               TMPDIR=str(home), LC_ALL="en_US.UTF-8")
    command = check_build(args.build.resolve(), report, env)
    data = home / "Library/Application Support/gram"
    weights, server = model.stage(data / "rewrite", args.model)
    probe = dict(kind="raw inference only", model=args.model, version=report.meta["version"],
                 sha256=report.meta["sha256"], weights=model.MODELS[args.model][3],
                 input=PASSAGE, prompt=model.PROMPT, ready=False)
    report.event("setup", model=args.model, assets="catalog weights and runtime manifest verified")
    try:
        model.probe(command, env, weights, server, args.model, probe)
    except Exception as error:
        probe["blocked"] = str(error) if isinstance(error, Blocked) else type(error).__name__
        raise Blocked("Offline model probe incomplete. See model.json.") from error
    finally:
        save(report.output / "model.json", probe)
    if not args.macos_isolated_session:
        raise Blocked("No approved isolated macOS desktop. Raw inference only.")
    desktop.verify(command, env, data, report)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--macos-isolated-session", action="store_true")
    parser.add_argument("--model", choices=model.MODELS, required=True)
    parser.add_argument("--build", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    output = args.output
    if output.is_symlink() or output.resolve().is_relative_to(ROOT):
        parser.error("Use a fresh private directory outside the checkout.")
    output.mkdir(mode=0o700, exist_ok=True)
    if output.stat().st_uid != os.getuid() or any(output.iterdir()):
        parser.error("Output must be empty and owned by this user.")
    output.chmod(0o700)
    # Claim the empty directory before any process starts or report is replaced.
    try:
        (output / "events.jsonl").touch(mode=0o600, exist_ok=False)
    except FileExistsError:
        parser.error("Output already in use.")
    report = Report(output, args.model)
    try:
        # Keep Unix socket paths under the macOS limit.
        with tempfile.TemporaryDirectory(prefix="gqa-", dir="/tmp") as scratch:
            verify(args, report, Path(scratch))
    except (Exception, KeyboardInterrupt) as error:
        report.reason = str(error) if isinstance(error, Blocked) else "Incomplete: " + type(error).__name__
        report.event("stop", reason=report.reason)
        print(report.reason, file=sys.stderr)
    return report.flush()


if __name__ == "__main__":
    os.umask(0o077)
    signal.signal(signal.SIGTERM, signal.default_int_handler)
    sys.exit(main())
