# Surfaces rubric

The surfaces judge (`scripts/qa/judge-surfaces.py`) checks every screenshot from
`scripts/check-surfaces.sh` against these rules. Each rule has an ID. A judge that finds a
violation names the ID.

Each screenshot is one state of the `surfaces` example on a pure white or pure black
backdrop, 520 x 320 px. The backdrop stands for the app window. An imagined one-line field
sits at x 60, y 60, 400 x 32 px inside it: that is the line being typed. The field itself is
not drawn.

| ID | Rule |
| --- | --- |
| `orb-disc` | The orb is a luminous pixel orb with a soft halo and no hard dark box or dark disc on a white backdrop. On black, the orb and its halo stay clearly visible. |
| `readable` | The text in the capsule, the change list, the Review card and the Rewrite card's tone picker is readable on white and on black: dark enough on white, light enough on black, and not faint. |
| `covers-line` | No surface covers the line being typed (x 60–460, y 60–92). |
| `inside` | Every surface stays fully inside the backdrop. Nothing is cut off at an edge. |

## Judge protocol

`GRAM_QA_JUDGE` names a command. The judge script runs it once per screenshot as:

```sh
$GRAM_QA_JUDGE IMAGE RUBRIC CONTEXT
```

- `IMAGE` is the PNG path.
- `RUBRIC` is the path of this file.
- `CONTEXT` is one line, for example `state=busy backdrop=white mode=animated`.

The command prints a single line `PASS`, or one line per violation:
`FAIL <rule-id>: <reason>`. Any other output (including `PASS` with other lines), or a
non-zero exit, is a judge error, and the case fails.

## Known failures

A violation listed here is an expected failure: the case reports `EXPECTED FAILURE` while it
happens, and fails once it no longer happens, so the line gets removed. One line per known
failure, in this form:

```text
- `RULE` on BACKDROP: why (#ISSUE)
```

None at the moment. The dark orb disc on white was lightened in #137 and replaced by a luminous pixel orb with a soft halo in #101.
