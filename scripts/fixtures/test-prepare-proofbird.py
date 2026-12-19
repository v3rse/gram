#!/usr/bin/env python3
"""Exercise macOS bundle staging without models, uv or macOS."""

import contextlib
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "prepare_proofbird", Path(__file__).resolve().parents[1] / "prepare-proofbird.py"
)
proofbird = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proofbird)

TARGET = "aarch64-apple-darwin"


class BundleStaging(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.contents = root / "gram.app" / "Contents"
        self.model = self.contents / "Resources" / "proofbird"
        self.prepared = root / "cache"
        self.prepared.mkdir()
        package = root / "onnxruntime"
        capi = package / "capi"
        capi.mkdir(parents=True)
        self.library = capi / "libonnxruntime.dylib"
        self.library.write_bytes(b"fixture dylib")
        self.staged = self.contents / "Frameworks" / self.library.name
        self.pin = {
            "library": self.library.name,
            "size": self.library.stat().st_size,
            "sha256": proofbird.file_sha256(self.library),
        }
        for name in ("LICENSE", "ThirdPartyNotices.txt"):
            (package / name).write_text(name)

        checksums = {}
        for name in (
            "config.json",
            "tokenizer.json",
            "verb-form-vocab.txt",
            "model.per-tensor.onnx",
            "NOTICE",
        ):
            path = self.prepared / name
            path.write_text(name)
            checksums[name] = proofbird.file_sha256(path)

        self.enterContext(patch.object(proofbird, "detect_target", return_value=TARGET))
        self.enterContext(patch.object(proofbird, "prepare", return_value=self.prepared))
        self.enterContext(patch.object(proofbird, "CHECKSUMS", checksums))
        self.enterContext(patch.dict(proofbird.RUNTIME_PINS, {TARGET: self.pin}))
        distribution = self.enterContext(patch.object(proofbird, "distribution"))
        distribution.return_value.locate_file.return_value = package
        self.fetch = self.enterContext(patch.object(proofbird, "fetch", side_effect=self.fetch_fixture))

    def fetch_fixture(self, destination):
        destination.write_bytes((self.prepared / destination.name).read_bytes())

    def stage(self):
        with contextlib.redirect_stdout(io.StringIO()) as output:
            proofbird.stage_macos_bundle(self.contents)
        self.assertEqual(output.getvalue().strip(), str(self.staged))

    def test_clean_stage_and_rerun_reuse_verified_files(self):
        self.stage()
        self.assertEqual(self.staged.read_bytes(), self.library.read_bytes())
        self.assertEqual((self.contents / "Resources" / "ONNXRuntime-LICENSE").read_text(), "LICENSE")
        files = [self.staged, *self.model.iterdir()]
        timestamps = [path.stat().st_mtime_ns for path in files]
        self.stage()
        self.assertEqual(timestamps, [path.stat().st_mtime_ns for path in files])
        self.fetch.assert_called_once()

    def test_stale_and_incomplete_stage_is_repaired(self):
        self.model.mkdir(parents=True)
        (self.model / "config.json").write_text("stale")
        self.staged.parent.mkdir()
        self.staged.symlink_to(self.library)  # Same bytes, wrong file type.
        self.stage()
        self.assertFalse(self.staged.is_symlink())
        self.assertEqual(self.staged.read_bytes(), self.library.read_bytes())
        self.assertEqual((self.model / "config.json").read_text(), "config.json")
        self.assertTrue((self.model / "model.per-tensor.onnx").is_file())

    def test_invalid_runtime_fails_before_staging(self):
        with patch.dict(self.pin, {"size": self.pin["size"] + 1}):
            with self.assertRaisesRegex(SystemExit, "Size mismatch"):
                self.stage()
        with patch.dict(self.pin, {"sha256": "0" * 64}):
            with self.assertRaisesRegex(SystemExit, "SHA-256 mismatch"):
                self.stage()
        self.assertFalse(self.contents.exists())

    def test_invalid_copy_cannot_replace_the_staged_library(self):
        self.stage()
        self.staged.write_bytes(b"stale")
        cases = (
            (b"short", "Size mismatch"),
            (b"x" * self.pin["size"], "SHA-256 mismatch"),
        )
        for payload, reason in cases:
            with self.subTest(reason=reason):
                with patch.object(
                    proofbird.shutil, "copyfile", side_effect=lambda _, path: path.write_bytes(payload)
                ):
                    with self.assertRaisesRegex(ValueError, reason):
                        self.stage()
                self.assertEqual(self.staged.read_bytes(), b"stale")

    def test_existing_frameworks_symlink_is_rejected(self):
        self.contents.mkdir(parents=True)
        outside = self.contents.parent / "outside"
        outside.mkdir()
        self.staged.parent.symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(SystemExit, "symlinked directory"):
            self.stage()
        self.assertEqual(list(outside.iterdir()), [])

    def test_missing_target_reports_manifest_and_supported_targets(self):
        with self.assertRaisesRegex(SystemExit, "manifest.*unknown-target.*aarch64-apple-darwin"):
            proofbird.resolve_runtime_pin("unknown-target")


if __name__ == "__main__":
    unittest.main()
