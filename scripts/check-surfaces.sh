#!/usr/bin/env bash
# Capture the surfaces example on white, black, and busy backdrops in a private desktop.
# Needs Hyprland, a headless labwc parent, grim and Python with Pillow.
set -euo pipefail
source "$(dirname "$(realpath -- "${BASH_SOURCE[0]}")")/lib/private-session.sh"

if [[ ${1:-} != --inside ]]; then
    fixture=$(realpath -- "${1:-target/debug/examples/surfaces}")
    [[ -x $fixture ]] || ps_fail 'Build the fixture with cargo build --locked -p gram-shell --example surfaces.'
    if ! command -v grim >/dev/null || ! python3 -c 'import PIL' >/dev/null 2>&1; then
        echo 'SKIP: Surface screenshots need grim and Python with Pillow.'
        exit 77
    fi
    shots=$(realpath -- "${2:-target}")
    ps_enter "$(realpath -- "${BASH_SOURCE[0]}")" "$fixture" "$shots"
fi
scratch=$2
ps_begin "$scratch"
export HOME="$scratch/home" XDG_CONFIG_DIRS="$XDG_CONFIG_HOME"
mkdir -p "$HOME"
shots=$(mktemp -d "$4/surfaces-XXXXXX")
printf 'Screenshots: %s\n' "$shots"

cat >"$scratch/hyprland.lua" <<'LUA'
hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })
hl.monitor({ output = "WAYLAND-1", disabled = true })
hl.config({
  animations = { enabled = false },
  xwayland = { enabled = false },
  ecosystem = { no_update_news = true, no_donation_nag = true },
})
LUA
ps_start_hyprland "$scratch/hyprland.lua"
ps_create_outputs 1

cat >"$scratch/check-surfaces.py" <<'PY'
import io
import os
from pathlib import Path
import select
import subprocess
import sys
import time

from PIL import Image, ImageChops

fixture, shots = sys.argv[1:]
states = ('idle', 'busy', 'streaming', 'idle', 'ready', 'idle', 'error', 'idle',
          'applied', 'idle', 'many', 'idle', 'review', 'idle')
# Edges within the example's backdrop crop at scale 1. A four-pixel tolerance
# allows for antialiasing while keeping each surface at its full size and position.
expected_bounds = {
    'busy': (425, 92, 451, 118),
    'streaming': (66, 94, 460, 260),
    'ready': (302, 94, 448, 116),
    'error': (135, 94, 448, 116),
    'applied': (80, 95, 460, 186),
    'many': (80, 95, 460, 282),
    'review': (66, 94, 460, 208),
}


def capture():
    # Crop just the example's backdrop, in logical pixels at scale 1.
    png = subprocess.check_output(['grim', '-g', '40,40 520x320', '-'], timeout=5)
    return Image.open(io.BytesIO(png)).convert('RGB')


def visible(frame, backdrop, state, high_contrast=False):
    contrast = ImageChops.difference(frame, backdrop)
    bounds = contrast.point(lambda n: 255 if n >= 12 else 0).getbbox()
    if state == 'idle':
        return bounds is None
    expected = expected_bounds[state]
    if bounds is None:
        return False
    if state == 'busy' or high_contrast:
        if any(abs(actual - wanted) > 4 for actual, wanted in zip(bounds, expected)):
            return False
    else:
        # Glass surfaces cast a small shadow away from the field (<= 12 px sides, <= 17 px
        # below, 0 px above). On black the shadow blends in; on white/busy it widens bounds
        # within those margins without ever crossing onto the typed line (y <= 92).
        l, t, r, b = bounds
        el, et, er, eb = expected
        if not (el - 14 <= l <= el + 4 and et - 2 <= t <= et + 4
                and er - 4 <= r <= er + 14 and eb - 4 <= b <= eb + 19):
            return False
    if state in ('ready', 'error'):
        # A capsule fills its middle. Scattered glyphs can have the same outer bounds.
        left, top, right, bottom = expected
        center = (top + bottom) // 2
        strip = contrast.crop((left + 6, center, right - 6, center + 1)).convert('L')
        return sum(strip.histogram()[12:]) >= strip.width * 0.75
    return True


def check_fixture(mode, reduced, high_contrast):
    env = dict(os.environ,
               GRAM_REDUCED_MOTION=str(int(reduced)),
               GRAM_HIGH_CONTRAST=str(int(high_contrast)))
    with subprocess.Popen([fixture, 'fixtures-step'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          env=env) as demo:
        try:
            for color in ('white', 'black', 'busy'):
                backdrop = Image.new('RGB', (520, 320), color) if color in ('white', 'black') else None
                for step, state in enumerate(states):
                    label = f'{mode} {color} {state}'
                    if not select.select([demo.stdout], [], [], 30)[0]:
                        raise RuntimeError(f'{label}: fixture did not announce its state')
                    if demo.stdout.readline().decode().strip() != f'{color}: {state}':
                        raise RuntimeError(f'{label}: fixture exited or announced a different state')
                    if backdrop is None:
                        deadline = time.monotonic() + 10
                        prev = None
                        while True:
                            frame = capture()
                            colourful = any(hi - lo >= 100 for lo, hi in frame.getextrema())
                            settled = prev is not None and ImageChops.difference(frame, prev).getbbox() is None
                            if (colourful and settled) or time.monotonic() >= deadline:
                                backdrop = frame
                                break
                            prev = frame
                            time.sleep(0.15)
                    else:
                        deadline = time.monotonic() + 10
                        while True:
                            frame = capture()
                            if visible(frame, backdrop, state, high_contrast) or time.monotonic() >= deadline:
                                break
                            time.sleep(0.1)
                        # The first matching bounds can still be part of an entrance.
                        # Check and save a later frame while the fixture holds the state.
                        if state != 'idle':
                            time.sleep(0.6)
                            frame = capture()
                    frame.save(Path(shots) / f'{mode}-{color}-{step}-{state}.png')
                    if not visible(frame, backdrop, state, high_contrast):
                        found = ImageChops.difference(frame, backdrop).point(
                            lambda n: 255 if n >= 12 else 0).getbbox()
                        raise RuntimeError(f'{label}: expected pixels missing from the settled frame '
                                           f'(surface bounds {found}, expected {expected_bounds.get(state)})')
                    if state == 'busy':
                        changed = False
                        for _ in range(7):
                            time.sleep(0.17)
                            sample = capture()
                            if not visible(sample, backdrop, state, high_contrast):
                                raise RuntimeError(f'{label}: busy orb disappeared during sampling')
                            delta = ImageChops.difference(frame, sample)
                            changed |= any(high >= 4 for _, high in delta.getextrema())
                        if changed != (not reduced):
                            raise RuntimeError(f'{label}: orb motion did not match the setting')
                    demo.stdin.write(b'\n')
                    demo.stdin.flush()
                print(f'{mode} on {color}: PASS', flush=True)
            if demo.wait(timeout=10):
                raise RuntimeError(f'{mode}: fixture exited with {demo.returncode}')
        finally:
            if demo.poll() is None:
                demo.terminate()


for mode, reduced, high_contrast in (
    ('animated', False, False),
    ('reduced-motion', True, False),
    ('high-contrast', False, True),
):
    check_fixture(mode, reduced, high_contrast)
PY
ps_spawn python3 "$scratch/check-surfaces.py" "$3" "$shots"
wait "$PS_PID"
