"""Read the same evidence on initial collection and on every later report."""
import hashlib
import json
from pathlib import Path

EDITORS = {"linux": ("chromium", "electron", "gecko"), "macos": ("appkit",)}
APPS = "slack gmail-chrome gmail-zen discord signal whatsapp t3".split()
ACTIONS = "fix repeat selection review rewrite undo focus append clean meaning".split()
STATUSES = ("pass", "fail", "blocked", "review", "skip")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def unique_object(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def read_json(path):
    require(not path.is_symlink() and path.is_file() and path.stat().st_nlink == 1,
            f"missing or unsafe {path.name}")
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)


def strings(obj, names):
    require(isinstance(obj, dict) and all(
        isinstance(obj.get(k), str) and obj[k].strip() for k in names.split()
    ), f"expected nonempty strings for {names}")


def evidence_file(root, name, since):
    require(isinstance(name, str) and name and "\\" not in name
            and not {"", ".", ".."}.intersection(name.split("/"))
            and name.casefold() != "results.json", "invalid evidence path")
    path = root
    for part in Path(name).parts:
        path /= part
        require(not path.is_symlink(), "unsafe evidence link")
    require(path.is_file(), "missing evidence")
    info = path.stat()
    require(info.st_nlink == 1 and info.st_size > 0,
            "empty or unsafe evidence")
    require(info.st_mtime_ns >= since, "stale evidence")
    return digest(path)


def inspect(root, identity, since, manual=False):
    """Return observed rows and a fingerprint that binds them to their files."""
    require(not root.is_symlink(), "unsafe attempt directory")
    path = root / "results.json"
    result = read_json(path)
    require(path.stat().st_mtime_ns >= since, "stale results.json")
    strings(result, "version platform model sha256")
    require(type(result.get("schema")) is int and result["schema"] == 1, "invalid schema")
    # The runner binds the Linux add-on in run.json. Drivers identify the executable.
    require(all(result[k] == identity[k] for k in ("platform", "model", "sha256")),
            "wrong candidate, model or platform")
    cases = result.get("cases")
    require(isinstance(cases, list) and cases, "missing cases")
    seen = set()
    hashes = {}
    for row in cases:
        strings(row, "editor id status kind input detail")
        key = (row["editor"], row["id"])
        require(key not in seen, "duplicate editor and case")
        seen.add(key)
        require(row["status"] in STATUSES and row["kind"] in ("app", "fixture", "simulation")
                and row["input"] in ("shortcut", "cli", "other"), "invalid case values")
        if manual:
            require(row["editor"] in APPS and row["kind"] == "app", "expected a named app")
        files = row.get("evidence")
        require(isinstance(files, list) and (files or row["status"] != "pass"),
                "missing evidence list or pass without evidence")
        for name in files:
            require(isinstance(name, str), "invalid evidence path")
            if name not in hashes:
                hashes[name] = evidence_file(root, name, since)
    hashes["results.json"] = digest(path)
    fingerprint = hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()
    return result, fingerprint


def missing(editors, rows):
    gaps = {}
    for editor in editors:
        absent = [action for action in ACTIONS if (editor, action) not in rows]
        if absent:
            gaps[editor] = absent
    return gaps


def assess(result, manual):
    """Only real shortcuts cover writing. Setup also uses the Settings controls."""
    passed = set()
    for row in result["cases"]:
        key = row["editor"], row["id"]
        if row["status"] != "pass" or row["kind"] == "simulation":
            continue
        if key == ("setup", "setup") and row["input"] != "cli":
            passed.add(key)
        elif row["input"] == "shortcut" and row["kind"] == ("app" if manual else "fixture"):
            passed.add(key)
    gaps = {}
    if not manual:
        gaps = missing(EDITORS[result["platform"]], passed)
        if ("setup", "setup") not in passed:
            gaps["setup"] = ["setup"]
    return gaps, passed
