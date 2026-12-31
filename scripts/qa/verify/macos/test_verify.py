"""Portable negative controls. Never start the editor or send a key."""
import contextlib
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import run
import model
from scenarios import PASSAGE, REVIEWED, TEXT, check_passage, meaning, validate


FIXED = "The people jump every time they’re working where they are staying.\n\nI’ve been thinking about Christmas all day."


class Verification(unittest.TestCase):
    def setUp(self):
        errors = contextlib.redirect_stderr(io.StringIO())
        errors.__enter__()
        self.addCleanup(errors.__exit__, None, None, None)

    def test_exact_input(self):
        source = (run.ROOT / "crates/gram-macos/src/write.rs").read_text()
        self.assertIn('const WEB_PASSAGE: &str = ' + json.dumps(PASSAGE, ensure_ascii=False), source)

    def test_both_paragraphs_and_spacing(self):
        self.assertTrue(check_passage(FIXED))
        for bad in (PASSAGE, FIXED.replace("’", "'"), FIXED.replace("all day", "allday"),
                    FIXED.replace("people", "peoples"), FIXED.replace("\n\n", "\n"),
                    FIXED.replace("jump", "jump "), FIXED + " Trains."):
            self.assertFalse(check_passage(bad), bad)

    def test_no_invention(self):
        self.assertEqual(meaning("We are testing the new editor.")[0], "review")
        for bad in ("Take the train.", "We are testing the new editor on trains.", TEXT, ""):
            self.assertEqual(meaning(bad)[0], "fail")

    def test_review_and_rewrite_need_real_transitions(self):
        self.assertTrue(validate("review", "1 fixed · 1 skipped", REVIEWED))
        self.assertFalse(validate("review", "1 fixed", REVIEWED))
        self.assertFalse(validate("review", "1 fixed · 1 skipped", REVIEWED.replace("teh", "the")))
        self.assertFalse(validate("tab", "Rewrite ready", TEXT, "Concise"))
        self.assertFalse(validate("tab", "Rewrite streaming", TEXT, "Friendly"))
        self.assertTrue(validate("tab", "Rewrite ready", TEXT, "Friendly"))
        self.assertFalse(validate("tab", "Rewrite ready", TEXT + "\t", "Friendly"))

    def test_no_desktop(self):
        with tempfile.TemporaryDirectory() as output, patch("run.platform.system", return_value="Linux"), \
                patch("run.subprocess.Popen") as launch:
            self.assertEqual(run.main(["--build", "/missing.app", "--model", "balanced",
                                       "--output", output]), 2)
            launch.assert_not_called()
            report = json.loads((Path(output) / "results.json").read_text())
            self.assertEqual(len(report["cases"]), 11)
            self.assertEqual({row["status"] for row in report["cases"]}, {"blocked"})
            self.assertEqual(os.stat(output).st_mode & 0o077, 0)

    def test_ambient_consent_cannot_launch_desktop_or_pass_gui(self):
        def raw_pass(*args):
            args[-1].update(ready=True, matches_passage=True)

        with tempfile.TemporaryDirectory() as output, \
                patch.dict(os.environ, {"GRAM_QA_MAC_DESKTOP": "isolated-gramqa",
                                        "GRAM_MACOS_ISOLATED_SESSION": "1"}), \
                patch("run.check_build", return_value=["gram"]), \
                patch("model.stage", return_value=("model", "server")), \
                patch("model.probe", side_effect=raw_pass), patch("desktop.verify") as desktop:
            argv = ["--output", output, "--build", "gram.app", "--model", "balanced"]
            self.assertEqual(run.main(argv), 2)
            desktop.assert_not_called()
            self.assertTrue(json.loads((Path(output) / "model.json").read_text())["matches_passage"])
            results = Path(output) / "results.json"
            previous = results.read_bytes()
            for row in json.loads(previous)["cases"]:
                self.assertEqual(row["status"], "blocked")
                self.assertTrue(all((Path(output) / path).is_file() for path in row["evidence"]))
            with self.assertRaises(SystemExit):
                run.main(argv + ["--macos-isolated-session"])
            self.assertEqual(results.read_bytes(), previous)
            with self.assertRaises(SystemExit):
                run.main(argv + ["--macos-isolated"])

    def test_unapproved_user_even_with_opt_in(self):
        import desktop
        from types import SimpleNamespace
        with patch("desktop.pwd.getpwuid", return_value=SimpleNamespace(pw_name="personal")), \
                patch("desktop.subprocess.run") as launch:
            with self.assertRaises(model.Blocked):
                desktop.verify([], {"HOME": "/tmp"}, None, None)
            launch.assert_not_called()

    def test_reject_unsafe_runtime_and_wrong_digest(self):
        with tempfile.TemporaryDirectory() as directory, \
                patch.dict(os.environ, {"GRAM_ACCEPTANCE_REWRITE_DIR": directory}), \
                patch.dict(model.MODELS, {"test": ("rev", "small", 3, "bad")}):
            root = Path(directory)
            weights = root / "models/rev/small-Q4_K_M.gguf"
            weights.parent.mkdir(parents=True)
            weights.write_bytes(b"abc")
            runtime = root / model.RUNTIME
            runtime.mkdir(parents=True)
            server = runtime / "llama-server"
            server.write_bytes(b"not executed")
            server.chmod(0o700)
            index = runtime / ".gram-runtime.json"
            index.write_text(json.dumps(model.manifest(runtime)))
            with self.assertRaisesRegex(model.Blocked, "digest"):
                model.stage(root / "bad", "test")
            model.MODELS["test"] = ("rev", "small", 3, model.digest(weights))
            model.stage(root / "ok", "test")
            server.write_bytes(b"bad contents")
            with self.assertRaisesRegex(model.Blocked, "manifest"):
                model.stage(root / "tampered", "test")
            (runtime / "redirect").symlink_to(weights)
            with self.assertRaisesRegex(model.Blocked, "link"):
                model.stage(root / "redirected", "test")

    def test_focus_and_ownership_guard(self):
        import desktop
        from io import BytesIO
        from unittest.mock import Mock
        proc = Mock(pid=42, stdin=BytesIO())
        proc.poll.return_value = None
        driver = desktop.Driver(proc, proc, Path("/tmp/data/gram"), None, None)
        with patch("desktop.select.select", return_value=([1], [], [])):
            for change in (None, {"pid": 7}, {"window": 2}, {"focused": False},
                           {"blocked": "Fixture focus lost."}):
                state = dict(pid=42, window=1, focused=True)
                state.update(change or {})
                proc.stdout = BytesIO(json.dumps(state).encode())
                if change:
                    with self.assertRaises(model.Blocked):
                        driver.state()
                else:
                    self.assertEqual(driver.state(), state)

    def test_incomplete_report_and_exit_codes(self):
        with tempfile.TemporaryDirectory() as output:
            report = run.Report(Path(output), "fast")
            report.record("setup", "review", "manual")
            self.assertEqual(report.flush(), 2)
            report.record("fix", "fail", "first")
            report.record("clean", "pass", "later")
            self.assertEqual(report.flush(), 1)
            rows = {r["id"]: r for r in json.loads((Path(output) / "results.json").read_text())["cases"]}
            self.assertEqual(rows["fix"]["status"], "fail")
            self.assertEqual(rows["clean"]["status"], "pass")
            self.assertEqual(rows["review"]["status"], "blocked")
            for case in run.CASES:
                report.record(case, "pass", "unit test")
            self.assertEqual(report.flush(), 0)

    def test_selection_append_partial_and_missing_second_paragraph(self):
        from scenarios import CLEAN, LEFT, RIGHT
        self.assertTrue(validate("selection", "1 fixed", LEFT + CLEAN + RIGHT))
        self.assertFalse(validate("selection", "1 fixed", "The start.\n\n" + CLEAN + RIGHT))
        self.assertFalse(validate("append", "1 fixed", CLEAN + "\nFix the quick fox."))
        self.assertFalse(validate("fix", "9 fixed · Partial check", FIXED))
        self.assertFalse(validate("fix", "4 fixed", FIXED.split("\n")[0]))

    def test_independent_cases_survive_a_bad_first_fix(self):
        import scenarios as s
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as output:
            report = run.Report(Path(output), "balanced")
            driver = Mock()
            driver.state.return_value = {"text": PASSAGE}
            driver.tone.side_effect = [None, "Friendly"]
            driver.press.side_effect = [
                ("Nothing to fix", PASSAGE), ("9 fixed", FIXED),
                ("1 fixed", s.LEFT + s.CLEAN + s.RIGHT),
                ("Nothing to fix", s.CLEAN), ("1 fixed", s.CLEAN + "\n\nFix the quick fox."),
                ("1 fixed", s.CLEAN), ("idle", s.BAD),
                ("Review 1/2", s.REVIEW), ("Review 2/2", REVIEWED), ("1 fixed · 1 skipped", REVIEWED),
                ("Rewrite ready", TEXT), ("Rewrite ready", TEXT),
                ("Rewritten", "We are testing the new editor on trains."),
            ]
            s.run_cases(driver, report)
            self.assertEqual([call.args[0] for call in driver.press.call_args_list],
                             ["fix"] * 6 + ["undo", "review", "enter", "skip", "rewrite", "tab", "enter"])
            self.assertEqual({key for key, row in report.rows.items() if row["status"] == "fail"},
                             {"fix", "repeat", "meaning"})
            self.assertTrue(report.passed("review"))
            self.assertTrue(report.passed("undo"))

    def test_raw_probe_sends_both_paragraphs_and_closes_supervisor_pipe(self):
        def answer(text):
            return {"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}

        evidence = {}
        replies = [{"status": "ok"}] + [answer(line) for line in FIXED.split("\n\n")]
        with patch("model.subprocess.Popen") as launch, patch("model.request", side_effect=replies) as request:
            child = launch.return_value.__enter__.return_value
            child.poll.return_value = None
            model.probe(["gram"], {"HOME": "/tmp"}, "weights", "server", "balanced", evidence)
            child.stdin.close.assert_called_once()
            self.assertTrue(evidence["matches_passage"])
            payloads = [call.args[1] for call in request.call_args_list[1:]]
            self.assertEqual([body["messages"][1]["content"] for body in payloads], PASSAGE.split("\n\n"))
            self.assertEqual({body["model"] for body in payloads}, {"Qwen3.5-2B"})

    def test_stale_surface_leaked_key_or_duplicate_write_never_proves_acceptance(self):
        import desktop
        from scenarios import Failure
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as output, patch("desktop.time.sleep"), \
                patch("desktop.time.monotonic", side_effect=[0, 40] * 4):
            path = Path(output)
            driver = desktop.Driver(None, None, path / "data/gram", path / "trace", Mock())
            driver.begin("rewrite")
            driver.log = path / "log"
            for count, leak, fresh in [(2, False, True), (1, True, True), (1, False, False)]:
                driver.trace.write_text("surface: Rewritten\n")
                driver.log.write_text("")

                def respond(**op):
                    if op:
                        driver.log.write_text("INFO replace flow=rewrite count=1 result=ok\n" * count)
                        if fresh:
                            driver.trace.write_text("surface: Rewritten\n" * 2)
                    return {"leak": leak, "text": "We are testing the new editor."}

                driver.state = respond
                with self.assertRaises(Failure):
                    driver.press("enter", "Rewritten")
