#!/usr/bin/env bash
# Capture the surfaces example on white and black in a private desktop.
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
states = ('idle', 'busy', 'streaming', 'idle', 'ready', 'idle', 'error', 'idle')


def capture():
    # Crop just the example's backdrop, in logical pixels at scale 1.
    png = subprocess.check_output(['grim', '-g', '40,40 520x320', '-'], timeout=5)
    return Image.open(io.BytesIO(png)).convert('RGB')


def visible(frame, backdrop, state):
    bounds = ImageChops.difference(frame, backdrop).point(lambda n: 255 if n >= 12 else 0).getbbox()
    if state == 'idle':
        return bounds is None
    if bounds is None:
        return False
    left, top, right, bottom = bounds
    width, height = right - left, bottom - top
    if state == 'busy':
        return 16 <= width <= 24 and 16 <= height <= 24
    if state == 'streaming':
        return width >= 200 and height >= 100
    return width >= 60 and 14 <= height <= 30


def check_fixture(mode, reduced):
    with subprocess.Popen([fixture, 'fixtures-step'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          env=dict(os.environ, GRAM_REDUCED_MOTION=str(int(reduced)))) as demo:
        try:
            for color in ('white', 'black'):
                backdrop = Image.new('RGB', (520, 320), color)
                for step, state in enumerate(states):
                    label = f'{mode} {color} {state}'
                    if not select.select([demo.stdout], [], [], 30)[0]:
                        raise RuntimeError(f'{label}: fixture did not announce its state')
                    if demo.stdout.readline().decode().strip() != f'{color}: {state}':
                        raise RuntimeError(f'{label}: fixture exited or announced a different state')
                    deadline = time.monotonic() + 10
                    while True:
                        frame = capture()
                        if visible(frame, backdrop, state) or time.monotonic() >= deadline:
                            break
                        time.sleep(0.1)
                    frame.save(Path(shots) / f'{mode}-{color}-{step}-{state}.png')
                    if not visible(frame, backdrop, state):
                        raise RuntimeError(f'{label}: expected pixels did not appear')
                    if state == 'busy':
                        # The renderer can blend the first frames as the layer appears.
                        # Sample the busy orb once that initial transition has settled.
                        time.sleep(0.6)
                        frame = capture()
                        changed = False
                        for _ in range(7):
                            time.sleep(0.17)
                            sample = capture()
                            if not visible(sample, backdrop, state):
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


for mode, reduced in (('animated', False), ('reduced-motion', True)):
    check_fixture(mode, reduced)
PY
ps_spawn python3 "$scratch/check-surfaces.py" "$3" "$shots"
wait "$PS_PID"
