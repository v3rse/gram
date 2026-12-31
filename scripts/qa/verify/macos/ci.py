"""Disposable macos-15 runner only. Link the helper but never start it."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

import desktop
import model
from scenarios import CASES, PASSAGE

HERE = Path(__file__).resolve().parent


def check(output, binary):
    result = json.loads((output / "results.json").read_bytes())
    probe = json.loads((output / "model.json").read_bytes())
    if (result["platform"] != "macos" or result["model"] != "fast" or not result["version"]
            or result["sha256"] != model.digest(binary) or probe["sha256"] != result["sha256"]
            or probe["version"] != result["version"] or probe["model"] != "fast"
            or probe["weights"] != model.MODELS["fast"][3]):
        raise SystemExit("Wrong Mac build or Fast model in the evidence.")
    if (probe["ready"] is not True or "blocked" in probe or probe["input"] != PASSAGE
            or len(probe["replies"]) != 2 or not all(reply.strip() for reply in probe["replies"])
            or not isinstance(probe["matches_passage"], bool)):
        raise SystemExit("The Fast probe did not complete both paragraphs.")
    rows = result["cases"]
    if (len(rows) != len(CASES) or {row["id"] for row in rows} != set(CASES)
            or any(row["status"] != "blocked" or
                   row["detail"] != "No approved isolated macOS desktop. Raw inference only."
                   for row in rows)):
        raise SystemExit("Default driver must block all desktop cases for lack of authorization.")


def main():
    app = Path(sys.argv[1]).resolve()
    subprocess.run([sys.executable, "-B", "-m", "unittest", "discover", "-s", HERE], check=True)
    with tempfile.TemporaryDirectory(prefix="gram-qa-") as directory:
        root = Path(directory)
        desktop.compile_editor(root / "editor")
        env = dict(os.environ, GRAM_ACCEPTANCE_REWRITE_DIR=str(Path(os.environ["GRAM_LOCAL_DATA"]) / "rewrite"))
        output = root / "proof"
        run = subprocess.run([sys.executable, "-B", HERE / "run.py", "--output", output,
                              "--model", "fast", "--build", app], env=env, timeout=600)
        if run.returncode != 2:
            raise SystemExit("Expected exit 2 without an authorized desktop.")
        check(output, app / "Contents/MacOS/gram")
        print("Mac helper linked. Fast inference complete. All desktop cases blocked as expected.")


if __name__ == "__main__":
    main()
