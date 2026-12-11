#!/usr/bin/env python3
"""Self-test for judge-surfaces.py: it must never report PASS by mistake.

Run: python3 scripts/qa/test-judge-surfaces.py
Draws synthetic screenshots in a temporary directory and runs the judge with fake
judge commands. Needs Python with Pillow. Drives no desktop.
"""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
JUDGE = HERE / 'judge-surfaces.py'
STATES = ('busy', 'streaming', 'ready', 'error', 'applied', 'review')


def draw_set(out, disc=True, cover_line=False, drop=None):
    """One screenshot per mode, backdrop and state, like check-surfaces.sh saves them."""
    for mode in ('animated', 'reduced-motion'):
        for backdrop in ('white', 'black'):
            ink = '#000' if backdrop == 'white' else '#fff'
            for step, state in enumerate(STATES, start=1):
                if drop == (mode, backdrop, state):
                    continue
                image = Image.new('RGB', (520, 320), backdrop)
                draw = ImageDraw.Draw(image)
                if state == 'busy':
                    if disc and backdrop == 'white':
                        draw.ellipse((428, 95, 447, 114), fill='#404040')
                    draw.rectangle((436, 97, 439, 112), fill='#909090' if backdrop == 'white' else '#a0a0a0')
                    draw.rectangle((430, 103, 445, 106), fill='#909090' if backdrop == 'white' else '#a0a0a0')
                else:
                    top = 70 if cover_line else 94
                    draw.rounded_rectangle((80, top, 459, 183), 8, outline=ink, fill=backdrop)
                    draw.text((96, 110), 'teh -> The', fill=ink)
                image.save(Path(out) / f'{mode}-{backdrop}-{step}-{state}.png')


def fake_judge(directory, script):
    path = Path(directory) / 'judge.sh'
    path.write_text('#!/bin/sh\n' + script + '\n')
    path.chmod(0o755)
    return str(path)


class JudgeTest(unittest.TestCase):
    def run_judge(self, shots, judge=None, known=True, extra=''):
        """KNOWN lists the dark disc on white as a known failure, as the rubric did before #137."""
        env = dict(os.environ)
        env.pop('GRAM_QA_JUDGE', None)
        if judge:
            env['GRAM_QA_JUDGE'] = judge
        rubric = (HERE / 'surfaces-rubric.md').read_text()
        if known:
            extra = '- `orb-disc` on white: dark disc (#101)\n' + extra
        rubric = rubric.replace('## Known failures\n', '## Known failures\n\n' + extra)
        path = Path(self.dir) / 'rubric.md'
        path.write_text(rubric)
        done = subprocess.run([sys.executable, str(JUDGE), shots, str(path)], capture_output=True, text=True,
                              env=env, check=False)
        return done.returncode, done.stdout

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name

    def tearDown(self):
        self.tmp.cleanup()

    def test_empty_directory_fails(self):
        self.assertEqual(self.run_judge(self.dir)[0], 1)

    def test_missing_screenshot_fails(self):
        draw_set(self.dir, drop=('animated', 'black', 'review'))
        code, out = self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS'))
        self.assertEqual(code, 1, out)
        self.assertIn('screenshots missing', out)

    def test_no_judge_needs_review(self):
        draw_set(self.dir)
        code, out = self.run_judge(self.dir)
        self.assertEqual(code, 78, out)
        self.assertIn('expected (#101) orb-disc on white', out)
        self.assertTrue((Path(self.dir) / 'contact-sheet.png').exists())

    def test_known_disc_is_an_expected_failure(self):
        draw_set(self.dir)
        code, out = self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS'))
        self.assertEqual(code, 79, out)

    def test_judge_violation_fails(self):
        draw_set(self.dir)
        judge = fake_judge(self.dir, 'case "$3" in *review*) echo "FAIL readable: faint text";; *) echo PASS;; esac')
        code, out = self.run_judge(self.dir, judge)
        self.assertEqual(code, 1, out)
        self.assertIn('FAIL readable', out)

    def test_judge_error_fails(self):
        draw_set(self.dir)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'exit 3'))[0], 1)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'echo looks fine'))[0], 1)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'echo "FAIL made-up: x"'))[0], 1)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'true'))[0], 1)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS; echo "FAIL readable: x"'))[0], 1)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS; echo debug chatter'))[0], 1)

    def test_judge_only_known_failure_needs_review_without_a_judge(self):
        draw_set(self.dir, disc=False)
        code, out = self.run_judge(self.dir, known=False, extra='- `readable` on black: faint (#999)\n')
        self.assertEqual(code, 78, out)

    def test_covered_line_fails_without_a_judge(self):
        draw_set(self.dir, cover_line=True)
        code, out = self.run_judge(self.dir)
        self.assertEqual(code, 1, out)
        self.assertIn('covers-line', out)

    def test_clean_set_passes_only_with_a_judge(self):
        draw_set(self.dir, disc=False)
        self.assertEqual(self.run_judge(self.dir, known=False)[0], 78)
        self.assertEqual(self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS'), known=False)[0], 0)

    def test_dark_disc_fails_when_not_known(self):
        draw_set(self.dir)
        code, out = self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS'), known=False)
        self.assertEqual(code, 1, out)
        self.assertIn('FAIL orb-disc on white', out)

    def test_fixed_disc_asks_to_drop_the_expectation(self):
        draw_set(self.dir, disc=False)
        code, out = self.run_judge(self.dir, fake_judge(self.dir, 'echo PASS'))
        self.assertEqual(code, 1, out)
        self.assertIn('no longer fails', out)


if __name__ == '__main__':
    unittest.main()
