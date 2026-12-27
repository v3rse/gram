#!/usr/bin/env python3
"""Typing feel with Always-on (checklist 2.4). Run by scripts/check-chromium.sh, suite
"typing", inside the private session, with the typing page focused in Chromium.

Usage: typing-feel.py CONFIG SURFACE_LOG STATE_LOG

It types about 60 s of text with Always-on on and 60 s with it off, in alternating blocks of
15 s, so a slow machine affects both the same. Each word is one wtype call; short pauses
follow, and a longer one at the end of a sentence, so Always-on can finish a check and
show its capsule. The page
records when each key reaches the field (Date.now()) and shows the times in its title.

Key delay: when a key reached the field, minus when wtype was due to send it (its start,
plus the hold after the throwaway Shift tap, plus one key interval per earlier key). wtype's
own start-up is in every sample, on and off alike, so only the difference counts.

Limits (the check fails outside them):
  * no dropped or extra keys, with Always-on on or off;
  * Always-on on: p95 delay at most P95_MARGIN ms above Always-on off, and the worst delay
    at most MAX_MARGIN ms above the worst with Always-on off;
  * Always-on really ran: it read the field in every on block and never in an off block,
    and showed a "to fix" capsule at least once.
"""

import json
import os
import random
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

P95_MARGIN = 40
MAX_MARGIN = 250
BLOCK_SECONDS = 15
BLOCKS = ('off', 'on') * 4
KEY_MS = 60
HOLD_MS = 150
SETTLE_SECONDS = 2.5
# Long enough for the 700 ms pause, the read and a debug build's Correction engine.
SENTENCE_PAUSE = 3.0
SENTENCES = (
    'teh dog and recieve it.',
    'I will write a short note to my friend today.',
    'We can recieve teh parcel at noon.',
    'The weather is nice and the sky is clear.',
    'Please send teh report when you recieve it.',
)

def title():
    out = subprocess.run(['hyprctl', '-j', 'clients'], capture_output=True, text=True, check=True).stdout
    titles = [c.get('title', '') for c in json.loads(out)]
    return next((t for t in titles if t.startswith('T:')), ' | '.join(titles))


def field_state():
    """(length, arrival times) from the page title."""
    match = re.match(r'^T:(\d+):(\d+):([\d,]*):E', title())
    if not match:
        return None, []
    base = int(match[2])
    return int(match[1]), [base + int(t) for t in match[3].split(',') if t]


def always_on(config_path, enabled):
    config_path.write_text(f'[always_on]\nenabled = {"true" if enabled else "false"}\npause_ms = 700\n')


def log_lines(path):
    return path.read_text(errors='replace').splitlines() if path.exists() else []


def main(args):
    if len(args) != 3:
        print('Usage: typing-feel.py CONFIG SURFACE_LOG STATE_LOG', file=sys.stderr)
        return 2
    config_path, log_path, state_path = map(Path, args)
    # hyprctl must reach the private Hyprland only.
    if (not os.environ.get('HYPRLAND_INSTANCE_SIGNATURE')
            or not os.environ.get('XDG_RUNTIME_DIR', '').endswith('/runtime')):
        sys.exit('FAIL: typing-feel.py runs only inside scripts/lib/private-session.sh.')

    rng = random.Random(126)
    pauses = [rng.choice((0.3, 0.35, 0.45, 0.6, 0.9)) for _ in range(200)]
    expected = 0
    samples = {'on': [], 'off': []}
    dropped = {'on': 0, 'off': 0}
    capsules = {'on': [], 'off': []}
    checks = {'on': [], 'off': []}
    started = time.monotonic()
    for number, state in enumerate(BLOCKS, start=1):
        always_on(config_path, state == 'on')
        time.sleep(SETTLE_SECONDS)
        mark, state_mark = len(log_lines(log_path)), len(log_lines(state_path))
        block_end = time.monotonic() + BLOCK_SECONDS
        index = 0
        words = [(w, i == len(s.split()) - 1) for s in SENTENCES for i, w in enumerate(s.split())]
        while time.monotonic() < block_end:
            word, last = words[index % len(words)]
            text = word + ' '
            sent = time.time() * 1000
            subprocess.run(['wtype', '-k', 'Shift_L', '-s', str(HOLD_MS), '-d', str(KEY_MS), text], check=True)
            time.sleep(SENTENCE_PAUSE if last else pauses[index % len(pauses)])
            index += 1
            expected += len(text)
            deadline = time.monotonic() + 3
            length, times = field_state()
            while (length or 0) < expected and time.monotonic() < deadline:
                time.sleep(0.05)
                length, times = field_state()
            if length is None:
                print('FAIL: the page title shows no field state.')
                return 1
            if length != expected:
                dropped[state] += abs(expected - length)
                print(f'block {number} ({state}): field has {length} characters, expected {expected}')
                expected = length
                continue
            mine = times[-len(text):]
            samples[state] += [t - (sent + HOLD_MS + i * KEY_MS) for i, t in enumerate(mine)]
        shown = [line for line in log_lines(log_path)[mark:] if re.match(r'^surface: \d+ to fix', line)]
        reads = [line for line in log_lines(state_path)[state_mark:] if ' read flow=always_on ' in line]
        capsules[state].append(len(shown))
        checks[state].append(len(reads))
        print(f'block {number}: Always-on {state}, {index} words, {len(reads)} Always-on reads, '
              f'{len(shown)} "to fix" capsules', flush=True)

    print(f'typed for {time.monotonic() - started:.0f} s')
    problems = []
    stats = {}
    for state in ('off', 'on'):
        values = sorted(samples[state])
        if len(values) < 100:
            problems.append(f'only {len(values)} key delays measured with Always-on {state}')
            continue
        p95 = values[int(0.95 * (len(values) - 1))]
        stats[state] = (statistics.median(values), p95, values[-1])
        print(f'Always-on {state}: {len(values)} keys, delay median {stats[state][0]:.0f} ms, '
              f'p95 {p95:.0f} ms, max {values[-1]:.0f} ms, dropped or extra {dropped[state]}')
        if dropped[state]:
            problems.append(f'{dropped[state]} keys dropped or repeated with Always-on {state}')
    if 'on' in stats and 'off' in stats:
        if stats['on'][1] > stats['off'][1] + P95_MARGIN:
            problems.append(f'p95 delay {stats["on"][1]:.0f} ms with Always-on is more than '
                            f'{P95_MARGIN} ms above {stats["off"][1]:.0f} ms without')
        if stats['on'][2] > stats['off'][2] + MAX_MARGIN:
            problems.append(f'worst delay {stats["on"][2]:.0f} ms with Always-on is more than '
                            f'{MAX_MARGIN} ms above {stats["off"][2]:.0f} ms without')
    if any(n == 0 for n in checks['on']):
        problems.append(f'Always-on did not read the field in some on blocks: {checks["on"]}')
    if not sum(capsules['on']):
        problems.append('Always-on never finished a check: no "to fix" capsule appeared')
    if any(checks['off']) or any(capsules['off']):
        problems.append(f'Always-on ran while off: reads {checks["off"]}, capsules {capsules["off"]}')
    for problem in problems:
        print(f'FAIL: {problem}')
    if not problems:
        print('PASS: typing feel with Always-on is within its limits')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
