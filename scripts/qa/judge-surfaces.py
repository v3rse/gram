#!/usr/bin/env python3
"""Judge the surfaces screenshots against scripts/qa/surfaces-rubric.md.

Usage: judge-surfaces.py SHOTS_DIR [RUBRIC]

SHOTS_DIR holds the PNGs from scripts/check-surfaces.sh, named
MODE-BACKDROP-STEP-STATE.png. The script:

1. checks that every expected screenshot is there;
2. runs cheap pixel checks that are reliable on a plain backdrop;
3. writes contact-sheet.png into SHOTS_DIR;
4. asks the command in GRAM_QA_JUDGE about every animated screenshot, if one is set.

Exit status:
  0   PASS: every check and the judge passed.
  1   FAIL: a check or the judge found a new violation, a judge error, a missing
      screenshot, or a known failure that no longer happens.
  78  NEEDS REVIEW: the pixel checks found nothing new, but no judge is configured.
      Look at the contact sheet against the rubric.
  79  EXPECTED FAILURE: the only violations are known ones. The rubric's "Known failures"
      section lists them, one per line: - `RULE` on BACKDROP: why (#ISSUE).
Needs Python with Pillow. Reads only the screenshots; drives no desktop.
"""

import os
import re
import shlex
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

NEEDS_REVIEW = 78
EXPECTED_FAILURE = 79

SIZE = (520, 320)
# The line being typed, inside the backdrop (see the surfaces example).
LINE = (60, 60, 460, 92)
STATES = ('busy', 'streaming', 'ready', 'error', 'applied', 'review')
MODES = ('animated', 'reduced-motion')
BACKDROPS = ('white', 'black')
# Rules the pixel checks can find without a judge.
PIXEL_RULES = {'orb-disc', 'covers-line', 'inside'}
# A pixel belongs to a surface when it differs from the backdrop by this much.
INK = 12
# On white, the orb has a dark disc when this share of its box is darker than DARK there,
# unlit on black and not next to the mark. The dark disc before #137 covered 12%; the
# lighter disc with an outlined mark covers none.
DARK = 160
DARK_SHARE = 0.05
RULES = ('orb-disc', 'readable', 'covers-line', 'inside')
NAME = re.compile(r'^(?P<mode>animated|reduced-motion)-(?P<backdrop>white|black)-\d+-(?P<state>[a-z]+)\.png$')


def known_failures(rubric):
    """(rule, backdrop) -> issue, from the rubric's "Known failures" section."""
    known = {}
    section = re.search(r'^## Known failures\n(.*?)(?=^## |\Z)', rubric.read_text(), re.M | re.S)
    for line in (section[1] if section else '').splitlines():
        match = re.match(r'^- `(?P<rule>[a-z-]+)` on (?P<backdrop>white|black)\b.*?(?P<issue>#\d+)', line)
        if match:
            known[(match['rule'], match['backdrop'])] = match['issue']
    return known


def surface_mask(image, backdrop):
    plain = Image.new('RGB', image.size, backdrop)
    return ImageChops.difference(image, plain).convert('L').point(lambda n: 255 if n >= INK else 0)


def pixel_checks(path, backdrop, state, pair=None):
    """Returns a list of (rule, detail). PAIR is the same state on the other backdrop."""
    image = Image.open(path).convert('RGB')
    if image.size != SIZE:
        return [('inside', f'screenshot is {image.size[0]}x{image.size[1]}, not {SIZE[0]}x{SIZE[1]}')]
    mask = surface_mask(image, backdrop)
    bounds = mask.getbbox()
    if bounds is None:
        return [('inside', 'no surface is visible')]
    found = []
    left, top, right, bottom = bounds
    if left <= 0 or top <= 0 or right >= SIZE[0] or bottom >= SIZE[1]:
        found.append(('inside', f'surface pixels {bounds} touch the backdrop edge'))
    covered = mask.crop(LINE).getbbox()
    if covered is not None:
        x, y = LINE[0] + covered[0], LINE[1] + covered[1]
        found.append(('covers-line', f'surface pixels inside the typed line at {x},{y}'))
    if state == 'busy' and pair is not None:
        found += orb_checks(image, pair, bounds, backdrop)
    return found


def orb_checks(image, pair, bounds, backdrop):
    """The busy state shows the orb alone, so the surface bounds are the orb's box.

    The orb's mark is what shows on black. Pixels that are dark on white but unlit on black,
    and not next to the mark, belong to a disc or box behind the mark. Needs still frames (reduced motion), so the
    mark sits in the same place in both.
    """
    white, black = (image, pair) if backdrop == 'white' else (pair, image)
    white = white.convert('L').crop(bounds)
    black = black.convert('L').crop(bounds)
    area = white.width * white.height
    # The mark plus a one-pixel margin: an outline drawn around the mark is not a disc.
    mark = black.point(lambda n: 255 if n >= INK * 2 else 0).filter(ImageFilter.MaxFilter(3))
    behind = sum(1 for w, m in zip(white.tobytes(), mark.tobytes()) if w < DARK and not m)
    lit = sum(1 for b in black.tobytes() if b >= INK * 3)
    if backdrop == 'white' and behind / area >= DARK_SHARE:
        return [('orb-disc', f'{behind / area:.0%} of the orb box {bounds} is dark on white '
                             f'but unlit on black: a disc behind the mark')]
    if backdrop == 'black' and lit / area < 0.05:
        return [('orb-disc', f'the orb is nearly invisible on black ({lit / area:.0%} lit)')]
    return []


def contact_sheet(shots, out):
    cell_w, cell_h, label_h = SIZE[0] // 2, SIZE[1] // 2, 16
    cols = len(STATES)
    rows = sorted({(mode, backdrop) for mode, backdrop, _, _ in shots})
    sheet = Image.new('RGB', (cols * cell_w, max(1, len(rows)) * (cell_h + label_h)), '#808080')
    draw = ImageDraw.Draw(sheet)
    for r, key in enumerate(rows):
        for mode, backdrop, state, path in shots:
            if (mode, backdrop) != key:
                continue
            c = STATES.index(state)
            x, y = c * cell_w, r * (cell_h + label_h)
            sheet.paste(Image.open(path).convert('RGB').resize((cell_w, cell_h)), (x, y + label_h))
            draw.text((x + 4, y + 2), f'{mode} {backdrop} {state}', fill='#ffff00')
    sheet.save(out)


def ask_judge(judge, path, rubric, context):
    """Returns (violations, error). violations is a list of (rule, reason)."""
    try:
        done = subprocess.run([*shlex.split(judge), str(path), str(rubric), context],
                              capture_output=True, text=True, timeout=600, check=False)
    except (OSError, subprocess.TimeoutExpired) as err:
        return [], f'judge did not run: {err}'
    lines = [line.strip() for line in done.stdout.splitlines() if line.strip()]
    if done.returncode != 0:
        return [], f'judge exited with {done.returncode}: {done.stderr.strip()[-300:]}'
    if lines == ['PASS']:
        return [], None
    if 'PASS' in lines:
        return [], f'judge printed PASS with other lines: {lines[:3]!r}'
    violations = []
    for line in lines:
        match = re.match(r'^FAIL (?P<rule>[a-z-]+): ?(?P<reason>.*)$', line)
        if not match or match['rule'] not in RULES:
            return [], f'judge gave an answer outside the protocol: {line[:200]!r}'
        violations.append((match['rule'], match['reason']))
    if not violations:
        return [], 'judge printed nothing'
    return violations, None


def main():
    if len(sys.argv) not in (2, 3):
        print(__doc__.split('\n\n')[1], file=sys.stderr)
        return 2
    shots_dir = Path(sys.argv[1])
    rubric = Path(sys.argv[2] if len(sys.argv) == 3 else Path(__file__).with_name('surfaces-rubric.md'))
    KNOWN = known_failures(rubric)
    shots = []
    for path in sorted(shots_dir.glob('*.png')):
        match = NAME.match(path.name)
        if match and match['state'] in STATES:
            shots.append((match['mode'], match['backdrop'], match['state'], path))
    problems = []  # (rule, backdrop, where, detail)
    errors = []
    have = {(m, b, s) for m, b, s, _ in shots}
    missing = [f'{m}-{b}-{s}' for m in MODES for b in BACKDROPS for s in STATES if (m, b, s) not in have]
    if missing:
        errors.append(f'screenshots missing: {", ".join(missing)}')

    by_key = {(m, b, s): path for m, b, s, path in shots}
    for mode, backdrop, state, path in shots:
        other = by_key.get((mode, 'black' if backdrop == 'white' else 'white', state))
        pair = Image.open(other).convert('RGB') if other and mode == 'reduced-motion' else None
        for rule, detail in pixel_checks(path, backdrop, state, pair):
            problems.append((rule, backdrop, f'pixels {path.name}', detail))

    sheet = shots_dir / 'contact-sheet.png'
    if shots:
        contact_sheet(shots, sheet)
        print(f'Contact sheet: {sheet}')

    judge = os.environ.get('GRAM_QA_JUDGE', '').strip()
    if judge:
        for mode, backdrop, state, path in shots:
            if mode != 'animated':
                continue  # the reduced-motion frames hold the same layout
            context = f'state={state} backdrop={backdrop} mode={mode}'
            violations, error = ask_judge(judge, path, rubric, context)
            if error:
                errors.append(f'{path.name}: {error}')
            for rule, reason in violations:
                problems.append((rule, backdrop, f'judge {path.name}', reason))
            print(f'judge {path.name}: ' + ('error' if error else 'PASS' if not violations
                                             else ', '.join(rule for rule, _ in violations)))

    new = [p for p in problems if (p[0], p[1]) not in KNOWN]
    known_seen = {(p[0], p[1]) for p in problems if (p[0], p[1]) in KNOWN}
    # Without a judge, a known failure that only a judge can see cannot be seen to go away.
    gone = [key for key in KNOWN if key not in known_seen and (judge or key[0] in PIXEL_RULES)]

    for rule, backdrop, where, detail in problems:
        tag = f'expected ({KNOWN[(rule, backdrop)]})' if (rule, backdrop) in KNOWN else 'FAIL'
        print(f'{tag} {rule} on {backdrop}: {where}: {detail}')
    for error in errors:
        print(f'FAIL {error}')
    for rule, backdrop in gone:
        print(f'FAIL {rule} on {backdrop} no longer fails: if {KNOWN[(rule, backdrop)]} is fixed, '
              'remove it from "Known failures" in the rubric')

    if new or errors or gone or not shots:
        print('RESULT: FAIL')
        return 1
    if not judge:
        print(f'\nNo judge configured (GRAM_QA_JUDGE). Compare {sheet} with the rubric:\n')
        print(rubric.read_text())
        print('RESULT: NEEDS REVIEW')
        return NEEDS_REVIEW
    if known_seen:
        print('RESULT: EXPECTED FAILURE (' + ', '.join(sorted(set(KNOWN[k] for k in known_seen))) + ')')
        return EXPECTED_FAILURE
    print('RESULT: PASS')
    return 0


if __name__ == '__main__':
    sys.exit(main())
