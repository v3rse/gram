# Level 2. Critical moving parts

[Reading map](README.md) · [First hour](01-first-hour.md) · [Next, subsystem playbooks](03-subsystem-deep-dives.md)

[Platform code](#two-places-to-put-platform-code) · [Privacy](#privacy-comes-before-text) · [Fix](#fix-and-apply-and-undo) · [Labs](#how-labs-changes-fix) · [Writes and Undo](#the-guarded-write-contract) · [Review](#review) · [Rewrite](#rewrite) · [Hints](#quiet-hints-and-live-spelling) · [Settings](#settings-onboarding-and-theme)

A daemon stays active between commands. In [daemon.rs](../../crates/gram/src/bin/gram/daemon.rs), start at `run`. Follow the call to `serve`.

The daemon creates `Core` with a platform adapter, a corrector and a clock.
The adapter connects Core to the desktop. A shortcut combines keys to start an action. The corrector proposes small changes called Corrections.
The daemon also connects the spelling engine, a rewriter and logs.

A card shows a result or asks for input. A frame is one view of a card.
A frame ID identifies that view. It keeps a late click on one word from accepting the next word.
`Core::run_with_routes` receives commands. The output supplies `shell.present` and replies to pending commands.

```mermaid
sequenceDiagram
    participant D as Daemon
    participant C as Core
    participant S as Rune
    D->>C: Command from a shortcut or command line
    C->>S: SurfaceState via shell.present
    S-->>C: Frame ID and action
    C-->>D: Result for a pending request
```

## Two places to put platform code

The host manages the process. The adapter manages access to other apps.
Keep the choice of operating system in the host.
[The binary](../../crates/gram/src/bin/gram/) has conditions for tests, features and debug builds. It has no `target_os` branches.
For drawing changes alone, use [gram-shell](../../crates/gram-shell/src/lib.rs).

| Question | Owner |
| --- | --- |
| Can Core read, locate, watch or change a field? | [PlatformAdapter](../../crates/gram-core/src/platform.rs) defines the rules for [LinuxPlatform](../../crates/gram-linux/src/lib.rs) and [MacPlatform](../../crates/gram-macos/src/lib.rs). A test can use a fake. |
| How does the process connect, serve commands or stop? | The [host modules](../../crates/gram/src/host/mod.rs) supply [Desktop](../../crates/gram/src/host/desktop.rs) operations such as `connect` and `serve_control` on each platform. |

## Privacy comes before text

Focus identifies the target for keyboard input.
The Blocklist names apps that gram never reads.
A watch event reports a possible change. It carries no passage and gives no permission to read.
Before you add an editor request, read [`lookup_field`](../../crates/gram-core/src/focus.rs).

Ancestry means the chain of parent controls. A password control can contain an ordinary editor.
Secure Event Input protects sensitive input on Mac.

A guard sets the conditions for a write. Undo reverses changes that gram saw.
A snapshot records field text and positions. A `FieldId` identifies one field.

```mermaid
flowchart TD
    A["focused_app()"] --> B{"Known app outside Blocklist?"}
    B -->|No| X["Stop without calling read()"]
    B -->|Yes| C["focus_for_app() or focus_for_repeat()"]
    C --> D["Mac secure input and platform password ancestry"]
    D --> E{"Allowed app and safe field on return?"}
    E -->|No| X
    E -->|Yes| F["read() returns TextSnapshot"]
    F --> G["Authorized action and guarded replace()"]
    G --> H["Undo only changes that gram saw"]
```

1. Identify the app without a field request.
2. If the Blocklist includes the app, send no field requests. This includes requests to place notices.
3. On Mac, test `IsSecureEventInputEnabled()` through the [system code](../../crates/gram-macos/src/sys.rs).
4. On Mac, inspect roles, subroles and parents in the [adapter](../../crates/gram-macos/src/adapter.rs).
5. On Linux, look for a password parent through [AT-SPI](../../crates/gram-linux/src/atspi.rs).
6. After lookup, make sure that the returned app still passes the Blocklist test.
7. If identity remains uncertain or the field holds a password, stop.
8. Read the text with the field ID.

In the [privacy tests](../../crates/gram-core/tests/privacy.rs), make sure that gram never calls `read()` on a forbidden field.
A filter after the read comes too late. Two fields with identical text still have different IDs.

## Fix and Apply-and-undo

A field window is the part gram can read safely.
A passage is the text for one request.
[`read_passage` and `take_part`](../../crates/gram-core/src/command.rs) use a nonempty selection first.
Otherwise, gram uses the field window.

A range identifies a section of text. An offset measures distance from the start of text. Core measures offsets in UTF-8 bytes.
[Local AI](../../crates/gram/src/bin/gram/daemon/correctors.rs) processes sentences in order.
Both AI engines use the same [Correction instructions](../../crates/gram-core/src/correction.rs) to check commonly confused words in context.
Only Local AI adds [spelling clues](../../crates/gram-spelling/src/cluster.rs) before it asks the model.
[`FixRun`](../../crates/gram-core/src/correction_run.rs) converts passage offsets to field offsets.
It shifts later ranges by the actual change in byte count.

```mermaid
flowchart TD
    A["read_passage"] --> B["Selection or field window"]
    B --> C["Corrector finishes a part"]
    C --> D["FixRun::write for ready Corrections"]
    D --> E["Update offsets for changes that took effect"]
    E -->|More parts| C
    E -->|Done with changes| F["One Undo for the batch"]
```

The first changes can appear while later sentences still need work.
Another Fix on unchanged input can share the running result.
During Undo, it keeps the original deadline.
If gram catches Esc, it stops further work. A write that already started must report its result.
If focus moves, gram can close the card.

### How Labs changes Fix

Labs offers experiments. A batch groups changes for one action.
A truncated read omits part of the field.
Linked edits form one decision. For example, an article and the next word can change together.

| Experiment | Behavior to test |
| --- | --- |
| [Instant spelling-only Fix](../../crates/gram/src/spelling.rs) | Fix uses built-in spelling without a download. Review and Quiet hints keep their chosen engine. |
| [Peek before Fix](../../crates/gram-core/src/command/peek.rs) | The first Fix collects all parts and shows a count. After 250 ms on screen, another Fix can apply the batch. If the rows do not fit, gram offers Review. |
| [Pre-checked checklist](../review.md#peek-before-fix) | This switch opens Peek on its own. Each toggle needs a fresh frame. Only selected rows apply. Linked edits stay together. The checklist refuses a truncated read. |
| [Click to revert](../../crates/gram-core/src/command/revert.rs) | With a full read, a visible row can undo its change. Core adjusts the remaining ranges without extending the seven seconds. A truncated read keeps the usual four seconds. |

In [the stream and checklist tests](../../crates/gram-core/tests/correction_run.rs), change the field between preview and acceptance.
Make sure that gram discards the old batch.

## The guarded write contract

The caret marks the insertion point.
[`GuardedReplace`](../../crates/gram-core/src/platform.rs) ties the edits to a field, snapshot and guard.
The adapter tests focus and safety again. A key or frame ID alone cannot authorize a write.

| Guard | When and what to compare |
| --- | --- |
| `Snapshot` | For the first Fix write, first Review acceptance or Rewrite, compare the text and selection. Linux also compares the required caret position. |
| `TextOnly` | An edit can collapse the selection. Later Fix and Review writes compare the updated text. Undo also uses this guard. A caret move alone need not cancel Undo. |

A system call can succeed before the editor applies a change.
Another process can act between comparison and write on [Linux](../linux-writes.md) or [macOS](../macos-writes.md).
Read the result back. An edit in flight can still arrive.

| Result | Meaning |
| --- | --- |
| `Err` | No edit from the request remains in the field or in flight. |
| `ReplaceOutcome.applied = n` | gram saw the first `n` edits. Even if the editor changed quotes, use `confirmed` to recover the actual replacements. |
| `unconfirmed = true` | The next edit can still arrive. Stop. Never retry that edit or count it in `applied`. |

![The Blocklist precedes field access. A write needs a matching field. Undo excludes an uncertain second edit.](diagrams/privacy-and-guarded-writes.svg)

[Interactive version](diagrams/privacy-and-guarded-writes.html)

In the [first exercise](01-first-hour.md#your-first-15-minute-exercise), the second change never arrives. Undo reverses only the first.
If a later edit changes the expected text, gram refuses Undo.
While gram shows the key hint, use Ctrl+Z on Linux or Cmd+Z on Mac.
Without key capture, the editor controls Undo.

## Review

[`review_steps`](../../crates/gram-core/src/review.rs) sorts edits and rejects invalid ranges.
A change between `a` and `an` joins a change to the next word across whitespace.
A spelling change alone turns `a aple` into `a apple`. The linked step gives `a aple → an apple`.
A case change alone does not link edits.

```mermaid
flowchart TD
    A["review_steps groups Corrections"] --> B["Draw the current card"]
    B -->|Accept| C["Guard the write and record the result"]
    B -->|Skip| D["Leave the field alone"]
    C -->|Success| E{"More steps?"}
    D --> E
    E -->|Yes| B
    E -->|No| F["If edits took effect, offer Undo"]
```

Each acceptance writes one step. Core shifts later ranges and records accepted changes.
The shell reports the drawn frame before Core handles an answer.
A key lease grants temporary control of specific keys.
Review renews the 60-second lease after each answer.

With key hints, Enter accepts, Shift+Enter skips and Esc closes.
On Mac, use Return for Enter. Without capture, use the Accept, Skip or Close button.
If the shortcuts are available without capture, Fix accepts, Review skips and Rewrite closes the card.
See the [key rules](../review.md#keys) and [step tests](../../crates/gram-core/tests/review.rs).

## Rewrite

A tone sets the style of a Rewrite.
[`RewriteInput`](../../crates/gram-core/src/rewrite.rs) takes the selection or field text.
It limits input to 4,000 UTF-8 bytes at a character boundary.
gram remembers the last tone. The first tone is Concise.

```mermaid
flowchart TD
    A["Original passage and tone"] --> B["Preview pieces as they arrive"]
    B --> C["Restore quote style and split the final text into pages"]
    B -->|Change tone| A
    C -->|Change tone| A
    C -->|Accept on final page| D["Submit one replacement"]
    D -->|Complete| E["One Undo"]
    D -->|Partial| F["No whole-passage Undo"]
```

With capture, Tab cycles through Concise, Friendly and Formal. A tone button also starts a new draft from the original passage.
Acceptance requires the current last page on screen before the deadline.
[`accept_rewrite`](../../crates/gram-core/src/command.rs) submits one logical replacement.
In [Mac web editors](../macos-writes.md#multiline-rewrite-and-undo), gram pastes a Rewrite in one edit.
It offers Undo only after it confirms the text and caret. Undo uses the exact quotes and paragraph breaks the editor kept.

> If key hints disappear, use the buttons. Return can send a chat draft.
> The [streaming tests](../../crates/gram-core/tests/rewrite.rs) cover Return during a tone change.

## Quiet hints and Live spelling

[Always-on](../../crates/gram-core/src/always_on.rs) starts off. Quiet hints wait for a pause of 700 ms by default.
The other delays are 500 and 1,200 ms.
Live spelling offers a change for one word in practice. Linux can show a separate hint in other apps.

```mermaid
flowchart LR
    A["Field event"] --> B["Restart pause"]
    B --> C["If safe, read the field"]
    C --> D["Count Corrections"]
    E["Word ends in practice"] --> F["Local offer"] --> G["Accept or keep"]
    H["Word ends in Linux app"] --> I["Local hint by caret"] --> J["Hint disappears"]
```

A provider runs a model. A rate limit restricts how often gram can ask.
If a request hits that limit without Corrections, Quiet hints pause that source for 30 seconds.
The [source key](../../crates/gram/src/bin/gram/daemon/correctors.rs) distinguishes providers, models and service addresses.
Other sources and explicit Fix remain available. Quiet hints never download a model or write text.

An unrelated control can send a focus event.
Before you clear the count, make sure that the original field lost focus.
Periodic requests catch missed focus changes.
On Mac, [watch.rs](../../crates/gram-macos/src/watch.rs) can correct a temporary observation after it establishes focus again.
A newer transition prevents that repair.

[Live spelling](../../crates/gram-core/src/live_spelling.rs) in Writing practice remembers one occurrence.
If you keep a word, the next occurrence stays eligible.
[Spelling in other apps](../../crates/gram-core/src/spelling_hint.rs) needs a visible caret on Linux.
It never captures keys or writes text. A full request takes priority.

## Settings, onboarding and theme

A watcher detects changes to files. An exclusive lock admits one writer at a time.
[`config.rs`](../../crates/gram/src/config.rs) uses a [directory lock](../../crates/gram-core/src/folder_lock.rs) for saves.
Only the watcher publishes the current file. A callback runs after an event.
If a save callback publishes its older copy, it can erase a later hand edit.

```mermaid
flowchart TD
    A["Settings change"] --> B["Lock parent folder"]
    B --> C["Read, edit and replace config.toml"]
    C --> D["Folder event"]
    E["Hand edit"] --> D
    D --> F{"Watcher reads valid configuration?"}
    F -->|Yes| G["Update Core, providers, Settings and cards"]
    F -->|No| H["Keep the last good configuration"]
    G -->|Next save| A
```

[OnboardingFlow](../../crates/gram-core/src/onboarding.rs) starts with Welcome, model choice and Practice.
After platform setup, the writer chooses how much help to receive and sees the Fix shortcut.
A tier selects a model size. The choice saves a preference. A download needs consent.
Practice uses offline spelling before desktop access.

After installation, Fix and Review need a new request. An open Rewrite card can resume its preview.
The [section table](../../crates/gram-shell/src/settings/sections.rs) supplies navigation, content and search.
[`Palette`](../../crates/gram-shell/src/settings.rs) combines theme, appearance and contrast.
[`Finish`](../../crates/gram-shell/src/finish.rs) styles the preview and floating controls.
If only the Settings preview changes, trace the theme to the live card.

![Fix, Review and Rewrite differ in when they write. Hints and the configuration watcher follow separate rules.](diagrams/core-flows.svg)

[Interactive version](diagrams/core-flows.html)
