#!/usr/bin/env python3
"""Exercise the trusted retry workflow without sending API requests."""

from contextlib import redirect_stdout
from copy import deepcopy
from io import StringIO
from pathlib import Path
from runpy import run_path
import subprocess
import unittest

retry = run_path(str(Path(__file__).resolve().parents[1] / "ci-retry-macos.py"))["retry"]


class Fixture:
    def __init__(self, push=False):
        repository = {"id": 1484670809, "full_name": "v3rse/gram", "default_branch": "main"}
        self.sha = "a" * 40
        self.branch = "main" if push else "feature/CI #1"
        self.pr = {
            "id": 456, "number": 123, "state": "open",
            "base": {"ref": "main", "repo": repository},
            "head": {"ref": self.branch, "sha": self.sha, "repo": repository},
        }
        self.run = {
            "id": 51484273994, "name": "CI", "path": ".github/workflows/ci.yml",
            "workflow_id": 441993057, "check_suite_id": 139115507778, "run_attempt": 1,
            "event": "push" if push else "pull_request",
            "status": "completed", "conclusion": "failure",
            "created_at": "2026-12-24T01:38:55Z",
            "head_sha": self.sha, "head_branch": self.branch,
            "repository": repository, "head_repository": repository,
            "pull_requests": [] if push else [deepcopy(self.pr)],
        }
        self.event = {"action": "completed", "repository": repository, "workflow_run": deepcopy(self.run)}
        self.mac = {
            # #290's job has started_at despite no runner or steps.
            "id": 159112067731, "name": "macos", "run_id": self.run["id"], "run_attempt": 1,
            "status": "completed", "conclusion": "cancelled", "labels": ["macos-15"],
            "started_at": "2026-12-24T01:54:51Z", "head_sha": self.sha,
            "runner_id": 0, "runner_name": "", "steps": [],
        }
        self.jobs = [
            {"name": name, "status": "completed", "conclusion": "success"}
            for name in ("changes", "hygiene", "checks")
        ] + [
            self.mac,
            {"name": "release-bundle", "status": "completed",
             "conclusion": "success" if push else "skipped"},
        ]
        self.annotations = [
            {"annotation_level": "failure",
             "message": "The job was not acquired by Runner of type hosted even after multiple attempts"},
            {"annotation_level": "notice",
             "message": "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."},
        ]
        self.check = {
            "id": self.mac["id"], "app": {"slug": "github-actions"},
            "check_suite": {"id": self.run["check_suite_id"]}, "head_sha": self.sha, "name": "macos",
            "status": "completed", "conclusion": "cancelled", "output": {"annotations_count": 2},
        }
        branch_query = "main" if push else "feature%2FCI+%231"
        self.run_path = f"actions/runs/{self.run['id']}"
        self.responses = {
            "actions/workflows/ci.yml": {"id": self.run["workflow_id"], "path": self.run["path"]},
            self.run_path: self.run,
            f"{self.run_path}/attempts/1/jobs?per_page=100": {"total_count": len(self.jobs), "jobs": self.jobs},
            f"check-runs/{self.mac['id']}": self.check,
            f"check-runs/{self.mac['id']}/annotations?per_page=100": self.annotations,
            "pulls/123": self.pr,
            "branches/main": {"commit": {"sha": self.sha}},
        }
        self.recent = {"total_count": 1, "workflow_runs": [{"id": self.run["id"]}]}
        latest_path = (
            f"actions/workflows/{self.run['workflow_id']}/runs?event={self.run['event']}"
            f"&branch={branch_query}&created=%3E%3D2026-12-24T01%3A38%3A55Z&per_page=1"
        )
        self.responses[latest_path] = self.recent
        self.posts = []

    def request(self, path, method="GET"):
        if method == "POST":
            self.posts.append(path)
            self.run["run_attempt"] += 1
            return None
        if path not in self.responses:
            raise AssertionError(f"Unexpected GET {path}")
        return deepcopy(self.responses[path])


class RetryTest(unittest.TestCase):
    def test_capacity_retry_once_for_current_pr_and_main(self):
        for push, fork in ((False, False), (False, True), (True, False)):
            with self.subTest(push=push, fork=fork), redirect_stdout(StringIO()):
                fixture = Fixture(push)
                if fork:
                    repo = {"id": 789}
                    fixture.run["head_repository"] = repo
                    fixture.event["workflow_run"]["head_repository"] = repo
                    fixture.run["pull_requests"][0]["head"]["repo"] = repo
                    fixture.pr["head"]["repo"] = repo
                retry(fixture.event, fixture.request)
                retry(fixture.event, fixture.request)
                self.assertEqual(fixture.posts, ["actions/jobs/159112067731/rerun"])

    def test_unsafe_or_ambiguous_runs_never_retry(self):
        cases = {
            "capacity notice alone": lambda f: f.annotations.pop(0),
            "generic notice and failure from #291": lambda f: f.annotations[0].update(
                message="Process completed with exit code 101."
            ),
            "runner assigned": lambda f: f.mac.update(runner_id=1000002572),
            "runner name present": lambda f: f.mac.update(runner_name="GitHub Actions"),
            "steps ran": lambda f: f.mac.update(steps=[{"name": "Set up job"}]),
            "real macOS failure": lambda f: f.mac.update(conclusion="failure"),
            "Linux failure": lambda f: f.jobs[2].update(conclusion="failure"),
            "classification failure": lambda f: f.jobs[0].update(conclusion="failure"),
            "manual or concurrency cancellation": lambda f: f.event["workflow_run"].update(conclusion="cancelled"),
            "second attempt": lambda f: f.event["workflow_run"].update(run_attempt=2),
            "other workflow ID": lambda f: f.event["workflow_run"].update(workflow_id=42),
            "release workflow": lambda f: f.event["workflow_run"].update(path=".github/workflows/release.yml"),
            "release event": lambda f: f.event["workflow_run"].update(event="release"),
            "unknown check source": lambda f: f.check["app"].update(slug="another-app"),
            "unknown check suite": lambda f: f.check["check_suite"].update(id=42),
            "unknown runner label": lambda f: f.mac.update(labels=["self-hosted"]),
            "unassociated fork": lambda f: f.run["pull_requests"].clear(),
            "ambiguous PR": lambda f: f.run["pull_requests"].append(deepcopy(f.pr)),
            "closed PR": lambda f: f.pr.update(state="closed"),
            "older PR head": lambda f: f.pr["head"].update(sha="b" * 40),
            "newer run for same branch": lambda f: f.recent.update(total_count=2),
            "legacy CI with separate assets job": lambda f: f.jobs.append({"name": "macos-assets"}),
        }
        for name, change in cases.items():
            with self.subTest(name=name), redirect_stdout(StringIO()):
                fixture = Fixture()
                change(fixture)
                retry(fixture.event, fixture.request)
                self.assertEqual(fixture.posts, [])

    def test_outdated_main_or_failed_linux_bundle_never_retries(self):
        main_cases = {
            "outdated main": lambda f: f.responses["branches/main"].update(commit={"sha": "b" * 40}),
            "tag push": lambda f: [run.update(head_branch="v0.2.0") for run in (f.run, f.event["workflow_run"])],
            "Linux bundle failure": lambda f: f.jobs[-1].update(conclusion="failure"),
        }
        for name, change in main_cases.items():
            with self.subTest(name=name), redirect_stdout(StringIO()):
                fixture = Fixture(push=True)
                change(fixture)
                retry(fixture.event, fixture.request)
                self.assertEqual(fixture.posts, [])

    def test_attempt_change_during_verification_or_missing_api_data(self):
        fixture = Fixture()

        def replay(path, method="GET"):
            result = fixture.request(path, method)
            if path == fixture.run_path:
                fixture.run["run_attempt"] = 2
            return result

        with redirect_stdout(StringIO()):
            retry(fixture.event, replay)
            self.assertEqual(fixture.posts, [])
            retry(fixture.event, self.api_unavailable)

    @staticmethod
    def api_unavailable(path):
        raise subprocess.CalledProcessError(1, ["gh", "api", path])


if __name__ == "__main__":
    unittest.main()
