"""Simulate first launch with a private marker, fake clock and no desktop."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import desktop
from model import Blocked
from run import Report


class Welcome(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        self.report = Report(self.home, "fast")
        self.marker = self.home / "welcome-shown"
        self.app = Mock(pid=42)
        self.app.poll.return_value = None
        self.now = 0
        self.probe = Mock(return_value=Mock(returncode=1))
        self.editor = Mock()

    def advance(self, seconds):
        self.now += seconds
        self.assertLessEqual(self.now, 25)

    def verify(self):
        def run(args, **options):
            if args[-1] == "preflight":
                return Mock(returncode=0)
            self.assertEqual(args, [self.home / "editor", desktop.FLAG, "welcome", "42"])
            return self.probe(**options)

        with patch("desktop.lock"), patch("desktop.compile_editor"), patch("desktop.trusted"), \
                patch("desktop.child") as child, patch("desktop.subprocess.run", side_effect=run), \
                patch("desktop.time.monotonic", side_effect=lambda: self.now), \
                patch("desktop.time.sleep", side_effect=self.advance), \
                patch.object(Path, "is_socket", return_value=True), \
                patch("desktop.Driver.run", self.editor), patch("builtins.print") as cue:
            child.return_value.__enter__.return_value = self.app
            desktop.verify(["gram"], {"HOME": str(self.home)}, self.home, self.report)
        return cue

    def evidence(self, marker, focus, exited=False):
        events = (self.home / "events.jsonl").read_text().splitlines()
        welcome, = [e for e in map(json.loads, events) if e.get("action") == "welcome"]
        self.assertIs(welcome["marker_observed"], marker)
        self.assertEqual(welcome["window_focus"], focus)
        self.assertIs(welcome["app_exited"], exited)

    def test_marker_then_focused_owned_window_still_needs_review(self):
        self.marker.touch()
        self.probe.side_effect = [Mock(returncode=1), Mock(returncode=0)]
        cue = self.verify()
        self.assertEqual(self.report.rows["setup"]["status"], "review")
        self.assertEqual(self.report.flush(), 2)
        self.editor.assert_called_once()
        self.evidence(True, "confirmed")
        cue.assert_called_once()
        self.assertIn("title bar", cue.call_args.args[0])

    def test_no_marker_by_deadline_skips_focus_probe(self):
        self.verify()
        self.assertEqual(self.now, 25)
        self.probe.assert_not_called()
        self.assertRegex(self.report.rows["setup"]["detail"], "timed out.*marker.*not observed")
        self.assertEqual(self.report.flush(), 1)
        self.evidence(False, "not-checked")
        self.editor.assert_called_once()

    def test_late_reply_cannot_confirm_focus_within_the_limit(self):
        self.marker.touch()

        def late(**options):
            self.now = 25.1
            return Mock(returncode=0)

        self.probe.side_effect = late
        self.verify()
        self.assertIn("timed out", self.report.rows["setup"]["detail"])
        self.evidence(True, "unconfirmed")

    def test_marker_without_confirmed_focus_uses_remaining_budget(self):
        self.marker.touch()
        self.verify()
        self.assertEqual(self.now, 25)
        self.assertEqual(self.probe.call_args_list[0].kwargs["timeout"], 5)
        self.assertEqual(self.probe.call_args.kwargs["timeout"], 0.25)
        self.assertRegex(self.report.rows["setup"]["detail"], "timed out.*focus.*unconfirmed")
        self.assertEqual(self.report.flush(), 1)
        self.evidence(True, "unconfirmed")
        self.editor.assert_called_once()

    def test_early_exit_before_marker(self):
        self.app.poll.return_value = 0
        self.verify()
        self.probe.assert_not_called()
        self.assertIn("exited", self.report.rows["setup"]["detail"])
        self.assertEqual(self.report.flush(), 1)
        self.evidence(False, "not-checked", exited=True)

    def test_exit_with_marker_does_not_imply_a_focus_probe(self):
        self.marker.touch()
        self.app.poll.return_value = 1
        self.verify()
        self.probe.assert_not_called()
        self.assertIn("focus not checked", self.report.rows["setup"]["detail"])
        self.evidence(True, "not-checked", exited=True)

    def test_exit_during_probe_preserves_marker(self):
        self.marker.touch()

        def exit_app(**options):
            self.app.poll.return_value = 1
            return Mock(returncode=1)

        self.probe.side_effect = exit_app
        self.verify()
        self.assertIn("exited", self.report.rows["setup"]["detail"])
        self.assertEqual(self.report.flush(), 1)
        self.evidence(True, "unconfirmed", exited=True)

    def test_exit_during_ownership_check_does_not_bypass_the_guard(self):
        self.marker.touch()

        def refuse(**options):
            self.app.poll.return_value = 1
            return Mock(returncode=2)

        self.probe.side_effect = refuse
        with self.assertRaisesRegex(Blocked, "ownership"):
            self.verify()
        self.editor.assert_not_called()
        self.evidence(True, "unconfirmed", exited=True)

    def test_guard_refusal_stops_before_editor(self):
        self.marker.touch()
        self.probe.return_value = Mock(returncode=2)
        with self.assertRaisesRegex(Blocked, "session.*permission"):
            self.verify()
        self.editor.assert_not_called()
        self.evidence(True, "unconfirmed")
        self.assertEqual(self.report.flush(), 2)

    def test_stalled_helper_blocks_instead_of_reporting_a_launch_failure(self):
        self.marker.touch()
        self.probe.side_effect = subprocess.TimeoutExpired("helper", 5)
        with self.assertRaisesRegex(Blocked, "focus probe timed out"):
            self.verify()
        self.editor.assert_not_called()
        self.evidence(True, "unconfirmed")
        self.assertEqual(self.report.flush(), 2)
