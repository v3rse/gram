"""Exercise the real shortcut wait with a simulated editor, clock and daemon."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import desktop
from model import Blocked
from run import Report
from scenarios import APPEND, FIX_RESULT, run_cases

TRIGGER = "INFO trigger flow=fix result=started"
WRITE = "INFO replace flow=fix count=1 result=ok"
BEFORE = "Earlier." + APPEND
AFTER = "Earlier.\n\nFix the quick fox."


class FixWait(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name)
        self.report = Report(root, "fast")
        self.driver = desktop.Driver(None, None, root / "data/gram", root / "trace", self.report)
        self.driver.log = root / "log"
        self.driver.begin("append")
        self.driver.state = self.state
        self.keys = []
        self.now = 0
        self.text = BEFORE
        self.leak = False
        self.events = {}
        clock = patch("desktop.time")
        self.addCleanup(clock.stop)
        time = clock.start()
        time.monotonic.side_effect = lambda: self.now
        time.sleep.side_effect = self.advance

    def advance(self, seconds):
        self.now = round(self.now + seconds, 6)
        for when in sorted(self.events):
            if when <= self.now:
                self.events.pop(when)()

    def emit(self, *labels, log=(), text=None):
        with self.driver.trace.open("a") as trace, self.driver.log.open("a") as records:
            for label in labels:
                print("surface:", label, file=trace)
            for record in log:
                print(record, file=records)
        if text is not None:
            self.text = text

    def state(self, **request):
        if "key" in request:
            self.keys.append(request["key"])
            self.advance(0)
        return dict(text=self.text, leak=self.leak)

    def press(self):
        try:
            return self.driver.press("fix", FIX_RESULT)
        finally:
            self.assertEqual(self.keys, ["fix"])

    def delayed_fix(self, *earlier):
        self.events = {
            0: lambda: self.emit(*earlier, "busy", "busy"),
            1: lambda: self.emit("1 fixed", log=(TRIGGER, WRITE), text=AFTER),
        }
        self.assertEqual(self.press(), ("1 fixed", AFTER))
        self.assertEqual(self.now, 1.3)

    def test_busy_then_new_write(self):
        self.delayed_fix()

    def test_previous_completion_then_busy_then_new_write(self):
        self.delayed_fix("8 fixed")

    def test_clean_waits_for_current_busy_and_clean_result(self):
        self.emit("busy", "1 fixed", log=(TRIGGER, WRITE), text=AFTER)
        self.events = {
            0: lambda: self.emit("Nothing to fix", log=(TRIGGER,)),
            1: lambda: self.emit("busy", "Nothing to fix"),
        }
        self.assertEqual(self.press(), ("Nothing to fix", AFTER))
        self.assertEqual(self.now, 1.3)

    def test_late_write_and_redraw_complete_a_multi_sentence_fix(self):
        self.events = {
            0: lambda: self.emit("busy", log=(TRIGGER, WRITE)),
            1: lambda: self.emit("3 fixed", "3 fixed", text=AFTER),
            2: lambda: self.emit(log=(WRITE.replace("count=1", "count=2"),)),
        }
        self.assertEqual(self.press(), ("3 fixed", AFTER))
        self.assertEqual(self.now, 2.3)
        events = (self.report.output / "events.jsonl").read_text().splitlines()
        event = json.loads(events[-1])
        self.assertEqual(event["triggers"], ["fix"])
        self.assertEqual(event["writes"], [["fix", "1", "ok"], ["fix", "2", "ok"]])
        self.assertEqual(event["elapsed_ms"], 2300)

    def test_missing_stale_or_contradictory_evidence(self):
        fixed = ("busy", "1 fixed")
        clean = ("busy", "Nothing to fix")
        for labels, log, text in [
            (("Nothing to fix",), (TRIGGER,), BEFORE),
            (("1 fixed",), (TRIGGER, WRITE), AFTER),
            (("8 fixed", "busy"), (TRIGGER, WRITE), AFTER),
            (fixed, (WRITE,), AFTER),
            (fixed, (WRITE, TRIGGER), AFTER),
            (fixed, (TRIGGER, TRIGGER, WRITE), AFTER),
            (fixed, (TRIGGER,), AFTER),
            (fixed, (TRIGGER, WRITE), BEFORE),
            (fixed, (TRIGGER, WRITE.replace("fix", "review")), AFTER),
            (fixed, (TRIGGER, WRITE.replace("ok", "partial")), AFTER),
            (fixed, (TRIGGER, WRITE.replace("count=1", "count=2")), AFTER),
            (clean, (TRIGGER,), AFTER),
            (clean, (TRIGGER, WRITE), BEFORE),
            (clean + ("1 fixed",), (TRIGGER, WRITE), AFTER),
            (fixed + ("busy", "1 fixed"), (TRIGGER, WRITE), AFTER),
            (("busy", "1 fixed · Partial check"), (TRIGGER, WRITE), AFTER),
        ]:
            with self.subTest(labels=labels, log=log, text=text):
                self.keys.clear()
                self.text = BEFORE
                self.events = {self.now: lambda: self.emit(*labels, log=log, text=text)}
                with self.assertRaises(Blocked):
                    self.press()
                self.assertEqual(self.report.rows["append"]["status"], "fail")

    def test_extra_write_during_settle_invalidates_the_result(self):
        self.events = {
            0: lambda: self.emit("busy", "1 fixed", log=(TRIGGER, WRITE), text=AFTER),
            0.3: lambda: self.emit(log=(WRITE,)),
        }
        with self.assertRaisesRegex(Blocked, "count"):
            self.press()

    def test_waits_until_the_editor_text_settles(self):
        self.events = {
            0: lambda: self.emit("busy", "1 fixed", log=(TRIGGER, WRITE), text="Earlier."),
            0.3: lambda: self.emit(text=AFTER),
        }
        self.assertEqual(self.press(), ("1 fixed", AFTER))
        self.assertEqual(self.now, 0.6)

    def test_leaked_input_stops_even_with_matching_evidence(self):
        self.events = {
            0: lambda: self.emit("busy", "1 fixed", log=(TRIGGER, WRITE), text=AFTER),
            0.2: lambda: setattr(self, "leak", True),
        }
        with self.assertRaisesRegex(Blocked, "reached the editor"):
            self.press()
        self.assertEqual(self.now, 0.2)
        self.assertEqual(self.report.rows["focus"]["status"], "fail")

    def test_last_poll_cannot_extend_the_deadline(self):
        self.events = {
            0: lambda: self.emit("busy", log=(TRIGGER,)),
            35.9: lambda: self.emit("1 fixed", log=(WRITE,), text=AFTER),
        }
        with self.assertRaisesRegex(Blocked, "36 seconds"):
            self.press()
        self.assertEqual(self.now, 36)

    def test_missing_completion_stops_before_another_seed_or_shortcut(self):
        self.events = {0: lambda: self.emit("8 fixed", "busy", log=(TRIGGER,))}
        with patch.object(self.driver, "seed") as seed, self.assertRaises(Blocked):
            run_cases(self.driver, self.report)
        seed.assert_called_once()
        self.assertEqual(self.keys, ["fix"])
        self.assertEqual(self.now, 36)
        self.assertEqual(self.report.rows["fix"]["status"], "fail")
        results = json.loads((self.report.output / "results.json").read_text())
        for case in results["cases"]:
            if case["id"] != "fix":
                self.assertEqual(case["status"], "blocked")
