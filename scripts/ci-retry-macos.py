#!/usr/bin/env python3
"""Retry the original macOS job once after a confirmed runner shortage."""

import json
import os
from pathlib import Path
import re
import subprocess
from urllib.parse import urlencode

REPOSITORY = "v3rse/gram"
WORKFLOW_PATH = ".github/workflows/ci.yml"
RUN_FIELDS = (
    "id", "workflow_id", "check_suite_id", "head_sha", "head_branch",
    "event", "run_attempt", "status", "conclusion", "path", "name", "created_at",
)
CAPACITY_ANNOTATIONS = {
    ("failure", "The job was not acquired by Runner of type hosted even after multiple attempts"),
    ("notice", "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."),
}


def api(path, method="GET"):
    response = subprocess.run(
        ["gh", "api", "--hostname", "github.com", "--method", method,
         "-H", "X-GitHub-Api-Version: 2022-11-28", f"repos/{REPOSITORY}/{path}"],
        check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=30,
    )
    return json.loads(response.stdout) if method == "GET" else None


def current_pr(get, run, repository_id):
    links = run["pull_requests"]
    # Fork runs can lack a PR association. Do not guess from the branch name.
    if len(links) != 1 or type(links[0]["number"]) is not int:
        return False
    version = links[0]
    current = get(f"pulls/{version['number']}")
    head_repository_id = run["head_repository"]["id"]
    return (
        current["state"] == "open"
        and current["id"] == version["id"]
        and all(
            pr["head"]["sha"] == run["head_sha"]
            and pr["head"]["ref"] == run["head_branch"]
            and pr["head"]["repo"]["id"] == head_repository_id
            and pr["base"]["ref"] == "main"
            and pr["base"]["repo"]["id"] == repository_id
            for pr in (version, current)
        )
    )


def capacity_job(get, run):
    jobs = get(f"actions/runs/{run['id']}/attempts/1/jobs?per_page=100")
    expected = {
        "hygiene": "success",
        "changes": "success",
        "checks": "success",
        "macos": "cancelled",
        "release-bundle": "success" if run["event"] == "push" else "skipped",
    }
    if jobs["total_count"] != len(expected) or len(jobs["jobs"]) != len(expected):
        return None
    if any(job["status"] != "completed" for job in jobs["jobs"]):
        return None
    if {job["name"]: job["conclusion"] for job in jobs["jobs"]} != expected:
        return None

    job = next(job for job in jobs["jobs"] if job["name"] == "macos")
    job_id = job["id"]
    if (
        type(job_id) is not int or job_id <= 0
        or job["run_id"] != run["id"] or job["run_attempt"] != 1
        or job["head_sha"] != run["head_sha"] or job["labels"] != ["macos-15"]
        # GitHub can set started_at even when no runner took the job.
        or job["runner_id"] != 0 or job["runner_name"] != "" or job["steps"] != []
    ):
        return None

    check = get(f"check-runs/{job_id}")
    if (
        check["id"] != job_id or check["app"]["slug"] != "github-actions"
        or check["check_suite"]["id"] != run["check_suite_id"]
        or check["head_sha"] != run["head_sha"] or check["name"] != "macos"
        or check["status"] != "completed" or check["conclusion"] != "cancelled"
        or check["output"]["annotations_count"] != len(CAPACITY_ANNOTATIONS)
    ):
        return None

    annotations = get(f"check-runs/{job_id}/annotations?per_page=100")
    messages = {(item["annotation_level"], item["message"]) for item in annotations}
    if len(annotations) == len(CAPACITY_ANNOTATIONS) and messages == CAPACITY_ANNOTATIONS:
        return job_id
    return None


def eligible_job(get, event):
    repository_id = event["repository"]["id"]
    trigger = event["workflow_run"]
    run_id = trigger["id"]
    if (
        event["action"] != "completed" or event["repository"]["full_name"] != REPOSITORY
        or event["repository"]["default_branch"] != "main"
        or type(run_id) is not int or run_id <= 0
        or trigger["path"] != WORKFLOW_PATH
        or trigger["event"] not in ("pull_request", "push")
        # CI reports failure when runner acquisition alone cancels a job.
        # A cancelled workflow can reflect a user or an obsolete run.
        or trigger["status"] != "completed" or trigger["conclusion"] != "failure"
        or trigger["run_attempt"] != 1
        or not re.fullmatch(r"[a-f0-9]{40}", trigger["head_sha"])
    ):
        return None

    workflow = get(f"actions/workflows/{WORKFLOW_PATH.rsplit('/', 1)[1]}")
    if workflow["id"] != trigger["workflow_id"] or workflow["path"] != WORKFLOW_PATH:
        return None
    workflow_id = workflow["id"]
    run_path = f"actions/runs/{run_id}"
    run = get(run_path)
    if (
        any(run[field] != trigger[field] for field in RUN_FIELDS)
        or run["repository"]["id"] != repository_id
        or run["head_repository"]["id"] != trigger["head_repository"]["id"]
    ):
        return None

    job_id = capacity_job(get, run)
    if job_id is None:
        return None

    if run["event"] == "pull_request":
        if not current_pr(get, run, repository_id):
            return None
    elif (
        run["head_branch"] != "main" or run["head_repository"]["id"] != repository_id
        or get("branches/main")["commit"]["sha"] != run["head_sha"]
    ):
        return None

    # A newer run can exist for the same head, for example after reopening a PR.
    query = urlencode({
        "event": run["event"], "branch": run["head_branch"],
        "created": f">={run['created_at']}", "per_page": 1,
    })
    recent = get(f"actions/workflows/{workflow_id}/runs?{query}")
    if recent["total_count"] != 1 or [item["id"] for item in recent["workflow_runs"]] != [run_id]:
        return None

    # Recheck the attempt immediately before the POST. A duplicate delivery or
    # a manual rerun can advance it while the earlier checks are in progress.
    current = get(run_path)
    return job_id if all(current[field] == run[field] for field in RUN_FIELDS) else None


def retry(event, request=api):
    try:
        job = eligible_job(request, event)
    except (KeyError, TypeError, ValueError, subprocess.SubprocessError):
        print("Skipping macOS retry because GitHub metadata was unavailable or ambiguous.")
        return
    if job is None:
        print("Skipping macOS retry because the run did not meet the retry conditions.")
        return

    request(f"actions/jobs/{job}/rerun", "POST")
    print(f"Requested one retry for macOS job {job}.")


if __name__ == "__main__":
    retry(json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text()))
