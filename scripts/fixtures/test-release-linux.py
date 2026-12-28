"""Private Linux release regression tests. No network, builds or signing."""

import base64
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import release_linux as release

VERSION = "0.2.0"
NAME = "gram-0.2.0-x86_64-unknown-linux-gnu.tar.gz"
MAC = "gram-0.2.0-arm64.dmg"


def sha(data):
    return hashlib.sha256(data).hexdigest()


class Workflow(unittest.TestCase):
    def test_release_layout_without_legacy_assets(self):
        required = ["gram", "VERSION", "TARGET", "lib/libgramaddon.so", "share/SHA256SUMS",
                    "share/gram.desktop", "share/gram.service", "share/gram-addon.conf.in",
                    "share/LICENSE", "share/NOTICE", "share/THIRD_PARTY_LICENSES.txt"]
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / NAME
            for extra in ([], ["model.per-tensor.onnx"], ["lib/libonnxruntime.so.1.32.0"]):
                with tarfile.open(archive, "w:gz") as bundle:
                    for name in required + extra:
                        bundle.addfile(tarfile.TarInfo(NAME.removesuffix(".tar.gz") + "/" + name))
                if extra:
                    with self.assertRaisesRegex(SystemExit, "legacy asset"):
                        release.check_archive(archive)
                else:
                    release.check_archive(archive)

    def test_no_readable_artifacts_or_publication(self):
        flow = (ROOT / ".github/workflows/release.yml").read_text()
        for forbidden in ("upload-artifact", "download-artifact", "gh release", "--clobber"):
            self.assertNotIn(forbidden, flow)
        self.assertIn("git merge-base --is-ancestor HEAD FETCH_HEAD", flow)
        self.assertEqual(flow.count("environment: release"), 2)
        self.assertEqual(flow.count("secrets.GRAM_SIGNING_KEY"), 2)
        build = flow.split("  build-linux:")[1].split("  sign-linux:")[0]
        self.assertNotIn("secrets.", build)
        self.assertLess(build.index("build-release-linux-ci.sh"), build.index("release_linux.py stage"))
        script = (ROOT / "scripts/build-release-linux-ci.sh").read_text()
        for needed in ("--features local-only", "gram version", "--network none",
                       ':/bundle:ro', "/check verify /bundle"):
            self.assertIn(needed, script)
        self.assertNotIn("GH_TOKEN", script)


    def test_upload_api_rejects_conflict_without_retry(self):
        with patch.dict(os.environ, GH_TOKEN="fixture"), patch.object(
            release.http.client, "HTTPSConnection"
        ) as https:
            conn = https.return_value
            conn.getresponse.return_value.status = 422
            with self.assertRaises(SystemExit):
                release.api("/11/assets?name=install.sh", ROOT / "scripts/install.sh")
            https.assert_called_once_with("uploads.github.com", timeout=600)
            conn.request.assert_called_once()
            method, path, _, headers = conn.request.call_args.args
            self.assertEqual((method, path), ("POST", "/repos/v3rse/gram/releases/11/assets?name=install.sh"))
            self.assertTrue(headers["User-Agent"])
            self.assertEqual(headers["Content-Length"], str((ROOT / "scripts/install.sh").stat().st_size))
            response = BytesIO(b"[]")
            response.status = 200
            conn.getresponse.return_value = response
            self.assertEqual(list(release.pages("")), [])
            self.assertEqual(conn.request.call_args.args, ("GET", "/repos/v3rse/gram/releases?per_page=100&page=1"))


class Draft(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.rows = [dict(id=11, name="Gram 0.2.0 beta for Linux and macOS",
                          tag_name="untagged-abc", draft=True, prerelease=True,
                          target_commitish="main", published_at=None)]
        self.assets = {MAC: b"mac", MAC + ".sha256": b"mac sum"}
        self.writes = []
        self.after_write = lambda: None
        self.enterContext(patch.object(release, "api", self.api))
        self.output = self.directory / "outputs"
        self.enterContext(patch.dict(os.environ, GITHUB_REF_NAME="v" + VERSION,
                                     RUNNER_TEMP=str(self.directory), GITHUB_OUTPUT=str(self.output)))
        (self.directory / NAME).write_bytes(b"fixture")

    def api(self, path, upload=None):
        def metadata(name):
            data = self.assets[name]
            return dict(name=name, state="uploaded", size=len(data), digest="sha256:" + sha(data))
        if path == "?per_page=100&page=1":
            return self.rows
        if path == "/11/assets?per_page=100&page=1":
            return [metadata(n) for n in self.assets]
        self.assertEqual(path, "/11/assets?name=" + upload.name)
        self.assertNotIn(upload.name, self.assets)
        self.assets[upload.name] = upload.read_bytes()
        self.writes.append(upload.name)
        result = metadata(upload.name)
        self.after_write()
        return result

    def stage(self):
        release.main("select")
        os.environ["DRAFT"] = self.output.read_text().splitlines()[-1].split("=", 1)[1]
        release.main("stage")
        os.environ["BUNDLE"] = self.output.read_text().splitlines()[-1].split("=", 1)[1]

    def test_original_six_assets_and_partial_retry(self):
        self.rows[0]["tag_name"] = "v" + VERSION
        self.stage()
        digest = sha(b"fixture")
        self.assertEqual(json.loads(os.environ["BUNDLE"]), [digest, 7])
        line = f"{digest}  {NAME}\n".encode()
        self.assets[NAME + ".sha256"] = line
        os.environ["SIGNATURE"] = base64.b64encode(b"x" * 64).decode()
        with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(1, "verify")):
            with self.assertRaises(subprocess.CalledProcessError):
                release.main("finish")
        self.assertEqual(self.writes, [NAME])
        public = b"fixture public key"
        with patch.object(subprocess, "check_output", return_value=public), patch.object(subprocess, "run"):
            release.main("finish")
            self.stage()
            release.main("finish")
        manifest = NAME + ".manifest"
        self.assertEqual(self.writes, [NAME, manifest, manifest + ".sig", "install.sh", "SHA256SUMS"])
        self.assertEqual(self.assets[MAC], b"mac")
        self.assertEqual(self.assets[MAC + ".sha256"], b"mac sum")
        self.assertEqual(self.assets[manifest],
                         f"gram-release-v2\n0.2.0\nx86_64-unknown-linux-gnu\n{digest}\n".encode())
        self.assertEqual(self.assets[manifest + ".sig"], b"x" * 64)
        self.assertIn(b"EMBEDDED_RELEASE_VERSION='0.2.0'", self.assets["install.sh"])
        self.assertIn(b"EMBEDDED_UPDATE_PUBLIC_KEY='fixture public key'", self.assets["install.sh"])
        self.assertEqual(self.assets["SHA256SUMS"], line + b"".join(
            f"{sha(self.assets[n])}  {n}\n".encode() for n in self.writes[1:-1]))

    def test_refuse_missing_ambiguous_mismatched_or_published(self):
        row = self.rows[0]
        for rows in ([], [row, row], [dict(row, draft=False)], [dict(row, prerelease=False)],
                     [dict(row, target_commitish="other")], [dict(row, published_at="today")],
                     [dict(row, tag_name="v1.0.0")], [dict(row, name="other", tag_name="v0.2.0")]):
            with self.subTest(rows=rows), self.assertRaises(SystemExit):
                self.rows = rows
                self.stage()
        self.assertFalse(self.writes)

    def test_refuse_publication_or_replacement_during_transfer(self):
        for change in (dict(draft=False), dict(id=12), dict(tag_name="v0.2.0")):
            with self.subTest(change=change), self.assertRaises(SystemExit):
                self.rows[0].update(id=11, draft=True, tag_name="untagged-abc")
                self.assets.pop(NAME, None)
                self.after_write = lambda: self.rows[0].update(change)
                self.stage()

    def test_refuse_changed_bytes_and_conflicts(self):
        self.after_write = lambda: self.assets.update({NAME: b"changed"})
        with self.assertRaises(SystemExit):
            self.stage()
        with self.assertRaises(SystemExit):
            self.stage()
        self.assertEqual(self.writes, [NAME])

    def test_require_the_original_archive_before_writing_more(self):
        self.stage()
        del self.assets[NAME]
        with self.assertRaises(SystemExit):
            release.attach(VERSION, json.loads(os.environ["DRAFT"]), [self.output],
                           {NAME: (sha(b"fixture"), 7)})
        self.assertEqual(self.writes, [NAME])


if __name__ == "__main__":
    unittest.main()
