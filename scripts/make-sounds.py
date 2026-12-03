#!/usr/bin/env python3
"""Synthesize gram's three sounds from scratch: start, done and error.

Standard library only. The sounds are plain sine tones with a quick fade in and an
exponential fade out; no recording or third-party sample is used. Run it from the repo root:

    python3 scripts/make-sounds.py

The output is deterministic, so the committed WAV files match what this script writes.
gram's sounds are original works under the repository's Apache-2.0 licence.
"""

import math
import struct
import wave
from pathlib import Path

RATE = 48_000
PEAK = 0.28  # Quiet on purpose: these are cues, not alerts.
OUT = Path(__file__).resolve().parent.parent / "crates/gram/assets/sounds"


def tone(start_hz, end_hz, seconds, decay, harmonics=((1, 1.0),), offset=0.0):
    """One sine note that glides from start_hz to end_hz, as (offset, samples)."""
    count = int(seconds * RATE)
    phase = 0.0
    samples = []
    for i in range(count):
        t = i / RATE
        hz = start_hz + (end_hz - start_hz) * (i / count)
        phase += 2 * math.pi * hz / RATE
        value = sum(weight * math.sin(phase * multiple) for multiple, weight in harmonics)
        attack = min(1.0, t / 0.004)
        release = min(1.0, (seconds - t) / 0.012)
        samples.append(value * attack * release * math.exp(-t * decay))
    return offset, samples


def mix(notes):
    length = max(int((offset) * RATE) + len(samples) for offset, samples in notes)
    track = [0.0] * length
    for offset, samples in notes:
        start = int(offset * RATE)
        for i, sample in enumerate(samples):
            track[start + i] += sample
    top = max(abs(sample) for sample in track)
    return [sample / top * PEAK for sample in track]


SOUNDS = {
    # A small upward blip: work has begun.
    "start": mix([tone(620, 840, 0.09, 18)]),
    # Two bright notes, the second higher: the text is fixed.
    "done": mix(
        [
            tone(784, 784, 0.16, 16, ((1, 1.0), (2, 0.25)), 0.0),
            tone(1175, 1175, 0.22, 14, ((1, 1.0), (2, 0.2)), 0.075),
        ]
    ),
    # A short low drop with no bright edge: something went wrong, calmly.
    "error": mix([tone(247, 175, 0.2, 9, ((1, 1.0), (3, 0.15)))]),
}


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    for name, samples in SOUNDS.items():
        with wave.open(str(OUT / f"{name}.wav"), "wb") as out:
            out.setnchannels(1)
            out.setsampwidth(2)
            out.setframerate(RATE)
            out.writeframes(b"".join(struct.pack("<h", round(s * 32767)) for s in samples))


if __name__ == "__main__":
    main()
