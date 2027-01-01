"""Exercise the release gates with local files and no GitHub credentials."""

import base64
from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path
from runpy import run_path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

root = Path(__file__).resolve().parents[2]
release = run_path(str(root / "scripts/release-macos.py"))
signing = run_path(str(root / "scripts/sign-macos.py"))
sha = "a" * 40
version = "1.2.3"
dmg = "gram-1.2.3-arm64.dmg"
dispatch = dict(GITHUB_REPOSITORY="v3rse/gram", GITHUB_SHA=sha, GITHUB_REF="refs/heads/main",
                GITHUB_EVENT_NAME="workflow_dispatch", SOURCE_SHA=sha, VERSION=version, DRAFT_ID="81",
                GITHUB_RUN_ID="100", GITHUB_RUN_ATTEMPT="2")
push = dict(dispatch, GITHUB_REF="refs/tags/v1.2.3", GITHUB_EVENT_NAME="push",
            SOURCE_SHA="", VERSION="", DRAFT_ID="", GRAM_STAPLED_SHA256=hashlib.sha256(b"tested").hexdigest())
draft = dict(id=81, draft=True, prerelease=True, published_at=None, target_commitish="main",
             name="Gram 1.2.3 beta for Linux and macOS", tag_name="untagged-abc123", assets=[])
development = dict(draft, name="Gram 1.2.3 macOS development")


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        (self.directory / dmg).write_bytes(b"tested")
        self.current = deepcopy(development)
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

    def test_tag_only_release_environment_and_step_secrets(self):
        workflow = (root / ".github/workflows/release-macos.yml").read_text()
        self.assertEqual(workflow.count("environment: release"), 1)
        manual, tagged = workflow.split("  check-tag:\n")
        self.assertIn("github.ref == 'refs/heads/main'", manual)
        self.assertNotIn("secrets.", manual)
        self.assertNotIn("environment:", manual)
        self.assertIn("github.event_name == 'push'", tagged)
        self.assertIn("needs: check-tag", tagged)
        self.assertNotIn("--ad-hoc", tagged)
        self.assertNotIn("upload-artifact", workflow)
        self.assertEqual(workflow.count("secrets."), 6)
        self.assertEqual(tagged.count("secrets.APPLE_TEAM_ID"), 2)
        steps = tagged.split("      - name: ")
        for secret, command in (("MACOS_CERTIFICATE_P12_BASE64", "sign"), ("MACOS_CERTIFICATE_PASSWORD", "sign"),
                                ("APPLE_ID", "notarize"), ("APPLE_APP_SPECIFIC_PASSWORD", "notarize")):
            matches = [step for step in steps if "secrets." + secret in step]
            self.assertEqual(len(matches), 1)
            self.assertIn("sign-macos.py " + command, matches[0])
            self.assertIn("secrets.APPLE_TEAM_ID", matches[0])
        gates = ["environment: release", "--stage-release", "sign-macos.py sign", "sign-macos.py notarize",
                 "check-macos-assets.sh --release-image", "release-macos.py upload"]
        self.assertEqual([tagged.index(g) for g in gates], sorted(tagged.index(g) for g in gates))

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
        self.current.update(deepcopy(draft), tag_name="v1.2.3")
        self.candidates.append(dict(draft, id=82, name="Gram 1.2.30 beta for Linux and macOS"))
        self.upload(push)
        self.assertEqual(self.posts[dmg], b"tested")

        proof = json.loads(self.posts[dmg + ".provenance.json"])
        self.assertEqual((proof["ref"], proof["sha256"]), (push["GITHUB_REF"], push["GRAM_STAPLED_SHA256"]))

    def test_tag_requires_unchanged_stapled_bytes(self):
        self.current.update(deepcopy(draft))
        for digest in ("", "b" * 64):
            with self.assertRaises(SystemExit):
                self.upload(dict(push, GRAM_STAPLED_SHA256=digest))
        self.assertFalse(self.posts)

    def test_development_and_tag_drafts_are_disjoint(self):
        with self.assertRaises(SystemExit):
            self.upload(push)
        self.current.update(deepcopy(draft))
        with self.assertRaises(SystemExit):
            self.upload(dispatch)
        self.assertFalse(self.posts)

    def test_reject_missing_ambiguous_or_wrong_release(self):
        for candidates in ([], [draft, dict(draft, id=82)]):
            self.candidates = candidates
            with self.assertRaises(SystemExit):
                self.upload(push)
        for change in (dict(id=82), dict(draft=False), dict(prerelease=False), dict(published_at="today"),
                       dict(target_commitish="other"), dict(name=draft["name"] + " extra"),
                       dict(tag_name="v1.2.30"), dict(tag_name="untagged-"),
                       *(dict(assets=[dict(name=dmg + suffix)]) for suffix in ("", ".sha256", ".provenance.json"))):
            self.current = dict(development, **change)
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


class SigningTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.image = self.directory / dmg
        self.output = self.directory / "output"
        self.stage = self.directory / "gram-stage"
        self.stage.mkdir()
        self.calls = []
        self.status = "Accepted"
        self.fail = None
        self.details = b"Timestamp=fixture\nCodeDirectory v=20500 flags=0x10000(runtime)\n"
        self.identity = b'1) ' + b'A' * 40 + b' "Developer ID Application: synthetic"'

    def test_import_format_preserves_key_and_chain(self):
        def openssl(*args):
            return subprocess.run(["openssl", *args], check=True, capture_output=True).stdout

        # A synthetic AES-256 PKCS#12 with an extra certificate. No Apple tools.
        for name in ("leaf", "extra"):
            openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=" + name, "-keyout", self.directory / (name + ".key"),
                    "-out", self.directory / name)
        archive = openssl("pkcs12", "-export", "-inkey", self.directory / "leaf.key",
                          "-in", self.directory / "leaf", "-certfile", self.directory / "extra",
                          "-keypbe", "AES-256-CBC", "-certpbe", "AES-256-CBC", "-passout", "pass:fixture")
        path = self.directory / "import.p12"
        convert = signing["repackage"]
        with patch.dict(convert.__globals__, OPENSSL=shutil.which("openssl")):
            convert(base64.b64encode(archive).decode(), "fixture", path, "temporary")
        result = openssl("pkcs12", "-in", path, "-passin", "pass:temporary", "-passout", "pass:fixture")
        self.assertEqual(result.count(b"BEGIN CERTIFICATE"), 2)
        self.assertIn(b"BEGIN ENCRYPTED PRIVATE KEY", result)
        self.assertFalse(path.with_suffix(".pem").exists())

    def fake(self, args, **kwargs):
        self.assertTrue(kwargs["capture_output"])
        self.assertFalse(any(k.startswith(("APPLE_", "MACOS_CERTIFICATE_")) for k in os.environ))
        self.calls.append(args)
        stdout = self.identity
        if args[1] == "list-keychains":
            stdout = b'  "/fixture/keychain with spaces"\n'
        elif args[1] == "pkcs12":
            args[args.index("-out") + 1].touch()
        elif args[1] == "notarytool":
            self.assertIn("--wait", args)
            stdout = json.dumps({"status": self.status}).encode()
        elif args[1:3] == ("stapler", "staple"):
            self.image.write_bytes(b"stapled")
        return subprocess.CompletedProcess(args, int(self.fail in args), stdout, self.details)

    def invoke(self, command, *args, event=push, **override):
        env = dict(event, GRAM_EXPECTED_VERSION=version, RUNNER_TEMP=str(self.directory),
                   GITHUB_OUTPUT=str(self.output))
        if command == "sign":
            env.update(APPLE_TEAM_ID="A123456789", MACOS_CERTIFICATE_P12_BASE64="YWJj",
                       MACOS_CERTIFICATE_PASSWORD="synthetic")
        if command == "notarize":
            env.update(APPLE_TEAM_ID="A123456789", APPLE_ID="synthetic", APPLE_APP_SPECIFIC_PASSWORD="fixture")
        with patch.dict(os.environ, {**env, **override}, clear=True), patch("subprocess.run", side_effect=self.fake):
            signing["main"]([command, *args])

    def test_tag_and_required_inputs_before_any_tools(self):
        for command in ("sign", "notarize"):
            with self.assertRaises(SystemExit):
                self.invoke(command, event=dispatch)
            with self.assertRaises(SystemExit):
                self.invoke(command, APPLE_TEAM_ID="")
        with self.assertRaises(SystemExit):
            self.invoke("sign", MACOS_CERTIFICATE_PASSWORD="")
        with self.assertRaises(SystemExit):
            self.invoke("notarize", APPLE_APP_SPECIFIC_PASSWORD="")
        self.assertFalse(self.calls)

    def test_signing_order_and_cleanup_even_on_failure(self):
        for failure in ("import", "--force", "create", "--identifier", "--verify", None):
            self.fail = failure
            if failure:
                with self.assertRaises(SystemExit) as error:
                    self.invoke("sign")
                self.assertNotIn("synthetic", str(error.exception))
            else:
                self.invoke("sign")
            self.assertEqual(self.calls[-2], ("security", "list-keychains", "-d", "user", "-s",
                                               "/fixture/keychain with spaces"))
            self.assertEqual(self.calls[-1][:2], ("security", "delete-keychain"))
            self.assertFalse(self.calls[-1][-1].parent.exists())
            (self.stage / "Applications").unlink()
        signed = [args for args in self.calls if "--sign" in args][-2:]
        self.assertEqual([args[-1] for args in signed], [self.stage / "gram.app", self.image])
        self.assertIn("runtime", signed[0])
        for call in self.calls:
            if "--verify" in call:
                self.assertIn('certificate leaf[subject.OU] = "A123456789"', call[-2])
                self.assertIn("anchor apple generic", call[-2])
        for args in signed:
            self.assertIn("--timestamp", args)
            self.assertIn("--keychain", args)

    def test_missing_or_ambiguous_identity(self):
        for value in (self.identity * 2, b""):
            self.identity = value
            with self.assertRaises(SystemExit):
                self.invoke("sign")
            (self.stage / "Applications").unlink()
        self.assertFalse(any("--sign" in call for call in self.calls))

    def test_notary_and_final_checks_fail_closed(self):
        for status in ("Invalid", "In Progress", "Rejected", None):
            self.status = status
            with self.assertRaises(SystemExit):
                self.invoke("notarize")
        self.assertFalse(any("staple" in call for call in self.calls))
        self.status = "Accepted"
        for failure in ("notarytool", "staple", "validate", "--assess"):
            self.fail = failure
            with self.assertRaises(SystemExit):
                self.invoke("notarize")
            self.assertFalse(self.output.exists())
        self.fail = None
        self.invoke("notarize")
        self.assertEqual(self.output.read_text(), "sha256=" + hashlib.sha256(b"stapled").hexdigest() + "\n")

    def test_bad_mounted_signature_detaches_the_same_final_image(self):
        for tool in ("cargo", "hdiutil", "codesign"):
            stub = self.directory / tool
            stub.write_text('#!/bin/sh\necho "$@" >> "$TRACE"\n' + ("exit 1\n" if tool == "codesign" else ""))
            stub.chmod(0o700)
        self.image.write_bytes(b"stapled")
        env = dict(push, PATH=f"{self.directory}:{os.environ['PATH']}", TRACE=str(self.output),
                   GRAM_EXPECTED_VERSION=version)
        result = subprocess.run([root / "scripts/check-macos-assets.sh", "--release-image", self.image],
                                env=env, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        verify, build_test, attach, signature, detach = self.output.read_text().splitlines()
        self.assertEqual(verify, f"verify {self.image}")
        self.assertIn("--no-run", build_test)
        self.assertTrue(attach.startswith(f"attach {self.image} -nobrowse -readonly -mountpoint "))
        mount = attach.split("-mountpoint ")[1]
        self.assertTrue(signature.endswith(f"{mount}/gram.app"))
        self.assertEqual(detach, f"detach {mount} -quiet")

    def test_mounted_app_needs_runtime_timestamp_and_gatekeeper(self):
        self.fail = "--assess"
        with self.assertRaises(SystemExit):
            self.invoke("verify-app", "/mount/gram.app")
        self.assertIn("execute", self.calls[-1])
        self.fail = None
        for line in self.details.splitlines():
            self.details = line
            with self.assertRaises(SystemExit):
                self.invoke("verify-app", "/mount/gram.app")


if __name__ == "__main__":
    unittest.main()
