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
import scenarios as s
from scenarios import PASSAGE, check_passage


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
        driver.window = 1
        with patch("desktop.select.select", return_value=([1], [], [])):
            for change in (None, {"pid": 7}, {"window": 2}, {"focused": False},
                           {"blocked": "Fixture focus lost."}):
                state = dict(pid=42, window=1, focused=True)
                state.update(change or {})
                proc.stdout = BytesIO(json.dumps(state).encode() + b"\n")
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
                patch("desktop.time.monotonic", side_effect=range(0, 300, 10)):
            path = Path(output)
            driver = desktop.Driver(None, None, path / "data/gram", path / "trace", Mock())
            driver.begin("rewrite")
            driver.flow = "rewrite"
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


    def test_ci_requires_both_replies_and_the_exact_desktop_blocker(self):
        import ci
        with tempfile.TemporaryDirectory() as output:
            path = Path(output)
            binary = path / "gram"
            binary.write_bytes(b"fixture")
            report = run.Report(path, "fast")
            report.meta.update(sha256=model.digest(binary), version="test")
            report.reason = "No approved isolated macOS desktop. Raw inference only."
            report.flush()
            probe = dict(**report.meta, ready=True, weights=model.MODELS["fast"][3],
                         input=PASSAGE, replies=["one", "two"], matches_passage=False)
            run.save(path / "model.json", probe)
            ci.check(path, binary)
            run.save(path / "model.json", dict(probe, replies=["one"]))
            with self.assertRaises(SystemExit):
                ci.check(path, binary)
            run.save(path / "model.json", probe)
            for status, detail in [("blocked", "unrelated reason"), ("pass", report.reason)]:
                report.record("fix", status, detail)
                with self.assertRaises(SystemExit):
                    ci.check(path, binary)

    def test_review_waits_for_later_sentences_and_rejects_a_write_during_skip(self):
        import desktop
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as output, patch("desktop.time.sleep"), \
                patch("desktop.time.monotonic", side_effect=[0, 1, 2, 32, 33, 34, 35]):
            path = Path(output)
            driver = desktop.Driver(None, None, path / "data/gram", path / "trace", Mock())
            driver.log = path / "log"

            def state(**op):
                with driver.trace.open("a") as trace, driver.log.open("a") as log:
                    if op.get("key") == "review":
                        print("INFO trigger flow=review result=started", file=log)
                        print("surface: Review 1/5", file=trace)
                    elif op.get("key") == "skip":
                        print("INFO replace flow=review count=1 result=ok", file=log)
                        print("surface: Review 2/9", file=trace)
                    elif state.calls == 3:
                        print("surface: Review 1/9", file=trace)
                    state.calls += 1
                return dict(text=PASSAGE, leak=False)

            state.calls = 0
            driver.state = state
            self.assertEqual(driver.press("review", s.CARD), ("Review 1/9", PASSAGE))
            with self.assertRaisesRegex(s.Failure, "Unexpected write"):
                driver.press("skip", s.CARD)

    def test_review_rejects_an_early_edit_and_wrong_skip_count(self):
        from unittest.mock import Mock
        for observations in [
            [("Review 1/3", PASSAGE), ("Review 2/3", FIXED)],
            [("Review 1/2", PASSAGE), ("2 fixed", FIXED)],
            [("Review 1/3", PASSAGE), ("Review 3/3", PASSAGE)],
        ]:
            driver = Mock()
            driver.press.side_effect = observations[1:]
            with self.assertRaises(s.Failure):
                s.review_steps(driver, False, *observations[0])


class Recording(unittest.TestCase):
    """Script the observations only. A complete run still requires manual review."""
    def attempt(self, changes=None, tone="Friendly"):
        from unittest.mock import Mock
        changes = changes or {}
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        report = run.Report(Path(folder.name), "balanced")
        driver = Mock()
        driver.state.return_value = {"text": FIXED, "fixture_pt": {}}
        driver.tone.side_effect = [None, tone]
        self.keys = []
        script = [
            ("fix", "11 fixed", FIXED),
            ("fix", "Nothing to fix", FIXED),
            ("fix", "10 fixed", FIXED), ("undo", "idle", PASSAGE),
            ("fix", "9 fixed", s.LEFT + FIXED + s.RIGHT),
            ("undo", "idle", s.LEFT + PASSAGE + s.RIGHT),
            ("fix", "Nothing to fix", s.CLEAN),
            ("fix", "10 fixed", FIXED),
            ("fix", "2 fixed", FIXED + "\n\nFix the quick fox."),
            ("undo", "idle", FIXED + s.APPEND),
            ("review", "Review 1/2", s.CONTROL),
            ("enter", "Review 2/2", s.ACCEPTED),
            ("skip", "1 fixed · 1 skipped", s.ACCEPTED),
            ("undo", "idle", s.CONTROL),
            ("review", "Review 1/4", PASSAGE),
            ("skip", "Review 2/4", PASSAGE),
            ("skip", "Review 3/4", PASSAGE),
            ("skip", "Review 4/4", PASSAGE),
            ("enter", "1 fixed · 3 skipped", PASSAGE.replace("allday", "all day.")),
            ("undo", "idle", PASSAGE),
            ("review", "Review 1/2", s.CONTROL),
            ("enter", "Review 2/2", s.ACCEPTED),
            ("skip", "1 fixed · 1 skipped", s.ACCEPTED),
            ("undo", "idle", s.CONTROL),
            ("rewrite", "Rewrite ready", s.LEFT + PASSAGE + s.RIGHT),
            ("tab", "Rewrite ready", s.LEFT + PASSAGE + s.RIGHT),
            ("enter", "Rewritten", s.LEFT + FIXED + s.RIGHT),
            ("undo", "idle", s.LEFT + PASSAGE + s.RIGHT),
        ]
        if tone != "Friendly":
            del script[-2:]
        for i, observation in changes.items():
            script[i] = observation
        self.driver = driver

        def press(key, pattern):
            self.keys.append(key)
            expected, label, actual = script.pop(0)
            self.assertEqual(key, expected)
            return label, actual

        driver.press.side_effect = press
        s.run_cases(driver, report)
        self.assertEqual(script, [])
        return {key: row["status"] for key, row in report.rows.items()}

    def test_full_sequence_never_proves_unseen_preview_or_meaning(self):
        rows = self.attempt()
        self.assertEqual(rows["rewrite"], "review")
        self.assertEqual(rows["meaning"], "review")
        self.assertEqual(rows["undo"], "pass")
        self.assertEqual(rows["review"], "pass")
        self.assertEqual(self.keys[-4:], ["rewrite", "tab", "enter", "undo"])
        self.assertEqual(self.keys.count("undo"), 7)
        self.driver.seed.assert_any_call(s.LEFT + PASSAGE + s.RIGHT, len(s.LEFT), len(PASSAGE))
        self.driver.seed.assert_any_call("The meeting starts at noon.")

    def test_first_tab_must_switch_tone_before_enter(self):
        rows = self.attempt(tone="Concise")
        self.assertEqual(self.keys[-1], "tab")
        self.assertEqual(rows["rewrite"], "fail")
        self.assertEqual(rows["meaning"], "blocked")

    def test_partial_first_pass_is_not_repaired_by_repeat(self):
        partial = FIXED.replace("all day.", "allday")
        rows = self.attempt({0: ("fix", "5 fixed", partial), 1: ("fix", "2 fixed", FIXED)})
        self.assertEqual(rows["fix"], "fail")
        self.assertEqual(rows["repeat"], "fail")
        self.assertEqual(rows["review"], "pass")

    def test_skipped_item_edited(self):
        rows = self.attempt({18: ("enter", "1 fixed · 3 skipped", FIXED)})
        self.assertEqual(rows["review"], "fail")

    def test_undo_must_restore_every_flow_exactly(self):
        for index in (3, 5, 9, 13, 19, 23, 27):
            with self.subTest(index=index):
                self.assertEqual(self.attempt({index: ("undo", "idle", PASSAGE + "\n")})["undo"], "fail")

    def test_boundaries_gap_and_extra_enter(self):
        for index, key, label, text, case in [
            (4, "fix", "8 fixed", FIXED, "selection"),
            (8, "fix", "1 fixed", FIXED + "\nFix the quick fox.", "append"),
            (26, "enter", "Rewritten", s.LEFT + FIXED.replace("\n\n", "\n") + s.RIGHT, "rewrite"),
            (26, "enter", "Rewritten", s.LEFT + FIXED + "\n" + s.RIGHT, "rewrite"),
        ]:
            with self.subTest(case=case):
                self.assertEqual(self.attempt({index: (key, label, text)})[case], "fail")

    def test_invented_fact(self):
        train = FIXED.replace("Christmas", "Christmas on the train")
        rows = self.attempt({26: ("enter", "Rewritten", s.LEFT + train + s.RIGHT)})
        self.assertEqual(rows["meaning"], "fail")
