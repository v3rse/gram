"""Keep the macOS and Linux bundles on the runner during model review."""

from pathlib import Path

workflow = Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml"
for number, line in enumerate(workflow.read_text().splitlines(), 1):
    if not line.lstrip().startswith("#") and "actions/upload-artifact@" in line.lower():
        raise SystemExit(f"{workflow.name}:{number}: keep routine CI bundles on the runner")
