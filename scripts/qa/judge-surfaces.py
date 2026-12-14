#!/usr/bin/env python3
"""Judge the surfaces screenshots against scripts/qa/surfaces-rubric.md.

Usage: judge-surfaces.py SHOTS_DIR [RUBRIC]

SHOTS_DIR holds the PNGs from scripts/check-surfaces.sh, named
MODE-BACKDROP-STEP-STATE.png. The script:

1. checks that every expected screenshot is there;
2. runs pixel checks across white, black, and busy backdrops (including WCAG >= 4.5:1
   text contrast, <= 2% shadow at the field-facing cut, no dark seam, and high-contrast
   solid-card bounds);
3. writes contact-sheet.png into SHOTS_DIR;
4. asks the command in GRAM_QA_JUDGE about every animated and high-contrast screenshot,
   if one is set.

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
STATES = ('busy', 'streaming', 'ready', 'error', 'applied', 'many', 'review')
MODES = ('animated', 'reduced-motion', 'high-contrast')
BACKDROPS = ('white', 'black', 'busy')
# Rules the pixel checks can find without a judge.
PIXEL_RULES = {'orb-disc', 'text-contrast', 'covers-line', 'inside', 'glass'}
# A pixel belongs to a surface when it differs from the backdrop by this much.
INK = 12
# On white, the orb has a dark disc when this share of its box is darker than DARK there,
# unlit on black and not next to the mark.
DARK = 160
DARK_SHARE = 0.05
MIN_CONTRAST = 4.5
MAX_FIELD_CUT_ALPHA = 0.02
RULES = ('orb-disc', 'readable', 'text-contrast', 'covers-line', 'inside', 'glass')
NAME = re.compile(
    r'^(?P<mode>animated|reduced-motion|high-contrast)-(?P<backdrop>white|black|busy)-\d+-(?P<state>[a-z]+)\.png$'
)

# Tight outer boxes for the surfaces example (before shadow margins).
SURFACE_BOXES = {
    'ready': (302, 94, 448, 116),
    'error': (135, 94, 448, 116),
    'applied': (80, 95, 460, 186),
    'many': (80, 95, 460, 282),
    'review': (66, 94, 460, 220),
    'streaming': (66, 94, 460, 260),
}

# Single-ink text regions inside each surface so muted, amber, arrow, and primary
# inks are each checked against their local surrounding background.
TEXT_REGIONS = {
    'ready': [('label', (324, 97, 442, 113))],
    'error': [('label', (158, 97, 442, 113))],
    'applied': [
        ('capsule', (258, 99, 416, 115)),
        ('row1_from', (86, 130, 112, 152)),
        ('row1_arrow', (114, 130, 128, 152)),
        ('row1_to', (130, 130, 168, 152)),
        ('row2_from', (86, 154, 136, 176)),
        ('row2_arrow', (137, 154, 149, 176)),
        ('row2_to', (150, 154, 210, 176)),
    ],
    'many': [
        ('capsule', (258, 99, 416, 115)),
        ('row1_from', (86, 130, 112, 152)),
        ('row1_to', (130, 130, 168, 152)),
        ('row2_from', (86, 154, 136, 176)),
        ('row2_to', (150, 154, 210, 176)),
        ('row3_from', (86, 178, 144, 200)),
        ('row3_to', (158, 178, 224, 200)),
        ('row4_from', (86, 202, 140, 224)),
        ('row4_to', (154, 202, 224, 224)),
        ('row5_from', (86, 226, 122, 248)),
        ('row5_to', (136, 226, 176, 248)),
        ('more', (86, 250, 152, 272)),
    ],
    'review': [
        ('header_title', (74, 100, 118, 118)),
        ('header_step', (126, 100, 156, 118)),
        ('change_from', (74, 120, 102, 144)),
        ('change_arrow', (103, 120, 119, 144)),
        ('change_to', (120, 120, 158, 144)),
        ('context_mark', (74, 146, 98, 164)),
        ('context_rest', (100, 146, 280, 164)),
        ('accept_label', (84, 188, 129, 208)),
        ('accept_key', (130, 188, 163, 208)),
        ('skip_label', (183, 188, 212, 208)),
        ('skip_key', (213, 188, 271, 208)),
        ('close_label', (369, 188, 407, 208)),
        ('close_key', (408, 188, 437, 208)),
    ],
    'streaming': [
        ('chip_selected', (78, 103, 192, 123)),
        ('chip_friendly', (204, 103, 314, 123)),
        ('chip_formal', (324, 103, 434, 123)),
        ('body', (78, 132, 320, 156)),
        ('hint', (78, 238, 300, 256)),
    ],
}


def known_failures(rubric):
    """(rule, backdrop) -> issue, from the rubric's "Known failures" section."""
    known = {}
    section = re.search(r'^## Known failures\n(.*?)(?=^## |\Z)', rubric.read_text(), re.M | re.S)
    for line in (section[1] if section else '').splitlines():
        match = re.match(r'^- `(?P<rule>[a-z-]+)` on (?P<backdrop>white|black|busy)\b.*?(?P<issue>#\d+)', line)
        if match:
            known[(match['rule'], match['backdrop'])] = match['issue']
    return known


def relative_luminance(rgb):
    def chan(v):
        v /= 255.0
        return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4

    return 0.2126 * chan(rgb[0]) + 0.7152 * chan(rgb[1]) + 0.0722 * chan(rgb[2])


def contrast_ratio(l1, l2):
    return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)


def measure_text_contrast(image, box):
    """Measure WCAG contrast between glyph cores and surrounding surface pixels."""
    x0, y0, x1, y1 = box
    lums = sorted(
        relative_luminance(image.getpixel((x, y)))
        for y in range(y0, y1)
        for x in range(x0, x1)
    )
    bg = lums[len(lums) // 2]
    max_d = max(abs(l - bg) for l in lums)
    if max_d < 0.02:
        return 1.0
    cores = sorted(l for l in lums if abs(l - bg) >= 0.6 * max_d)
    fg = cores[len(cores) // 2]
    return contrast_ratio(fg, bg)


def backdrop_image(backdrop, idles, mode):
    if backdrop in ('white', 'black'):
        return Image.new('RGB', SIZE, backdrop)
    path = idles.get((mode, 'busy'))
    return Image.open(path).convert('RGB') if path else None


def surface_mask(image, backdrop_img):
    return ImageChops.difference(image, backdrop_img).convert('L').point(lambda n: 255 if n >= INK else 0)


def pixel_checks(path, mode, backdrop, state, backdrop_img, pair=None):
    """Returns a list of (rule, detail). PAIR is the same state on the other plain backdrop."""
    image = Image.open(path).convert('RGB')
    if image.size != SIZE:
        return [('inside', f'screenshot is {image.size[0]}x{image.size[1]}, not {SIZE[0]}x{SIZE[1]}')]
    if backdrop_img is None:
        return [('inside', f'missing idle reference for {mode} {backdrop}')]
    mask = surface_mask(image, backdrop_img)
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

    if state in TEXT_REGIONS:
        for region_name, box in TEXT_REGIONS[state]:
            ratio = measure_text_contrast(image, box)
            if ratio < MIN_CONTRAST:
                found.append((
                    'text-contrast',
                    f'{region_name} contrast {ratio:.2f}:1 is below {MIN_CONTRAST:.1f}:1',
                ))

    if state in SURFACE_BOXES:
        el, et, er, eb = SURFACE_BOXES[state]
        if mode == 'high-contrast':
            # High contrast must draw a solid card with clear borders and NO outer shadow.
            if left < el - 2 or top < et - 2 or right > er + 2 or bottom > eb + 2:
                found.append(('glass', f'high-contrast {state} drew outside tight bounds {bounds}'))
        else:
            # On white, verify the field-facing cut stays <= 2% alpha (1 px above the pop-up,
            # excluding the orb halo at x=424..452 on applied/many).
            if backdrop == 'white':
                if state in ('applied', 'many'):
                    cut_y = et
                    xs = range(268, 424)
                else:
                    cut_y = et - 1
                    xs = range(el, er)
                min_rgb = min(min(image.getpixel((x, cut_y))) for x in xs)
                alpha = (255 - min_rgb) / 255.0
                if alpha > MAX_FIELD_CUT_ALPHA + 0.002:
                    found.append((
                        'covers-line',
                        f'field-facing cut at y={cut_y} has {alpha:.1%} shadow alpha (> 2%)',
                    ))
                if state in ('applied', 'many'):
                    # No dark seam in the 4 px gap between capsule (y=118) and change card (y=122).
                    gap_min = min(
                        min(image.getpixel((x, y)))
                        for y in range(118, 121)
                        for x in range(250, 420)
                    )
                    if (255 - gap_min) / 255.0 > 0.05:
                        found.append(('glass', f'dark seam in 4 px gap above change card (min RGB {gap_min})'))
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
    idles = {}
    for path in sorted(shots_dir.glob('*.png')):
        match = NAME.match(path.name)
        if not match:
            continue
        if match['state'] == 'idle' and path.name.endswith('-0-idle.png'):
            idles[(match['mode'], match['backdrop'])] = path
        elif match['state'] in STATES:
            shots.append((match['mode'], match['backdrop'], match['state'], path))
    problems = []  # (rule, backdrop, where, detail)
    errors = []
    have = {(m, b, s) for m, b, s, _ in shots}
    missing = [f'{m}-{b}-{s}' for m in MODES for b in BACKDROPS for s in STATES if (m, b, s) not in have]
    if missing:
        errors.append(f'screenshots missing: {", ".join(missing)}')

    by_key = {(m, b, s): path for m, b, s, path in shots}
    for mode, backdrop, state, path in shots:
        other_name = 'black' if backdrop == 'white' else 'white'
        other = by_key.get((mode, other_name, state)) if backdrop in ('white', 'black') else None
        pair = Image.open(other).convert('RGB') if other and mode == 'reduced-motion' else None
        bg_img = backdrop_image(backdrop, idles, mode)
        for rule, detail in pixel_checks(path, mode, backdrop, state, bg_img, pair):
            problems.append((rule, backdrop, f'pixels {path.name}', detail))

    sheet = shots_dir / 'contact-sheet.png'
    if shots:
        contact_sheet(shots, sheet)
        print(f'Contact sheet: {sheet}')

    judge = os.environ.get('GRAM_QA_JUDGE', '').strip()
    if judge:
        for mode, backdrop, state, path in shots:
            if mode == 'reduced-motion':
                continue  # reduced-motion holds the same layout and colours as animated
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
