"""Desktop-free checks for the Linux driver."""
import argparse
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import drive
import run


class Checks(unittest.TestCase):
    def test_public_passage(self):
        crates = run.HERE.parents[3] / "crates"
        source = (crates / "gram-macos/src/write.rs").read_text()
        self.assertIn('const WEB_PASSAGE: &str = ' + json.dumps(drive.PASSAGE, ensure_ascii=False), source)
        self.assertIn(json.dumps(drive.PASSAGE, ensure_ascii=False), (run.HERE / "editor.html").read_text())
        catalog = (crates / "gram/src/provider/local/assets.rs").read_text()
        for path, digest in run.MODELS.values():
            self.assertIn(path.split("/")[1], catalog)
            self.assertIn(digest, catalog)

    def test_first_fix_is_independent_of_later_repair(self):
        signature = "\n\nBest, Team"
        partial = drive.FIXED.split("\n")[0] + "\n\n" + drive.PASSAGE.split("\n")[-1]
        for broken in (partial + signature, drive.FIXED, drive.FIXED.replace("\n\n", "\n") + signature,
                       drive.FIXED.replace("I’ve", "I've") + signature):
            with self.assertRaises(ValueError):
                drive.check_passage(broken, "5 fixed", signature)
        drive.check_passage(drive.FIXED + signature, "9 fixed", signature)
        with self.assertRaises(ValueError):
            drive.check_passage(drive.FIXED + signature, "Nothing to fix", signature)

    def test_inventions_and_lost_facts(self):
        drive.check_meaning(drive.FIXED)
        for text in (drive.FIXED + " Trains arrive.", drive.FIXED.replace("all day", "today")):
            with self.assertRaises(ValueError):
                drive.check_meaning(text)

    def test_repeat_cannot_bless_or_hide_partial_fix(self):
        partial = drive.FIXED.replace("all day.", "allday")
        for reply in ("7 fixed", "Nothing to fix"):
            with self.assertRaises(drive.Incomplete):
                drive.check_repeat(False, partial, partial, partial, reply)
        for after, reply in ((drive.FIXED, "1 fixed"), (partial, "Text changed. Press again.")):
            with self.assertRaises(ValueError) as error:
                drive.check_repeat(False, partial, partial, after, reply)
            self.assertNotIsInstance(error.exception, drive.Incomplete)
        drive.check_repeat(True, drive.FIXED, drive.FIXED, drive.FIXED, "Nothing to fix")

    def test_review_uses_final_count_and_preserves_every_skipped_word(self):
        trace = "surface: Review 1/4\nsurface: Review 1/8\n"
        self.assertEqual(drive.review_total(trace), 8)
        with self.assertRaises(ValueError):
            drive.review_total(trace + "surface: Review 1/7\n")
        signature = "\n\nBest, Team"
        last = drive.PASSAGE.replace("allday", "all day.")
        drive.check_last(drive.PASSAGE, last + signature, signature)
        for text in (drive.PASSAGE, drive.FIXED, last.replace("Teh", "The"),
                     last.replace("\n\n", "\n"), last.rstrip(".")):
            with self.assertRaises(ValueError):
                drive.check_last(drive.PASSAGE, text + signature, signature)
        with self.assertRaises(ValueError):
            drive.check_last(drive.PASSAGE, last, signature)

    def test_wait_for_later_review_steps_and_captured_keys(self):
        first = "surface: Review 1/1\ncapture: held [Enter, ShiftEnter, Escape]\n"
        complete = first + "surface: Review 1/2\nsurface: Review 1/3\n"
        with (patch.object(drive, "daemon", create=True),
              patch.object(drive, "read", side_effect=[first, complete, complete])):
            self.assertEqual(drive.card(0, "Review 1/3", "ShiftEnter"), len(complete))

    def test_redraw_before_write_is_not_a_completed_rewrite(self):
        redraw = "surface: Rewrite ready\n"
        failure = redraw + "surface: Invalid text range\n"
        with (patch.object(drive, "daemon", create=True),
              patch.object(drive, "read", side_effect=[redraw, failure]),
              self.assertRaisesRegex(ValueError, "Invalid text range")):
            drive.card(0, "Rewritten")

    def test_first_scale_failure_survives_later_review(self):
        def scales(*args):
            status = "fail" if args[-1]["SCALE"] == "1" else "review"
            yield dict(id="setup", status=status, detail="switch bounds")

        with patch.object(run, "session", scales):
            row = run.setup(None, None, "balanced", {}, None)
        self.assertEqual(row["status"], "fail")
        self.assertIn("1.25×", row["detail"])

    def test_no_enter_leak_even_when_the_field_looks_correct(self):
        self.assertTrue(drive.leaked("review-accepted", {"keys": ["Enter"]}))
        self.assertTrue(drive.leaked("rewrite-friendly", {"keys": ["Tab"]}))
        self.assertFalse(drive.leaked("append-after", {"keys": ["Enter", "Enter", "."]}))

    def test_never_stage_unpinned_model(self):
        for tier, (name, _) in run.MODELS.items():
            with tempfile.TemporaryDirectory() as root:
                file = Path(root) / name
                file.parent.mkdir(parents=True)
                file.write_bytes(b"wrong tier")
                env = {}
                with (patch.dict(run.os.environ, GRAM_ACCEPTANCE_REWRITE_DIR=root),
                      self.assertRaises(ValueError)):
                    run.fixture(env, tier)
                self.assertEqual(env, {})

    def test_keep_existing_evidence(self):
        with tempfile.TemporaryDirectory() as root:
            marker = Path(root) / "results.json"
            marker.write_text("first attempt")
            argv = ["run.py", "--output", root, "--build", root, "--model", "balanced"]
            with (patch.object(run.sys, "argv", argv), patch.object(run.sys, "stderr"),
                  self.assertRaises(SystemExit) as exc):
                run.main()
            self.assertEqual(exc.exception.code, 2)
            self.assertEqual(marker.read_text(), "first attempt")

    def test_never_send_keys_outside_owned_window(self):
        with (patch.object(drive, "owned_window", return_value=None),
              patch.object(drive.subprocess, "run") as send,
              self.assertRaises(ValueError)):
            drive.keys("-k", "Return")
        send.assert_not_called()

    def test_missing_candidate_is_blocked(self):
        with tempfile.TemporaryDirectory() as root:
            args = argparse.Namespace(output=Path(root), build=Path(root), model="balanced")
            self.assertEqual(run.report(args), 2)
            cases = json.loads((args.output / "results.json").read_text())["cases"]
            self.assertEqual(len(cases), 31)
            self.assertEqual({row["status"] for row in cases}, {"blocked"})

    def test_partial_session_keeps_failures_and_later_editors(self):
        def attempt(editor, *_):
            if editor == "chromium":
                yield dict(id="fix", status="fail", detail="incomplete first press")
                raise ValueError("fixture lost focus")
            yield dict(id="setup" if editor == "setup" else "fix", status="pass", detail="observed")

        with tempfile.TemporaryDirectory() as root:
            base = Path(root)
            addon = base / "addon"
            addon.mkdir()
            (addon / "libgramaddon.so").touch()
            (addon / "gram.conf").write_text(f"Library={addon}/libgramaddon")
            args = argparse.Namespace(output=base, build=base, model="balanced")
            with (patch.object(run, "digest", return_value="a" * 64),
                  patch.object(run.subprocess, "check_output", side_effect=["0.2.9", "local-only"]),
                  patch.object(run, "fixture"), patch.object(run, "session", attempt)):
                self.assertEqual(run.report(args), 1)
            rows = json.loads((base / "results.json").read_text())["cases"]
            states = {(r["editor"], r["id"]): r["status"] for r in rows}
            self.assertEqual(states["chromium", "fix"], "fail")
            self.assertEqual(states["chromium", "repeat"], "blocked")
            self.assertEqual(states["gecko", "fix"], "pass")


if __name__ == "__main__":
    unittest.main()
