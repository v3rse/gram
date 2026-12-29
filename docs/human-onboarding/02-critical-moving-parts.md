# Level 2. Critical moving parts

[Reading map](README.md) · [First hour](01-first-hour.md) · [Next, subsystem playbooks](03-subsystem-deep-dives.md)

[Platform code](#two-places-to-put-platform-code) · [Privacy](#privacy-comes-before-text) · [Fix](#fix-and-apply-and-undo) · [Labs](#how-labs-changes-fix) · [Writes and Undo](#the-guarded-write-contract) · [Review](#review) · [Rewrite](#rewrite) · [Hints](#quiet-hints-and-live-spelling) · [Settings](#settings-onboarding-and-theme)

Follow one request through [daemon.rs](../../crates/gram/src/bin/gram/daemon.rs). Start at `run`, then `serve`.
The daemon creates `Core` with a platform, corrector and clock. It connects a rewriter, spelling, logs and other services.
`Core::run_with_routes` consumes commands. Its output drives both `shell.present` and pending command replies.

```text
CLI or shortcut → command → Core → SurfaceState → Rune draws a frame
                              ↑                        │
                              └── frame ID + action ───┘
```

A frame ID identifies a particular view of a card. Without it, a late click on the previous word can accept the next one.

## Two places to put platform code

| Question | Owner |
| --- | --- |
| Can Core read this field, locate it, watch it or change it? | [PlatformAdapter](../../crates/gram-core/src/platform.rs). Implement the same contract in [LinuxPlatform](../../crates/gram-linux/src/lib.rs) and [MacPlatform](../../crates/gram-macos/src/lib.rs). A test can substitute a fake. |
| How does the process connect, serve commands or stop? | The [host modules](../../crates/gram/src/host/mod.rs). [Desktop](../../crates/gram/src/host/desktop.rs) exposes matching operations such as `connect` and `serve_control` on each target. |

Keep operating system selection in the host. [The binary](../../crates/gram/src/bin/gram/) has feature, debug and test conditions, but no `target_os` forks.
For a change to drawing alone, stay in [gram-shell](../../crates/gram-shell/src/lib.rs).

## Privacy comes before text

Read [`lookup_field`](../../crates/gram-core/src/focus.rs) before adding any path into an editor.
A watch event says something changed. It contains no passage and grants no permission to read one.

```text
focused_app() → Blocklist → focus_for_app() or focus_for_repeat()
                  │                   │
               blocked                ├─ Mac: Secure Event Input, AX roles and parents
                  ↓                   └─ Linux: AT-SPI roles and parents
                 stop                 ↓
                         recheck returned app and password flag
                                      ↓
                             read() → TextSnapshot
                                      ↓
                          authorized action → guarded replace()
                                      ↓
                            confirmed changes → guarded Undo
```

1. Get the app identity without querying its field. A blocked app must receive no field probe, even to position a refusal notice.
2. On Mac, [the adapter](../../crates/gram-macos/src/adapter.rs) tests `IsSecureEventInputEnabled()` through [the system backend](../../crates/gram-macos/src/sys.rs). It inspects role, subrole and ancestors. On Linux, [AT-SPI](../../crates/gram-linux/src/atspi.rs) looks for a password ancestor even if the child looks ordinary.
3. Recheck the app because focus can move during lookup. Stop on a password field or uncertain identity. Only then read text.
4. Bind the snapshot to its `FieldId`. A second field with identical text is a different target. Recheck before writing.

> A filter that runs after `read()` already loses the privacy guarantee. Assert that the read never happened in [privacy tests](../../crates/gram-core/tests/privacy.rs).

## Fix and Apply-and-undo

```text
read_passage → selection or field window → corrector → finished part
                                                         │
        more parts ← advance offsets ← confirmed edits ← FixRun::write
                                              ↓
                                finish → one batch Undo
```

[`read_passage` and `take_part`](../../crates/gram-core/src/command.rs) use a nonempty selection when present.
The field window is the portion the adapter can safely read.
[Local AI](../../crates/gram/src/bin/gram/daemon/correctors.rs) checks sentences in order. The first finished Corrections can land while later sentences are pending.
[`FixRun`](../../crates/gram-core/src/correction_run.rs) converts passage offsets to field offsets and shifts later edits by the actual byte change.

A duplicate Fix on unchanged input can share the running result. During Undo it keeps the original deadline.
If gram catches Esc during the check, it stops further work. A started write must finish reporting what happened.
A placement or focus check can dismiss the view if the writer leaves the field.

### How Labs changes Fix

| Option | Difference to test |
| --- | --- |
| [Instant spelling-only Fix](../../crates/gram/src/spelling.rs) | Fix uses built-in spelling without a download. Review and Quiet hints keep their chosen engine. |
| [Peek before Fix](../../crates/gram-core/src/command/peek.rs) | Collect all parts before writing. The first request returns a preview count. The next Fix can apply the batch after the frame is visible for 250 ms. If the rows cannot fit, offer Review. |
| [Pre-checked checklist](../review.md#peek-before-fix) | Opens Peek independently. A toggle needs a fresh frame. Only checked rows apply. Keep linked edits together and refuse a truncated field. |
| [Click to revert](../../crates/gram-core/src/command/revert.rs) | With a full read, a visible row can undo its own change. Recalculate remaining ranges without extending the seven-second deadline. A truncated read keeps ordinary four-second Undo. |

Try the [stream and checklist cases](../../crates/gram-core/tests/correction_run.rs). Change the field between preview and acceptance. The old batch must never land.

## The guarded write contract

[`GuardedReplace`](../../crates/gram-core/src/platform.rs) binds edits to a field, expected snapshot and comparison rule.
Adapters recheck focus and security. A shortcut, captured key or matching frame alone cannot authorize a write.

- `Snapshot` protects the first Fix write, first Review acceptance and Rewrite. Compare text and selection. Linux also checks the required caret position.
- An edit can collapse the selection. Later Fix and Review writes use `TextOnly` against the updated text. Undo also uses `TextOnly` so a caret move alone need not cancel it.
- A successful system call can precede a delayed or partial change. Read back the result. Neither [Linux](../linux-writes.md) nor [macOS](../macos-writes.md) makes the comparison and write atomic across processes.

| Result | What Core can rely on |
| --- | --- |
| `Err` | No edit from this request remains in the field or on its way. |
| `ReplaceOutcome.applied = n` | The first `n` edits were confirmed. Use `confirmed` to recover actual replacements, including normalized quotes. |
| `unconfirmed = true` | The next edit can still be in flight. Stop. Never retry it or include it in the confirmed count. |

In the [first exercise](01-first-hour.md#your-first-15-minute-exercise), the second change never lands. Undo reverses only the first.
If another change arrives later, the expected text no longer matches. Refusing Undo protects the writer's new work.
Use Ctrl+Z on Linux or Cmd+Z on Mac only while gram shows the cue. Without capture, the editor controls Undo.

## Review

```text
finished Corrections → review_steps → drawn card
                                        ├─ Accept → guarded write → record result
                                        └─ Skip   → leave text alone
                             more steps → draw next card
                              last step → offer Undo for accepted changes
```

[`review_steps`](../../crates/gram-core/src/review.rs) sorts and validates edits. A change between `a` and `an` joins a following word change across whitespace.
For `a aple → an apple`, accepting only the spelling leaves `a apple`. A case change alone does not link the edits.
Each acceptance writes one step. The session shifts later ranges, remembers accepted changes and skips without writing.

The shell confirms the frame before Core handles an answer. Key capture is a lease, permission to intercept specific keys for a limited time.
With hints, Enter accepts, Shift+Enter skips and Esc closes. On Mac, use Return for Enter.
Review renews its 60-second lease after each answer.
Without capture, use Accept, Skip or Close. Available Fix, Review and Rewrite shortcuts can also answer the visible card in that order.
See the [key rules](../review.md#keys) and [step tests](../../crates/gram-core/tests/review.rs).

## Rewrite

```text
snapshot → original passage + tone → stream chunks → complete → draw pages
              ↑                          │                         │
              └──── change tone ─────────┘                last page + Accept
                                                                   ↓
                                               one confirmed edit → one Undo
```

[`RewriteInput`](../../crates/gram-core/src/rewrite.rs) uses the selection or field text and caps input at 4,000 UTF-8 bytes on a character boundary.
Start with the remembered tone, initially Concise. Tab with capture or a tone button starts a fresh draft from the original passage.
The cycle runs through Concise, Friendly and Formal.

Chunks are preview text. Completion restores quote style and paginates again. Acceptance needs the current final page drawn before the deadline.
[`accept_rewrite`](../../crates/gram-core/src/command.rs) submits one logical replacement.
In [multiline Mac web editors](../macos-writes.md#multiline-rewrite-and-undo), keep matching breaks in place. For new breaks use Shift+Return.
If typing stops halfway through, gram cannot safely offer a whole-passage Undo.

> Return can send a chat draft if the tap stops. Use the buttons when key hints disappear. [Streaming tests](../../crates/gram-core/tests/rewrite.rs) cover Return during a tone change.

## Quiet hints and Live spelling

```text
field event → restart pause → permitted read → full check → count only
word boundary in Practice → local offer → accept or keep
word boundary in Linux Labs → local hint near caret → disappears
```

[Always-on](../../crates/gram-core/src/always_on.rs) is off by default. Quiet hints wait 700 ms by default, with 500 and 1,200 ms alternatives.
A rate-limited check with no corrections puts that source on hold for 30 seconds. Other sources and explicit Fix remain available.
The [source key](../../crates/gram/src/bin/gram/daemon/correctors.rs) distinguishes configured providers, models and endpoints.
Quiet hints never start a download or write.

A focus event can come from an unrelated control. Confirm the original field before clearing its count.
Periodic follow checks catch missed focus loss. On Mac, [watch.rs](../../crates/gram-macos/src/watch.rs) lets verified focus repair a transient observation only if no newer transition intervened.

[Live spelling](../../crates/gram-core/src/live_spelling.rs) in Writing practice tracks one word occurrence. Keeping a word there leaves the next occurrence eligible.
[Spelling in other apps](../../crates/gram-core/src/spelling_hint.rs) is a separate Linux experiment. It requires a visible caret and never catches keys or edits.
A full check takes priority.

## Settings, onboarding and theme

```text
Settings change → lock parent → reread, edit and swap config.toml ─┐
hand edit → folder event ──────────────────────────────────────────┤
                                                                   ↓
               Core, providers, Settings and pop-ups ← watcher rereads disk
```

[`config.rs`](../../crates/gram/src/config.rs) uses an [exclusive directory lock](../../crates/gram-core/src/folder_lock.rs) to serialize gram writers.
Only the watcher publishes the file's current contents. On invalid reload, keep the last good settings.
Publishing the save callback's older copy can undo a newer hand edit.

[OnboardingFlow](../../crates/gram-core/src/onboarding.rs) starts with Welcome, model choice and Practice.
After platform setup, the writer chooses how much help to receive and sees the Fix shortcut.
Choosing a tier saves a preference. Download needs consent. Practice uses offline spelling even before the writer grants desktop access.
After installation, Fix and Review need a fresh trigger. A still-open Rewrite card can resume its preview.

[The section table](../../crates/gram-shell/src/settings/sections.rs) feeds navigation, content and search.
[`Palette`](../../crates/gram-shell/src/settings.rs) uses the selected theme, appearance and contrast. Its [`Finish`](../../crates/gram-shell/src/finish.rs) also drives the pop-up preview and floating controls.
If only the Settings preview changes, follow the published theme into the running overlay.
