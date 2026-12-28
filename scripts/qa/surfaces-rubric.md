# Surfaces rubric

The surfaces judge (`scripts/qa/judge-surfaces.py`) checks every screenshot from
`scripts/check-surfaces.sh` against these rules. Each rule has an ID. A judge that finds a
violation names the ID.

Each screenshot is one state of the `surfaces` example on a pure white, pure black, or busy
colourful backdrop, 520 x 320 px, in `animated`, `reduced-motion`, or `high-contrast` mode.
The backdrop stands for the app window. An imagined one-line field sits at x 60, y 60,
400 x 32 px inside it: that is the line being typed. The field itself is not drawn.

| ID | Rule |
| --- | --- |
| `orb-disc` | Cobalt has a luminous blue pixel grid, Graphite has a titanium lens and Ember has a crimson iris. Each orb stays visible on black. No dark disc or box sits behind the orb on white. |
| `readable` | The text in the capsule, the change list, the Review card (including its Accept, Skip, and Close buttons and their shortcuts) and the Rewrite card's tone picker is readable on white, black and busy backdrops, and in high contrast: dark enough on light chips and the Accept button, light enough on dark glass/cards and secondary buttons, and not faint. |
| `text-contrast` | Measured on rendered pixels over white, black and the busy backdrop, in light, dark and high contrast, every pop-up text region has a WCAG contrast ratio of at least 4.5:1. |
| `covers-line` | No surface covers the line being typed (x 60–460, y 60–92). Any field-facing shadow cut stays at or below 2% alpha. |
| `inside` | Every surface and its shadow stay fully inside the backdrop. Nothing is cut off at an edge. High contrast adds no outer shadow. |
| `glass` | Graphite and Ember use matte charcoal or black cards with a top hairline. Cobalt glass pop-ups show a frosted translucent edge, a thin light border, a top highlight, faint grain and a soft shadow cast away from the field with no dark seam in the 4 px gap above/below the change list. High contrast shows a solid card with clear borders and no shadow. |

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
