"""Orchestrate independent driver attempts and recheck saved evidence."""
import argparse
import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

from .protocol import APPS, EDITORS, assess, digest, inspect, missing, read_json, require

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
INVALID = (OSError, ValueError, RecursionError, RuntimeError)


def private_path(path):
    require(not path.is_symlink(), "unsafe evidence directory")
    path = path.resolve()
    require(not path.is_relative_to(REPO) and
            not any((p / ".git").exists() for p in (path, *path.parents)),
            "keep evidence outside the checkout")
    return path


def candidate(args):
    build = args.build
    if args.platform == "linux":
        binary = build / "release/gram"
    else:
        require(build.suffix == ".app", "expected a candidate .app")
        binary = build / "Contents/MacOS/gram"
    require(binary.is_file() and binary.stat().st_size, "missing candidate executable")
    identity = dict(platform=args.platform, model=args.model, sha256=digest(binary))
    built = binary.stat().st_mtime_ns
    if args.platform == "linux":
        addon = build / "addon"
        identity["addon"] = {}
        for name in ("libgramaddon.so", "gram.conf"):
            file = addon / name
            require(file.is_file() and file.resolve() == file and file.stat().st_size,
                    f"missing or redirected candidate {name}")
            identity["addon"][name] = digest(file)
            built = max(built, file.stat().st_mtime_ns)
        config = (addon / "gram.conf").read_text(encoding="utf-8").splitlines()
        libraries = [line for line in config if line.startswith("Library=")]
        require(libraries == [f"Library={addon}/libgramaddon"],
                "candidate gram.conf must point to its own add-on")
    return identity, built


def helpers(directory, platform):
    for path in directory.iterdir():
        if directory == HERE and path.name in EDITORS and path.name != platform:
            continue
        if path.name in ("__pycache__", ".pytest_cache", ".ruff_cache", ".mypy_cache"):
            continue
        if path.suffix in (".pyc", ".pyo"):
            continue
        require(not path.is_symlink(), "linked verification helper")
        if path.is_dir():
            yield from helpers(path, platform)
        else:
            require(path.is_file(), "invalid verification helper")
            yield path


def revision(platform):
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=REPO, text=True).strip()
    # Include uncommitted helpers and fixtures. Renames can change what a driver runs.
    files = [REPO / "scripts/gram-qa", *helpers(HERE, platform)]
    if platform == "linux":
        files.append(REPO / "scripts/lib/private-session.sh")
    sources = {p.relative_to(REPO).as_posix(): digest(p) for p in files}
    fingerprint = hashlib.sha256(json.dumps(sources, sort_keys=True).encode()).hexdigest()
    return dict(commit=head, sources=fingerprint)


def collect(args, identity, head):
    root = private_path(args.output)
    root.mkdir(mode=0o700, parents=True, exist_ok=False)
    driver = HERE / args.platform / "run.py"
    attempts = []
    for index in range(1, args.repeat + 1):
        out = root / str(index)
        out.mkdir()
        record = {"start_ns": out.stat().st_mtime_ns, "exit": None, "fingerprint": None}
        attempts.append(record)
        try:
            require(driver.is_file(), "missing platform driver")
            command = [sys.executable, "-B", driver, "--output", out, "--build", args.build,
                       "--model", args.model]
            if args.platform == "macos":
                require(args.macos_isolated_session,
                        "use --macos-isolated-session only on a dedicated test desktop")
                command.append("--macos-isolated-session")
            with (root / f"{index}.log").open("xb") as log:
                if args.platform == "macos":
                    print("If Welcome appears inactive, click its title bar once. "
                          "The 25 seconds start when Gram opens.", flush=True)
                record["exit"] = subprocess.run(
                    command, stdout=log, stderr=subprocess.STDOUT
                ).returncode
            _, record["fingerprint"] = inspect(out, identity, record["start_ns"])
        except INVALID as exc:
            record["error"] = str(exc)
    manifest = dict(schema=1, harness=head, candidate=identity,
                    repeat=args.repeat, attempts=attempts)
    with (root / "run.json").open("x", encoding="utf-8") as file:
        json.dump(manifest, file, indent=2)
    return root


class Report:
    def __init__(self, identity, head):
        self.identity = identity
        self.head = head
        self.failed = self.incomplete = False
        self.versions = set()
        self.apps = set()
        print("Harness revision", head["commit"], "sources", head["sources"])
        print("Candidate", identity["platform"], identity["model"], identity["sha256"])
        for name, sha256 in identity.get("addon", {}).items():
            print("Candidate", name, sha256)

    def block(self, reason):
        self.incomplete = True
        print("BLOCKED", reason)

    def attempt(self, out, since, record=None):
        manual = record is None
        result, fingerprint = inspect(out, self.identity, since, manual)
        if not manual:
            require(record.get("fingerprint") == fingerprint, "results or evidence changed")
        self.versions.add(result["version"])
        print("Reported version", ascii(result["version"]))
        for row in result["cases"]:
            if row["status"] == "fail":
                self.failed = True
            if row["status"] != "pass" or row["kind"] == "simulation":
                self.incomplete = True
            print(" ", row["status"], ascii(row["editor"]), ascii(row["id"]),
                  row["kind"], row["input"], ascii(row["evidence"]))
        gaps, passed = assess(result, manual)
        if gaps:
            self.block(f"missing fixture coverage {gaps}")
        if manual:
            self.apps.update(passed)

    def run(self, root):
        data = read_json(root / "run.json")
        require(isinstance(data, dict) and type(data.get("schema")) is int
                and data["schema"] == 1, "invalid run schema")
        require(data.get("candidate") == self.identity, "candidate or model mismatch")
        require(data.get("harness") == self.head, "stale harness revision")
        attempts = data.get("attempts")
        require(isinstance(attempts, list) and attempts and type(data.get("repeat")) is int
                and len(attempts) == data["repeat"], "missing attempts")
        require({p.name for p in root.iterdir() if p.name.isdigit()}
                == {str(i + 1) for i in range(len(attempts))}, "unexpected attempt set")
        for index, record in enumerate(attempts, 1):
            print("Attempt", index)
            try:
                require(isinstance(record, dict) and type(record.get("start_ns")) is int
                        and record["start_ns"] > 0, "invalid attempt")
                code = record.get("exit")
                if type(code) is int and code == 1:
                    self.failed = True
                elif type(code) is not int or code != 0:
                    self.block(f"driver exit {code!r}")
                if "error" in record:
                    self.block(ascii(record["error"]))
                self.attempt(root / str(index), record["start_ns"], record)
            except INVALID as exc:
                self.block(exc)

    def finish(self, strict):
        if len(self.versions) != 1:
            self.block("missing or inconsistent version")
        gaps = missing(APPS, self.apps)
        for editor, actions in gaps.items():
            print("Missing signed-in app evidence", editor, ", ".join(actions))
        print("Pending physical checks: displays and scaling, tray or menu bar, real login,"
              " permissions and shortcut rebinding. A person decides release readiness.")
        if self.failed:
            print("FAIL")
            return 1
        if self.incomplete or (strict and gaps):
            print("INCOMPLETE")
            return 2
        print("Recorded checks complete" if strict else "Fixture checks complete")
        return 0


def main():
    parser = argparse.ArgumentParser(prog="gram-qa", allow_abbrev=False)
    commands = parser.add_subparsers(dest="command", required=True)
    verify = commands.add_parser("verify", allow_abbrev=False, help="collect private fixture attempts")
    verify.add_argument("--output", type=Path, required=True, help="new directory outside Git")
    verify.add_argument("--repeat", type=int, default=1)
    verify.add_argument("--macos-isolated-session", action="store_true",
                        help="allow desktop input on a dedicated, authorized Mac test session")
    report = commands.add_parser("report", allow_abbrev=False, help="recheck all attempts and named app evidence")
    report.add_argument("runs", type=Path, nargs="+")
    report.add_argument("--manual", type=Path, action="append", default=[], metavar="DIR")
    for command in (verify, report):
        command.add_argument("--platform", required=True, choices=EDITORS)
        command.add_argument("--model", required=True, choices=("balanced", "fast"))
        command.add_argument("--build", required=True, type=Path)
    args = parser.parse_args()
    if args.command == "verify" and args.macos_isolated_session and args.platform != "macos":
        parser.error("--macos-isolated-session requires --platform macos")
    os.umask(0o077)
    try:
        args.build = args.build.resolve()
        identity, built = candidate(args)
        head = revision(args.platform)
        summary = Report(identity, head)
        strict = args.command == "report"
        if not strict:
            require(args.repeat > 0, "repeat must be positive")
            args.runs = [collect(args, identity, head)]
            args.manual = []
        for manual, roots in ((False, args.runs), (True, args.manual)):
            for root in roots:
                print("Manual evidence" if manual else "Fixture evidence", root)
                try:
                    if manual:
                        summary.attempt(private_path(root), built)
                    else:
                        summary.run(private_path(root))
                except INVALID as exc:
                    summary.block(exc)
        if candidate(args)[0] != identity:
            summary.block("candidate changed during verification")
        if revision(args.platform) != head:
            summary.block("harness changed during verification")
        return summary.finish(strict)
    except (*INVALID, subprocess.CalledProcessError) as exc:
        print("BLOCKED", exc)
        return 2
