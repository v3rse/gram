# Desktop verification

Use the [operator guide](agents/gram-verify/SKILL.md) to run `scripts/gram-qa`.
A run covers one platform, one candidate build and one Local AI tier.
Choose Balanced for the first run. Keep Fast results separate.
A fixture is an editor that the test controls. Record the editor and how the action started.

## Feature map

Use the [WEB_PASSAGE sample](../crates/gram-macos/src/write.rs) with the blank line and curly apostrophe intact.

```text
Teh peoples jumps evertime their workin were they are staying.

i’ve been thinging about christmas allday
```

Use the [configured shortcuts](README.md#writing-in-another-app).
Start each independent check in a fresh draft. Record the visible field before and after each action.
Inspect the actual text even if the status card reports success.

| Case ID | Action and evidence needed for a pass |
| --- | --- |
| `setup` | Open Welcome in a fresh profile. At 100% and 125% scale, the sharing switch and label fit above the footer. Sharing starts off. Choose Balanced, go back and return. Confirm the choice persists, finish Practice and confirm the selected model is ready. For a Fast run record Fast instead. |
| `fix` | With no selection, press Fix once. Save both paragraphs **before pressing Fix again**. Inspect all corrections through the final `all day`. A partial first result fails even if the next press finishes it. |
| `repeat` | Press Fix again on that result. Compare both snapshots. No new corrections, duplicated words, lost punctuation or spacing changes are allowed. |
| `selection` | Put unchanged text on each side of the sample. Select only the sample. Fix must leave both boundaries and the surrounding text intact. |
| `review` | Open Review with several corrections. Use Shift+Enter on every step except the last. Press Enter once. Only the last correction appears. The editor gets no newline. |
| `rewrite` | Open Rewrite on the selection. The first Tab on the first opening must change tone. Wait for the new preview. Press Enter once. Only that preview replaces the selection, once. |
| `undo` | At the Undo cue, press Ctrl+Z on Linux or Cmd+Z on Mac. One press restores the original batch, blank line and punctuation. Repeat after Review and Rewrite when the cue appears. |
| `focus` | Watch the original field throughout each card. The caret stays in the field. No Tab, Enter or shortcut leaks into the draft. Stop if focus moves. |
| `append` | Add a new paragraph with a typo after a correction. Fix it once. Compare the earlier paragraphs, line breaks, spaces and final word. |
| `clean` | Use `The meeting starts at noon.` as a clean control. Fix leaves the field unchanged. |
| `meaning` | Compare Fix and each Rewrite with the original. Keep both clauses, names, facts and paragraph breaks. Reject invented details such as trains. Use `review` until someone resolves any doubt. |

Keep a screenshot or measurements for Welcome. For writing, keep a private observation of the key, focus, before and after text and preview where applicable.
Use only the public sample or synthetic controls. Do not copy personal content or capture other windows.

## Coverage

Every fixture attempt needs one `setup` row with editor `setup`. It also needs all ten writing rows for each editor on its platform.

| Platform | Candidate executable under `--build` | Required fixture editors |
| --- | --- | --- |
| Linux target directory with matching `addon/` | `release/gram` | `chromium` compose body, `electron` composer, `gecko` editor |
| macOS app bundle | `Contents/MacOS/gram` | `appkit` test document |

Use `kind=fixture` and `input=shortcut` for writing. Setup accepts the real app or fixture with controls or shortcuts.
Simulations, package smoke tests and CLI triggers cannot prove keyboard behavior.
Each attempt stands alone. A later pass cannot repair a failed or incomplete attempt.

### Signed-in apps

A person with an authorized test account can use an unsent disposable draft.
If no account is available, leave the app unverified.
Use all ten writing rows per editor. Do not send anything.
Stop before a key can reach the app's Send action.

| Editor ID | What to exercise |
| --- | --- |
| `slack` | Test the first Tab on the first Rewrite opening in the composer. |
| `gmail-chrome`, `gmail-zen` | Open a fresh compose body in each browser. Keep the signature outside the selection. Record each browser separately. |
| `discord` | Use a draft with two clauses, such as “We can walk home, or we can stay here.” Both choices must survive. Reject any added train journey. |
| `signal`, `whatsapp`, `t3` | Use each actual composer. Inspect the blank line and final word before a second Fix. A Lexical fixture only covers its fixture. |

For each supervised session, create a private directory with `results.json` and the referenced files.
Use the same schema as the driver, with `kind=app` and `input=shortcut`.
Record the observed version, executable digest and model. Use `pass` only after a person reviews the evidence.
Supply each directory with `--manual DIR`. Partial reports can cover different apps or different cases.
Keep failed and pending observations in the report.

Physical checks remain open even with complete app evidence.
A person must inspect real displays, scaling, the tray or menu bar, login, permission prompts and shortcut rebinding.
Use the [Linux](acceptance-checklist.md) and [macOS](macos-acceptance.md) checklists.

## Driver and report format

The runner calls `python3 scripts/qa/verify/PLATFORM/run.py --output DIR --build PATH --model TIER`.
Mac runs also require the explicit `--macos-isolated-session` flag. The runner forwards it only to the Mac driver.
Each attempt starts with an empty numbered directory. Write UTF-8 `DIR/results.json` even on partial runs.
This incomplete example shows a single unresolved observation.

```json
{
  "schema": 1,
  "platform": "linux",
  "version": "gram 1.0",
  "sha256": "<lowercase SHA-256 of the tested executable>",
  "model": "balanced",
  "cases": [
    {
      "id": "meaning", "editor": "chromium", "status": "review",
      "kind": "fixture", "input": "shortcut",
      "detail": "Compare the two clauses with the preview.",
      "evidence": ["observations/preview.txt"]
    }
  ]
}
```

Use each editor and case pair once per file. Extra cases cannot replace required ones.
Use `pass`, `fail`, `blocked`, `review` or `skip`. Only `pass` counts.
Use `fixture`, `app` or `simulation` for kind and `shortcut`, `cli` or `other` for input.
Every pass needs a nonempty evidence file under its directory. Use relative paths without links or parent components.
A blocked case can use an empty list. Explain the reason in `detail`.

The driver returns 0 for a complete pass, 1 for a failure and 2 for incomplete work.
The runner captures each exit code and fingerprints the results and evidence in `run.json`.
Keep the same checkout revision for collection and reporting.
The runner records the Git commit and fingerprints the paths and contents of the CLI, shared code and selected platform directory.
On Linux, this includes `scripts/lib/private-session.sh`.
Adding, removing, renaming or editing a helper invalidates the run. The runner excludes Python caches and the other platform directory.

The report rechecks the executable digest and all referenced evidence files.
On Linux, `run.json` also records separate SHA-256 digests for `addon/libgramaddon.so` and `addon/gram.conf`.
Both files must remain present and unchanged. The descriptor must point to the add-on in this build directory.
The driver and manual `sha256` fields still identify only the executable.
Fixture evidence must date from the attempt. Manual evidence must postdate the executable and, on Linux, both add-on files.

These checks cannot establish that an observation is true or that the whole package matches.
A person must still review the physical checks and verify the release package separately.

## Compare two builds

Run the same tier and platform with the same verification code. Use separate output directories and separate reports.
For example, set `old` and `new` to two Linux target directories.
Set `proof` to a private directory with their respective runs in `old` and `new`.
Append each build's own manual directories to its command if available.

```sh
old_status=0
new_status=0
scripts/gram-qa report --platform linux --model balanced --build "$old" "$proof/old" >"$proof/old.txt" || old_status=$?
scripts/gram-qa report --platform linux --model balanced --build "$new" "$proof/new" >"$proof/new.txt" || new_status=$?
printf 'old=%s new=%s\n' "$old_status" "$new_status"
{ diff -u "$proof/old.txt" "$proof/new.txt" || test "$?" -eq 1; } &&
  test "$old_status" -eq 0 && test "$new_status" -eq 0
```

Compare the same editor, attempt and case in both reports. Inspect the underlying observations for differences in text or layout.
Keep both exit codes. A small diff or matching failures cannot qualify either build.
