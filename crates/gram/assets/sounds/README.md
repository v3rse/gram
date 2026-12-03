# gram's sounds

`start.wav`, `done.wav` and `error.wav` are original. `scripts/make-sounds.py` makes them from
sine tones in plain Python: no recording, sample pack or other app's sound is used, and nothing
here is taken from Hex, Handy or Superwhisper. Run `python3 scripts/make-sounds.py` to make
them again; the output is the same every time.

Licence: Apache-2.0, the same as gram (see `LICENSE`). Copyright 2026 the gram authors.
The third-party licence file needs no entry for them: nothing in them is third-party.

| File | Moment | Sound |
|---|---|---|
| `start.wav` | The busy strip opens on a Fix | A short rising blip (90 ms) |
| `done.wav` | Corrections are applied | Two bright notes, the second higher (295 ms) |
| `error.wav` | A Fix fails (the error capsule) | A short low drop (200 ms) |

Notices ("Nothing to fix", "Text changed", "Off in KeePassXC") are silent.
