# Review

Review shows one Correction at a time. The user accepts or skips each one, and focus never leaves the field.

Start it with the Review shortcut (`Super+Shift+.` by default, see [config.md](config.md#shortcuts-hotkeys)), which runs `gram trigger review`. The daemon runs the same Correction pipeline as Fix on the selection, or on the whole field (so [Protected text](config.md) and the [negation guard](rewrite.md#negation-and-intent-guard) apply identically). Review changes nothing until the user accepts a step.

## What the user sees

* A warm capsule reads "Review i/N".
* The card shows `from → to`, a line of context, one dot per step and the keys. The dots are green for accepted, dim for skipped and warm for the current step.
* Review needs the card. If the field has no room for it, or gram cannot place the field, Review shows "No room for the Review card" and the keys stay with the app.

## Keys

| Where gram can catch keys in the field | Key | Effect |
|---|---|---|
| Yes (GTK, Chromium, Electron, Firefox, Qt6) | `Enter` | Accept. The Correction lands in the field at once. |
| | `Shift+Enter` | Skip. |
| | `Esc` | Stop. What was accepted stays and nothing else changes. |
| No (for example a Qt5 field) | The Fix shortcut (`Super+.` by default) | Accept. |
| | The Review shortcut (`Super+Shift+.` by default) | Skip. The card shows these keys. |

Where gram cannot catch keys, `Esc` goes to the app. Review ends by itself after a minute of no answer, or when focus leaves the field.

The core asks the platform whether keys can be caught in this field (`can_catch_keys`) and then arms them. If arming fails, Review uses the trigger keys. The card always shows the keys that work.

Other presses of the trigger keys follow the usual rule: where keys are caught, the Fix shortcut starts a Fix and the Review shortcut starts Review again, and either cancels the Review that is open.

## Key lease

The add-on catches keys only while a gram surface is open, and only with a deadline. Review arms `Enter`, `Shift+Enter` and `Esc` for 60 s and arms them again, for a fresh 60 s, after every accept or skip. If the daemon stalls, the add-on lets the keys go to the app when the deadline passes. While the busy orb shows, Review arms `Esc` alone on the same lease.

gram shows each card first. It catches `Enter` and `Shift+Enter` only after the shell reports that card drawn and presented (`Command::ReviewDrawn`), so no key answers a card that is not on screen yet. A card that replaces another waits for its own report; until then `Enter` and `Shift+Enter` do nothing. (GRAM-36's Rewrite pages use the same idea with `RewriteDrawn`; the two should share one type once both are merged.) The 60 s lease is the life of the card. A key or trigger that arrives at or after the deadline is handled as if the timer had fired first: the card is gone, so the key answers nothing. A press of the Fix shortcut that arrives then starts a fresh Fix: the old card is cleared without an Idle surface, so the waiting `gram trigger fix` is answered by the new Fix and not by the old card's dismissal.

If focus moves while a card is prepared, Review ends without a card. Where the trigger keys answer the card, a trigger rechecks that the field still has focus before it answers, because a queued trigger can reach the core before the focus event does.

If the focus moves to another field while Review reads and checks the text, gram drops the card and shows nothing. It looks at what holds focus before it shows the card, so a focus event from another object in the same window does not cancel the check.

After the last step the keys become `Ctrl+Z` and `Esc` for 4 s, as for Apply-and-undo.

## Writing and undo

* Each accepted step is its own guarded replace. gram checks that the field still holds the text it last wrote, writes, then moves later ranges by the length change.
* If the field changed meanwhile, gram writes nothing, shows "Text changed. Press again." and ends Review. What was accepted before stays.
* At the end the Apply card lists only the accepted changes, as "N fixed · M skipped", with the capsule adding "· Ctrl+Z undo" while gram holds that key. Where gram cannot catch keys, the capsule shows only the outcome. If every step was skipped, gram says "No changes · M skipped".
* `Ctrl+Z` within 4 s puts the original text back over the span the accepted steps cover, in one guarded replace, and leaves everything outside it alone.
* `Esc` stops at once and shows no Apply card. What was accepted stays; the app's own undo applies.

## Steps and dependent Corrections

A step is one Correction, except that an article change (`a` ↔ `an`, in any case, not a change of case alone) and the Correction that rewrites the word right after it (only whitespace between, both sides a word) are one step, written as one replace. A comma deletion or a capital-only change next to an article stays its own step. See `docs/review-dependencies.md` for why, and for what the tests on real engine output found.

## Tests

* Core seam: `crates/gram-core/tests/review.rs`.
* Dependent Corrections on real examples (needs the pinned model, see `docs/correction-benchmark.md`): `cargo test --release -p gram-spelling --test review_dependencies -- --ignored --nocapture`.
* Live: `scripts/check-review.sh target/debug/gram target/addon` (needs `labwc` as the private parent compositor).

## Live acceptance

`scripts/check-review.sh` is unrun at this head: it needs a private parent compositor (`labwc`) that was not available when it was last changed. It runs on `scripts/lib/private-session.sh` (the GRAM-32 helper, copied unchanged). In the Chromium case the page copies the keys it received and whether the textarea has focus into the window title, so the check reads real evidence from the browser.

Pending, to run on the user's laptop: the GTK3, Chromium and Qt5 (fallback) cases of the script, the Firefox case (GRAM-48; no fixture here), and a look at the card and capsule on a real screen ("1 fixed · 1 skipped" must fit its capsule).
