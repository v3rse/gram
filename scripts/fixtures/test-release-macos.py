"""Exercise the release gates with local files and no GitHub credentials."""

from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path
from runpy import run_path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

root = Path(__file__).resolve().parents[2]
release = run_path(str(root / "scripts/release-macos.py"))
sha = "a" * 40
version = "1.2.3"
dmg = "gram-1.2.3-arm64.dmg"
dispatch = dict(GITHUB_REPOSITORY="v3rse/gram", GITHUB_SHA=sha, GITHUB_REF="refs/heads/main",
                GITHUB_EVENT_NAME="workflow_dispatch", SOURCE_SHA=sha, VERSION=version, DRAFT_ID="81",
                GITHUB_RUN_ID="100", GITHUB_RUN_ATTEMPT="2")
push = dict(dispatch, GITHUB_REF="refs/tags/v1.2.3", GITHUB_EVENT_NAME="push",
            SOURCE_SHA="", VERSION="", DRAFT_ID="")
draft = dict(id=81, draft=True, prerelease=True, published_at=None, target_commitish="main",
             name="Gram 1.2.3 beta for Linux and macOS", tag_name="untagged-abc123", assets=[])


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        (self.directory / dmg).write_bytes(b"tested")
        self.current = deepcopy(draft)
        self.candidates = [self.current]
        self.posts = {}

    def request(self, path, file=None):
        if file:
            self.assertEqual(path, f"releases/81/assets?name={file.name}")
            data = file.read_bytes()
            self.posts[file.name] = data
            asset = dict(name=file.name, state="uploaded", size=len(data),
                         digest="sha256:" + hashlib.sha256(data).hexdigest())
            self.current["assets"].append(asset)
            return asset
        if path == "releases?per_page=100&page=1":
            return deepcopy(self.candidates)
        self.assertEqual(path, "releases/81")
        return deepcopy(self.current)

    def test_only_canonical_main_or_matching_tag(self):
        check = release["source"]
        for env in (dispatch, push):
            self.assertEqual(check(env, sha, sha), version)
        for env in (dict(dispatch, GITHUB_REPOSITORY="fork/gram"), dict(dispatch, DRAFT_ID="0"),
                    dict(dispatch, DRAFT_ID="1/2"), dict(dispatch, VERSION="1.2.3\n"),
                    dict(dispatch, SOURCE_SHA="b" * 40), dict(dispatch, GITHUB_REF="refs/heads/other"),
                    dict(push, GITHUB_EVENT_NAME="pull_request"), dict(push, GITHUB_REF="refs/tags/v1/x")):
            with self.subTest(env=env), self.assertRaises(SystemExit):
                check(env, sha, sha)
        for env in (dispatch, push):
            with self.assertRaises(SystemExit):
                check(env, sha, "b" * 40)
            with self.assertRaises(SystemExit):
                check(env, "b" * 40, sha)

    def upload(self, env=dispatch, request=None):
        release["upload"](env, version, self.directory, request or self.request)

    def test_tag_outside_main_stops_before_upload(self):
        def git(command, **kwargs):
            self.assertNotIn("GH_TOKEN", os.environ)
            if command[1] == "merge-base":
                self.assertEqual(command[2:], ["--is-ancestor", sha, "FETCH_HEAD"])
                raise subprocess.CalledProcessError(1, command)

        with patch.dict(os.environ, dict(push, GH_TOKEN="fixture"), clear=True), \
                patch("subprocess.check_output", return_value=f"{sha}\n{sha}\n"), \
                patch("subprocess.run", side_effect=git), patch("sys.argv", ["release", "upload"]):
            with self.assertRaises(subprocess.CalledProcessError):
                release["main"]()

    def test_signed_app_needs_notices_and_excludes_legacy_assets(self):
        app = self.directory / "gram.app"
        resources = app / "Contents/Resources"
        resources.mkdir(parents=True)
        for name in ("LICENSE", "NOTICE"):
            (resources / name).write_bytes((root / name).read_bytes())
        release["check_app"](app)
        for name in ("proofbird", "model.per-tensor.onnx", "libonnxruntime.1.32.0.dylib"):
            (resources / name).touch()
            with self.assertRaisesRegex(SystemExit, "legacy asset"):
                release["check_app"](app)
            (resources / name).unlink()
        (resources / "NOTICE").write_text("wrong")
        with self.assertRaisesRegex(SystemExit, "NOTICE"):
            release["check_app"](app)

    def test_empty_image_stops_before_upload(self):
        (self.directory / dmg).write_bytes(b"")
        with self.assertRaises(SystemExit):
            self.upload()
        self.assertFalse(self.posts)

    def test_dispatch_retains_exact_bytes_and_provenance(self):
        self.current["assets"].append(dict(name="SHA256SUMS"))
        self.upload()
        self.assertEqual(list(self.posts), [dmg + ".sha256", dmg + ".provenance.json", dmg])
        self.assertEqual(self.posts[dmg], b"tested")
        digest = hashlib.sha256(b"tested").hexdigest()
        self.assertEqual(self.posts[dmg + ".sha256"], f"{digest}  {dmg}\n".encode())
        proof = json.loads(self.posts[dmg + ".provenance.json"])
        self.assertEqual((proof["sha"], proof["sha256"], proof["run_attempt"]), (sha, digest, "2"))

    def test_tag_matches_exactly_one_draft(self):
        self.current["tag_name"] = "v1.2.3"
        self.candidates.append(dict(draft, id=82, name="Gram 1.2.30 beta for Linux and macOS"))
        self.upload(push)
        self.assertEqual(self.posts[dmg], b"tested")

    def test_reject_missing_ambiguous_or_wrong_release(self):
        for candidates in ([], [draft, dict(draft, id=82)]):
            self.candidates = candidates
            with self.assertRaises(SystemExit):
                self.upload(push)
        for change in (dict(id=82), dict(draft=False), dict(prerelease=False), dict(published_at="today"),
                       dict(target_commitish="other"), dict(name=draft["name"] + " extra"),
                       dict(tag_name="v1.2.30"), dict(tag_name="untagged-"),
                       *(dict(assets=[dict(name=dmg + suffix)]) for suffix in ("", ".sha256", ".provenance.json"))):
            self.current = dict(draft, **change)
            with self.subTest(change=change), self.assertRaises(SystemExit):
                self.upload()
        self.assertFalse(self.posts)

    def test_stop_after_publication(self):
        def request(path, file=None):
            response = self.request(path, file)
            if file:
                self.current["draft"] = False
            return response

        with self.assertRaises(SystemExit):
            self.upload(request=request)
        self.assertEqual(list(self.posts), [dmg + ".sha256"])

    def test_stop_after_bad_digest(self):
        def request(path, file=None):
            response = self.request(path, file)
            if file:
                response["digest"] = "sha256:wrong"
            return response

        with self.assertRaises(SystemExit):
            self.upload(request=request)
        self.assertEqual(list(self.posts), [dmg + ".sha256"])


if __name__ == "__main__":
    unittest.main()
