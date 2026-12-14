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
MODES = ('animated', 'reduced-motion', 'high-contrast')
BACKDROPS = ('white', 'black', 'busy')


def make_backdrop(backdrop):
    if backdrop != 'busy':
        return Image.new('RGB', (520, 320), backdrop)
    image = Image.new('RGB', (520, 320))
    draw = ImageDraw.Draw(image)
    for x in range(520):
        color = (250 - x // 5, 170 + (x % 60), 140 + x // 5)
        draw.line([(x, 0), (x, 319)], fill=color)
    return image


def draw_set(out, disc=True, cover_line=False, drop=None, low_contrast=None,
             cut_alpha=0.0, hc_shadow=False, seam=False):
    """One screenshot per mode, backdrop and state, like check-surfaces.sh saves them."""
    for mode in MODES:
        for backdrop in BACKDROPS:
            base = make_backdrop(backdrop)
            base.save(Path(out) / f'{mode}-{backdrop}-0-idle.png')
            for step, state in enumerate(STATES, start=1):
                if drop == (mode, backdrop, state):
                    continue
                image = base.copy()
                draw = ImageDraw.Draw(image)
                if state == 'busy':
                    if disc and backdrop == 'white':
                        draw.ellipse((428, 95, 447, 114), fill='#404040')
                    draw.rectangle((436, 97, 439, 112), fill='#909090' if backdrop == 'white' else '#a0a0a0')
                    draw.rectangle((430, 103, 445, 106), fill='#909090' if backdrop == 'white' else '#a0a0a0')
                else:
                    fg = '#555c68' if low_contrast == (mode, backdrop, state) else '#f5f8ff'
                    bg = '#11151d' if mode == 'high-contrast' else '#1a202c'
                    outline = '#ffffff' if mode == 'high-contrast' else '#6c7688'
                    shift = -24 if cover_line else 0
                    if state == 'ready':
                        draw.rounded_rectangle((302, 94 + shift, 448, 116 + shift), 11, fill=bg, outline=outline)
                        draw.text((328, 98), '2 to fix', fill=fg)
                    elif state == 'error':
                        draw.rounded_rectangle((135, 94 + shift, 448, 116 + shift), 11, fill=bg, outline=outline)
                        draw.text((162, 98), 'Error retry', fill=fg)
                    elif state == 'applied':
                        draw.rounded_rectangle((248, 96 + shift, 422, 117 + shift), 11, fill=bg, outline=outline)
                        draw.text((262, 100), '2 fixed', fill=fg)
                        if seam and backdrop == 'white':
                            draw.rectangle((260, 119, 410, 120), fill='#808080')
                        draw.rounded_rectangle((80, 122, 460, 186), 10, fill=bg, outline=outline)
                        draw.text((92, 134), 'teh -> The', fill=fg)
                        draw.text((92, 158), 'recieve -> receive', fill=fg)
                    elif state == 'review':
                        draw.rounded_rectangle((66, 94 + shift, 460, 208 + shift), 10, fill=bg, outline=outline)
                        draw.text((80, 102), 'Review 1/2', fill=fg)
                        draw.text((80, 124), 'teh -> The', fill=fg)
                        draw.text((80, 150), 'teh dog', fill=fg)
                        draw.text((80, 188), 'Enter accept', fill=fg)
                    elif state == 'streaming':
                        draw.rounded_rectangle((66, 94 + shift, 460, 260 + shift), 10, fill=bg, outline=outline)
                        draw.rounded_rectangle((78, 102, 194, 124), 11, fill='#b3c7e6')
                        draw.text((100, 106), 'Concise', fill='#11151d')
                        draw.rounded_rectangle((202, 102, 316, 124), 11, fill='#283040')
                        draw.text((224, 106), 'Friendly', fill=fg)
                        draw.rounded_rectangle((322, 102, 436, 124), 11, fill='#283040')
                        draw.text((344, 106), 'Formal', fill=fg)
                        draw.text((80, 136), 'A shorter sentence is', fill=fg)
                        draw.text((80, 240), 'Tab next Tone', fill=fg)
                    if cut_alpha > 0.0 and backdrop == 'white' and state in ('ready', 'review'):
                        v = max(0, int(round(255 * (1.0 - cut_alpha))))
                        draw.line([(310, 93), (420, 93)], fill=(v, v, v))
                    if hc_shadow and mode == 'high-contrast' and state == 'review':
                        draw.rectangle((66, 210, 460, 218), fill='#909090')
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

    def test_low_text_contrast_on_busy_fails_without_a_judge(self):
        for target in (('animated', 'busy', 'review'), ('high-contrast', 'busy', 'ready')):
            with tempfile.TemporaryDirectory() as tmp:
                draw_set(tmp, disc=False, low_contrast=target)
                code, out = self.run_judge(tmp, known=False)
                self.assertEqual(code, 1, out)
                self.assertIn('FAIL text-contrast on busy', out)

    def test_field_cut_alpha_over_two_percent_fails_without_a_judge(self):
        draw_set(self.dir, disc=False, cut_alpha=0.05)
        code, out = self.run_judge(self.dir, known=False)
        self.assertEqual(code, 1, out)
        self.assertIn('FAIL covers-line on white', out)
        self.assertIn('> 2%', out)

    def test_high_contrast_outer_shadow_fails_without_a_judge(self):
        draw_set(self.dir, disc=False, hc_shadow=True)
        code, out = self.run_judge(self.dir, known=False)
        self.assertEqual(code, 1, out)
        self.assertIn('FAIL glass', out)
        self.assertIn('high-contrast', out)

    def test_dark_seam_above_change_card_fails_without_a_judge(self):
        draw_set(self.dir, disc=False, seam=True)
        code, out = self.run_judge(self.dir, known=False)
        self.assertEqual(code, 1, out)
        self.assertIn('FAIL glass on white', out)
        self.assertIn('dark seam', out)


if __name__ == '__main__':
    unittest.main()
