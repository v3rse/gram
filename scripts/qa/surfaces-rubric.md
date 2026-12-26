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
| `orb-disc` | The orb is a luminous pixel orb with a soft halo and no hard dark box or dark disc on a white backdrop. On black, the orb and its halo stay clearly visible. |
| `readable` | The text in the capsule, the change list, the Review card (including its Accept, Skip, and Close buttons and their shortcuts) and the Rewrite card's tone picker is readable on white, black and busy backdrops, and in high contrast: dark enough on light chips and the Accept button, light enough on dark glass/cards and secondary buttons, and not faint. |
| `text-contrast` | Measured on rendered pixels over white, black and the busy backdrop, in light, dark and high contrast, every pop-up text region has a WCAG contrast ratio of at least 4.5:1. |
| `covers-line` | No surface covers the line being typed (x 60–460, y 60–92). Any field-facing shadow cut stays at or below 2% alpha. |
| `inside` | Every surface and its shadow stay fully inside the backdrop. Nothing is cut off at an edge. High contrast adds no outer shadow. |
| `glass` | Glass pop-ups show a frosted translucent edge, a thin light border, a top highlight, faint grain and a soft shadow cast away from the field with no dark seam in the 4 px gap above/below the change list. High contrast shows a solid card with clear borders and no shadow. |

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

With a configured judge, the case reports `EXPECTED FAILURE` if it finds only listed
violations and each entry still fails. If a listed pixel violation goes away, the case
fails even without a judge. Remove its entry from this section. Without a judge, a run
with no new or resolved pixel violations reports `NEEDS REVIEW`. Use one line per
known failure:

```text
- `RULE` on BACKDROP: why (#ISSUE)
```

None at the moment. The dark orb disc on white was lightened in #137 and replaced by a luminous pixel orb with a soft halo in #101.
