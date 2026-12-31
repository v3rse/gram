"""Drive the AppKit pipe protocol without launching a process or using a desktop."""
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import desktop
from model import Blocked
from run import Report


READY = dict(pid=42, window=7, ready=True)
FOCUSED = dict(pid=42, window=7, focused=True)


def line(message):
    return json.dumps(message).encode() + b"\n"


class Handoff(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name)
        self.report = Report(root, "fast")
        self.editor = Mock(pid=42, stdin=io.BytesIO())
        self.editor.poll.return_value = None
        self.app = Mock()
        self.app.poll.return_value = None
        self.driver = desktop.Driver(self.editor, self.app, root / "data/gram", None, self.report)
        clock = patch("desktop.time.monotonic", return_value=0)
        self.clock = clock.start()
        self.addCleanup(clock.stop)
        wait = patch("desktop.select.select")
        self.wait = wait.start()
        self.addCleanup(wait.stop)
        self.wait.return_value = ([1], [], [])

    def test_no_seed_before_handoff(self):
        self.wait.return_value = ([], [], [])
        with self.assertRaises(Blocked):
            self.driver.seed("abc")
        self.assertEqual(self.editor.stdin.getvalue(), b"")

    def test_slow_launch_then_full_minute_then_five_seconds(self):
        waits = []

        def deliver(readers, writers, errors, timeout):
            waits.append(timeout)
            if len(waits) <= 2:
                self.assertEqual(self.editor.stdin.getvalue(), b"")
            self.clock.return_value += [18, 59, 1][len(waits) - 1]
            return readers, [], []

        self.wait.side_effect = deliver
        self.editor.stdout.read1.side_effect = [
            line(READY), line(FOCUSED), line(dict(FOCUSED, text="abc", start=3, length=0))]
        self.driver.start()
        self.driver.seed("abc")
        self.assertEqual(waits, [20, 60, 5])
        self.assertEqual(json.loads(self.editor.stdin.getvalue()), dict(seed="abc", start=3, length=0))
        events = (self.report.output / "events.jsonl").read_text().splitlines()
        self.assertEqual([json.loads(event)["action"] for event in events],
                         ["preflight", "window-ready", "initial-focus", "seed"])
        self.assertFalse(self.report.passed("focus"))

    def test_timeout_or_exit_does_not_prove_focus(self):
        for messages, reason in [
            ([], "ready"), ([line(READY)], "initial focus"),
            ([b""], "exited"), ([line(READY), b""], "exited"),
            ([line(dict(blocked="Console inactive."))], "Console inactive"),
        ]:
            with self.subTest(reason=reason):
                self.wait.side_effect = [([1], [], [])] * len(messages) + [([], [], [])]
                self.editor.stdout.read1.side_effect = messages
                with self.assertRaisesRegex(Blocked, reason):
                    self.driver.run()
                self.assertIsNone(self.driver.window)
                self.assertEqual(self.editor.stdin.getvalue(), b"")
                self.assertEqual(self.report.flush(), 2)
                self.assertNotIn("focus", self.report.rows)

    def test_reject_out_of_order_or_changed_identity(self):
        for messages in [(FOCUSED,), (dict(READY, pid=8),), (dict(READY, window=0),),
                         (dict(READY, focused=True),), (READY, dict(FOCUSED, focused=1)),
                         (READY, READY), (READY, dict(FOCUSED, pid=8)),
                         (READY, dict(FOCUSED, window=9)), (READY, dict(FOCUSED, focused=False))]:
            with self.subTest(messages=messages):
                self.editor.stdout.read1.side_effect = [line(message) for message in messages]
                with self.assertRaises(Blocked):
                    self.driver.start()
                self.assertIsNone(self.driver.window)
                self.assertEqual(self.editor.stdin.getvalue(), b"")

    def test_coalesced_signals_then_stalled_response(self):
        self.editor.stdout.read1.side_effect = [line(READY) + line(FOCUSED), b'{"pid":']
        self.wait.side_effect = [([1], [], []), ([1], [], []), ([], [], [])]
        self.driver.start()
        with self.assertRaisesRegex(Blocked, "response"):
            self.driver.state()
        self.assertEqual(self.editor.stdin.getvalue(), b"{}\n")

    def test_focus_loss_never_restarts_the_wait(self):
        self.editor.stdout.read1.side_effect = [
            line(READY), line(FOCUSED), line(dict(blocked="Fixture focus lost."))]
        self.editor.poll.return_value = 2
        with self.assertRaisesRegex(Blocked, "focus lost"):
            self.driver.run()
        self.assertEqual([call.args[-1] for call in self.wait.call_args_list], [20, 60, 5])
        self.assertEqual(self.editor.stdin.getvalue(), b"")
        self.assertEqual(self.report.rows["focus"]["status"], "fail")
        self.assertEqual(self.report.flush(), 1)
