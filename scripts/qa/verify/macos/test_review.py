"""Portable controls for the three AppKit Reviews. No desktop or real keys."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, call

import desktop
import run
import scenarios as s


SOURCES = ["review_before", "review_long", "review_after"]
GEOMETRY = {"window": [680, 348], "field": [0, 28, 680, 320], "caret": [240, 30, 0, 14]}


class ReviewComparison(unittest.TestCase):
    def attempt(self, fault=None, where=None):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        report = run.Report(Path(folder.name), "fast")
        self.report = report
        driver = Mock()
        driver.begin.side_effect = lambda case: setattr(driver, "case", case)
        self.actions = []

        def seed(text, *args):
            if driver.case.startswith("review"):
                self.actions.append((driver.case, text))
                self.source, self.original = driver.case, text

        def state(**request):
            if request:
                self.assertEqual(request, {"review_geometry": True})
                self.actions.append("geometry")
                if fault == "focus" or (fault == "refusal_then_focus_loss" and self.actions[-2] == "review"):
                    raise desktop.FocusLost("Fixture focus lost.")
                missing = fault == "refusal" and self.source == where and self.actions[-2] == "review"
                return {"fixture_pt": dict(GEOMETRY, caret=None) if missing else GEOMETRY}
            return {"text": ""}

        def press(key, pattern):
            # Leave unrelated cases unproved.
            if key not in ("review", "skip", "enter", "undo"):
                raise s.Failure("Outside this test.")
            self.actions.append(key)
            source, original = self.source, self.original
            problem = fault if source == where else None
            if key == "review":
                if problem in ("refusal", "refusal_then_focus_loss"):
                    raise s.Failure("No expected Gram response to review.")
                return "Review 1/2", original
            if key == "undo":
                return "idle", original + (" " if problem == "undo" else "")
            if original == s.PASSAGE and key == "skip":
                return "Review 2/2", original
            if original == s.CONTROL and key == "enter":
                return "Review 2/2", s.ACCEPTED
            edit = s.ACCEPTED if original == s.CONTROL else original.replace("allday", "all day.")
            return "1 fixed · 1 skipped", edit + (" " if problem == "edit" else "")

        driver.seed.side_effect = seed
        driver.press.side_effect = press
        driver.state.side_effect = state
        s.run_cases(driver, report)
        self.assertEqual(driver.press.call_args_list[0], call("fix", s.FIX_RESULT))
        events = (report.output / "events.jsonl").read_text().splitlines()
        self.events = [json.loads(line) for line in events]
        return report.rows

    def test_identical_short_controls_straddle_the_long_review(self):
        rows = self.attempt()
        self.assertEqual(self.actions, [
            ("review_before", s.CONTROL), "geometry", "review", "geometry", "enter", "skip", "undo",
            ("review_long", s.PASSAGE), "geometry", "review", "geometry", "skip", "enter", "undo",
            ("review_after", s.CONTROL), "geometry", "review", "geometry", "enter", "skip", "undo",
        ])
        self.assertEqual(rows["review"]["status"], "pass")

    def test_refusal_retains_geometry_and_never_sends_card_keys_or_undo(self):
        rows = self.attempt("refusal", "review_after")
        self.assertEqual(rows["review"]["status"], "fail")
        self.assertEqual(self.actions[-4:], [("review_after", s.CONTROL), "geometry", "review", "geometry"])
        samples = [e for e in self.events if "fixture_pt" in e]
        self.assertEqual([(e["case"], e["phase"]) for e in samples],
                         [(source, phase) for source in SOURCES for phase in ("before", "after")])
        self.assertEqual([e["fixture_pt"] for e in samples], [GEOMETRY] * 5 + [dict(GEOMETRY, caret=None)])

    def test_later_success_cannot_repair_a_refusal_wrong_edit_or_wrong_undo(self):
        for source in SOURCES:
            for fault in ("refusal", "edit", "undo"):
                with self.subTest(source=source, fault=fault):
                    rows = self.attempt(fault, source)
                    self.assertEqual(rows["review"]["status"], "fail")
                    self.assertIn(source, rows["review"]["detail"])
                    if fault == "undo":
                        self.assertIn(source, rows["undo"]["detail"])
                    self.assertEqual([(e["case"], e["status"]) for e in self.events
                                      if e["case"] in SOURCES and "status" in e],
                                     [(case, "fail" if case == source else "pass") for case in SOURCES])

    def test_focus_loss_after_a_refusal_preserves_the_failure_and_stops(self):
        with self.assertRaises(desktop.FocusLost):
            self.attempt("refusal_then_focus_loss", "review_before")
        self.assertEqual(self.report.rows["review"]["status"], "fail")
        self.assertEqual(self.actions, [("review_before", s.CONTROL), "geometry", "review", "geometry"])

    def test_focus_loss_during_measurement_stops_before_shortcut(self):
        with self.assertRaises(desktop.FocusLost):
            self.attempt("focus")
        self.assertEqual(self.actions, [("review_before", s.CONTROL), "geometry"])
