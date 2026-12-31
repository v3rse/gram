"""Run local-only Linux shortcut checks. Never attach to a running desktop."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
CASES = "fix repeat selection review rewrite undo focus append clean meaning".split()
MODELS = {
    "balanced": ("models/f6d5376be1ed/Qwen3.5-2B-Q4_K_M.gguf",
                 "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223"),
    "fast": ("models/6ab461498e20/Qwen3.5-0.8B-Q4_K_M.gguf",
             "bd258782e35f7f458f8aced1adc053e6e92e89bc735ba3be89d38a06121dc517"),
}


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def fixture(env, tier):
    source = Path(os.environ.get("GRAM_ACCEPTANCE_REWRITE_DIR", ""))
    model, sha = MODELS[tier]
    if not source.is_absolute() or digest(source / model) != sha:
        raise ValueError(f"Set GRAM_ACCEPTANCE_REWRITE_DIR to a trusted fixture with the pinned {tier} model.")
    runtime = source / "runtime/llama-b12867-vulkan"
    if runtime.is_symlink() or not (runtime / ".gram-runtime.json").is_file():
        raise ValueError("Missing runtime manifest or linked runtime directory.")
    for path in runtime.rglob("*"):
        if path.is_symlink() and (path.readlink().is_absolute() or not path.resolve().is_relative_to(runtime.resolve())):
            raise ValueError("The runtime contains a link outside the fixture.")
    env.update(GRAM_ACCEPTANCE_REWRITE_DIR=str(source), MODEL_FILE=model, MODEL_SHA=sha)


def session(editor, build, out, tier, env):
    directory = out / editor
    if editor == "setup":
        directory /= env["SCALE"]
    directory.mkdir(parents=True)
    with (directory / "session.log").open("w") as log:
        process = subprocess.run([
            "unshare", "--map-current-user", "--net", "--keep-caps",
            "bash", "-ec", 'ip link set lo up; exec bash "$@"', "verify",
            HERE / "session.sh", build, directory, editor, tier,
        ], env=env, stdout=log, stderr=subprocess.STDOUT)
    records = directory / "cases.jsonl"
    if records.exists():
        for line in records.read_text().splitlines():
            row = json.loads(line)
            yield {key: row[key] for key in ("id", "status", "detail")}
    if process.returncode:
        raise ValueError(f"Private session exited {process.returncode}. See {directory.relative_to(out)}/session.log.")


def attempt(editor, build, out, tier, env, error):
    """Preserve completed rows if the worker exits between actions."""
    rows = {}
    expected = ["setup"] if editor == "setup" else CASES
    reason = error or "No result recorded."
    if not error:
        try:
            for row in session(editor, build, out, tier, env):
                rows[row["id"]] = row
        except (OSError, ValueError) as exc:
            reason = str(exc)
            if set(expected) == rows.keys():
                last = rows["setup" if editor == "setup" else "focus"]
                if last["status"] != "fail":
                    last.update(status="blocked", detail=reason)
    for case in expected:
        row = rows.get(case, dict(id=case, status="blocked", detail=reason))
        method = "shortcut" if editor != "setup" and case in rows else "other"
        yield dict(**row, editor=editor, kind="fixture", input=method)


def setup(build, out, tier, env, error):
    scales = {}
    for scale in ("1", "1.25"):
        scales[scale], = attempt("setup", build, out, tier, dict(env, SCALE=scale), error)
    priority = ["pass", "review", "blocked", "fail"]
    worst = max(scales.values(), key=lambda row: priority.index(row["status"]))
    details = [scale + "× " + row["detail"] for scale, row in scales.items()]
    return dict(worst, detail=". ".join(details))


def evidence(out, row):
    prefixes = {
        "meaning": ("fix-", "rewrite-"),
        "repeat": ("fix-", "repeat-"),
        "undo": ("undo-", "review-", "rewrite-"),
        "focus": ("",),
    }.get(row["id"], (row["id"] + "-",))
    return sorted(str(p.relative_to(out)) for p in (out / row["editor"]).rglob("*")
                  if p.is_file() and p.stat().st_size and
                  (p.suffix != ".png" or p.name.startswith(prefixes)))


def report(args):
    build = args.build.resolve()
    out = args.output.resolve()
    gram = build / "release/gram"
    env = dict(PATH="/usr/bin:/bin", LANG="C.UTF-8",
               XDG_RUNTIME_DIR=os.environ.get("XDG_RUNTIME_DIR", ""),
               GRAM_CHECK_ELECTRON=os.environ.get("GRAM_CHECK_ELECTRON", "electron"))
    data = dict(schema=1, platform="linux", version="", sha256="", model=args.model, cases=[])
    error = None
    try:
        data["sha256"] = digest(gram)
        with tempfile.TemporaryDirectory() as home:
            private = dict(PATH=env["PATH"], HOME=home, XDG_RUNTIME_DIR=home,
                           DBUS_SESSION_BUS_ADDRESS=f"unix:path={home}/nobus")
            data["version"] = subprocess.check_output([gram, "version"], env=private, text=True).strip()
            if subprocess.check_output([gram, "build-info"], env=private, text=True).strip() != "local-only":
                raise ValueError("This check requires the local-only tester.")
        addon = build / "addon/libgramaddon"
        config = (build / "addon/gram.conf").read_text().splitlines()
        libraries = [line for line in config if line.startswith("Library=")]
        if not addon.with_suffix(".so").is_file() or libraries != [f"Library={addon}"]:
            raise ValueError("Build the matching add-on in the candidate target.")
        fixture(env, args.model)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        error = str(exc)

    def save():
        temporary = out / "pending.json"
        temporary.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        temporary.replace(out / "results.json")

    # A terminated session must not make the remaining checks disappear.
    editors = ("setup", "chromium", "electron", "gecko")
    pending = {}
    for editor in editors:
        for case in (["setup"] if editor == "setup" else CASES):
            row = dict(id=case, editor=editor, kind="fixture", input="other", status="blocked",
                       detail="Attempt incomplete. See the session log.", evidence=[])
            pending[editor, case] = row
            data["cases"].append(row)
    save()
    for editor in editors:
        if editor == "setup":
            rows = [setup(build, out, args.model, env, error)]
        else:
            rows = attempt(editor, build, out, args.model, env, error)
        for row in rows:
            pending[editor, row["id"]].update(row, evidence=evidence(out, row))
        save()
    states = {c["status"] for c in data["cases"]}
    return 1 if "fail" in states else 0 if states == {"pass"} else 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--model", required=True, choices=MODELS)
    args = parser.parse_args()
    os.umask(0o077)
    args.output.mkdir(parents=True, exist_ok=True)
    if args.output.is_symlink() or any(args.output.iterdir()) or args.output.stat().st_uid != os.getuid():
        parser.error("Choose a fresh empty output directory that you own.")
    args.output.chmod(0o700)
    print(f"Linux evidence in {args.output.resolve()}", flush=True)
    return report(args)


if __name__ == "__main__":
    sys.exit(main())
