# The fcitx5 add-on and its D-Bus interface

gram's add-on is a thin C++ module loaded by fcitx5. It holds no gram logic. The daemon decides what a key means. The add-on reports the focused input context and catches only the keys the daemon requests.

Source: `addon/gram.cpp`. Client: `crates/gram-linux/src/addon.rs`.

## What it does

* **Reports** whether gram's keys can be caught in the focused field. The daemon can also ask for the frontend and selection range.
* **Catches** the armed keys in the input context the daemon armed. Each caught key goes to the daemon as a signal. The app never sees it.
* **Writes text** the daemon sends, one edit at a time, after the focused context's surrounding text matches the expected window.
* **Keeps repeats of a caught Undo** in the original input context. They reach neither the daemon nor the app, even after capture ends.
* **Passes other keys through.** A key that is unarmed, or a key in another input context, goes to the app as usual.
* **Refuses password and sensitive fields.** An input context flagged `PasswordOrSensitive` is never armed.
* **Lets go by itself.** It releases the keys when the field loses focus, the daemon loses its bus name, or the deadline passes.

The selection report carries no field text. Reading goes through AT-SPI. Replacing goes through AT-SPI in GTK and through `BeginWrite`, `WriteRevision` and `GuardedCommit` in Chromium and Electron (see [chromium-electron.md](chromium-electron.md)).

## D-Bus

| | |
|---|---|
| Bus | the session bus, on fcitx5's connection |
| Service | `org.gram.Addon` |
| Object | `/org/gram/Addon` |
| Interface | `org.gram.Addon3` |

### Methods

| Method | In | Out | Meaning |
|---|---|---|---|
| `Version` | – | `s` | The add-on version, for example `0.2.0`. It is the text of `addon/VERSION`. |
| `CanCatch` | – | `b` | Whether the add-on can catch keys in the focused input context. |
| `FocusedContext` | – | `(bsbbuu)` | Whether keys can be caught, frontend name or refusal reason, whether a context is present, whether selection offsets are available, and the start and end offsets. |
| `FocusedId` | – | `s` | A name for the focused input context, for `ArmIn`. Empty when keys cannot be caught in it or the caller is not the daemon. |
| `ArmIn` | `s` context, `as` key names, `t` deadline | `(bs)` | As `Arm`, but only if that context still has the focus; otherwise `false` and `focus changed`. The daemon uses this one. |
| `Arm` | `as` key names, `t` deadline | `(bs)` | Replace the daemon's capture with these keys in the focused input context. Returns `true` and the frontend name on success, or `false` and a refusal reason. An empty list clears capture and checks the context. |
| `BeginWrite` | – | `(ts)` | Bind a write token to the focused safe context. Returns the token and an empty reason, or zero and a refusal reason. |
| `WriteRevision` | `t` token | `(ts)` | Return the latest revision of the surrounding text for the token. Zero means the write was interrupted or the context is unsafe. |
| `GuardedCommit` | `ttuuuuss` | `(bs)` | Token, minimum revision, field character count, window start, edit start and end, expected text window, and replacement. Returns whether the add-on sent the edit and, if it did not, the reason. |
| `Disarm` | – | – | Stop capturing new presses for the caller. A held Undo keeps its repeat handling. Ignored if another caller armed the keys. |

Only the current owner of `org.gram.Gram` can use `Arm`, `ArmIn`, `FocusedId`, `BeginWrite`, `WriteRevision` and `GuardedCommit`, and read `FocusedContext` metadata. The add-on checks the owner with `GetNameOwner` and watches for `NameOwnerChanged`.

Selection offsets count Unicode characters from the start of the surrounding text that the frontend last sent to fcitx5. Equal offsets mark the caret, though GTK3 reports only the caret via fcitx5 (so equal offsets there do not distinguish a selection from a caret). If the context lacks valid surrounding text, the availability flag is false and both offsets are zero. Password and sensitive contexts report presence and a refusal reason only.

Before selection, gram checks that the context has neither inline nor input-panel composition. If gram moves the selection, the add-on waits for a new surrounding-text revision. It compares the confirmed selection and overlapping field text before sending the edit. When AT-SPI represents inline rich-text child elements as `U+FFFC`, the add-on compares the contiguous non-`U+FFFC` segment around the edit aligned at the selection and refuses to overwrite `U+FFFC`. When Rust joins supported paragraph child blocks (`<p>` or `<div>`) of a `contenteditable` editor into one bounded read while `SurroundingText` sends the whole editor separated by `\n`, the commit carries the projected text of the block that owns the edit. The add-on matches that block aligned at the selection only when the block's unclipped edges sit on `\n` boundaries (an edge clipped by the ~4 KiB surrounding-text window or a truncated AT-SPI window is exempt). For a deletion, gram puts the caret at the end of the range and the add-on sends one request to delete the characters before it.

The deadline is an absolute `CLOCK_MONOTONIC` timestamp in microseconds. Zero means no time limit. If the deadline has passed, `Arm` refuses the request. The add-on checks the deadline before handling each key, so it passes keys through even if the daemon stalls.

### Writes

`BeginWrite` binds a token to the focused context for the owner of `org.gram.Gram`.
It refuses password and sensitive fields and any client or input-panel preedit.
The context must provide valid surrounding text or advertise the `SurroundingText` capability.
On refusal the token is zero and the reason is `unauthorized caller`, `no focused input context`, `sensitive input context`, `composing`, or `no surrounding text`.

Some editors send their first surrounding text only after a selection move.
If the text is unavailable at `BeginWrite`, revision 1 cannot authorize an edit.
`GuardedCommit` needs a later update from that same context, even for a deletion or a selection already in place.
All text and selection checks still apply.

`WriteRevision` returns the latest surrounding-text revision for that token. A key press in the context interrupts the write, except for repeats of the caught Undo press. Focus loss, another `BeginWrite`, a different caller, or loss of the daemon bus name also prevents use of the token. The add-on reports `write interrupted` or one of the context reasons above.

`GuardedCommit` sends one edit. For a deletion with an empty replacement, the caret sits at the end of the range and the add-on calls `deleteSurroundingText` once. Any other replacement is one `commitString`. The expected window and the replacement are each at most 64 KiB. A longer string or a reversed range returns `invalid edit`.

To send the edit, the add-on needs a valid write token and a surrounding-text revision at least as recent as the minimum and newer than its last commit. The overlapping text must match. With `U+FFFC` placeholders, the add-on compares the contiguous text around the edit and refuses to overwrite a placeholder. With a projected paragraph block, the add-on compares that block against the surrounding text at the selection and checks unclipped edges for newline boundaries. gram refuses edits across block boundaries before calling `GuardedCommit`. If the selection and surrounding text do not match, the add-on returns `surrounding text pending`. The add-on logs neither the expected text nor the replacement.

The daemon selects through AT-SPI first. It retries `surrounding text pending` for about one second, while the frontend confirms the new selection, and then reports "Text changed".

### Signals

Both go only to the daemon that armed the keys (unicast).

| Signal | Args | Meaning |
|---|---|---|
| `KeyCaught` | `s` key name | The key was caught and kept from the app. |
| `Disarmed` | – | The add-on released the keys because focus or bus name ownership changed. |

### Key names

| Name | Key |
|---|---|
| `enter` | `Enter` (also keypad Enter), no modifiers |
| `shift-enter` | `Shift+Enter` |
| `tab` | `Tab` |
| `escape` | `Esc` |
| `undo` | `Ctrl+Z` (not `Ctrl+Shift+Z`) |

Modifiers must match exactly: `Ctrl+Enter` is not `enter`.

### Order of events

1. The daemon subscribes to `KeyCaught` and `Disarmed`.
2. The daemon requires a nonempty `FocusedId` to report key capture as available. An older add-on without that method, such as 0.4.4, reports capture as unavailable. To capture keys, the daemon reads `FocusedId`, checks that the original field still has focus, then calls `ArmIn` with that context. The signal subscriptions are already open when the add-on starts to intercept keys.
3. The user presses an armed key. The add-on sends `KeyCaught` and, only if the send reached the bus, keeps the key from the app.
4. The daemon calls `Disarm` when it drops capture. If `ArmIn` is still in flight, cleanup waits until the call returns or times out. The add-on enforces its key deadline on its own.

The default Undo window is four seconds from the end of the write. With [Click to revert](review.md#click-to-revert), Fix uses seven seconds for a fully read field. Row clicks do not renew capture. The add-on stops catching new Undo presses 250 ms before the window closes. If a caught key and a focus event or trigger are ready together, gram handles the key first. Undo writes only when the original field still has focus and its text matches.

The add-on keeps `Ctrl+Z` repeats from a press it caught until Z is released, the input context loses focus, or the daemon loses its bus name. If the first press went to the app, its repeats also go to the app.

If the `ArmIn` reply is pending when the window closes, gram hides the capsule. It gives the reply and any key the add-on kept up to 500 ms past the end of the window. If the reply never arrives, gram drops the pending Undo so Always-on can resume.

For Review, gram arms `enter`, `shift-enter` and `escape` for 60 seconds and arms them again after every accept or skip. See [Review key capture](review.md#key-lease). The change card lists as many Corrections as fit. If space runs out, the last available row shows `+N more`.

For Rewrite, gram keeps one signal subscription across Tone changes and preview completion in the same input context.
Each renewal checks focus and calls `ArmIn` with the new keys and deadline.
The same subscription delivers a Tab that the add-on already caught before renewal.
Closing the preview drops queued keys. A new preview starts with a new subscription.

## Versions

`Version` is the single source of the add-on version. `addon/VERSION` feeds both the C++ build and `gram_linux::expected_addon_version()`. The daemon reads the running add-on with `LinuxPlatform::addon_version()` and compares the two at startup. A missing add-on answers `None` and does not show the update notice. When a version is present and it differs, gram shows "gram was updated. Press <Fix shortcut> to finish", naming the user's configured Fix shortcut (`Super+.` by default). Raise the version whenever the add-on's behaviour changes: an installed add-on with the same version is taken for current.

Change the number when the D-Bus interface or its meaning changes. A breaking interface change also needs a new interface name.

## Authorization

The add-on accepts calls only from the connection that owns `org.gram.Gram`. It keeps that connection's unique name from a service watcher, so a call costs no bus round trip. Until the watcher has answered, a call asks the bus with a 2 s timeout. A successful answer is remembered, so the bus is asked once. If the daemon is not on the bus, or the lookup fails, the call is refused and the next call asks again. The watcher still replaces the remembered owner when the name changes hands. (A 50 ms timeout here once refused the daemon's own writes on a loaded machine. fcitx5 does not retry the watcher's first lookup if it fails, which is why a call remembers its own answer.)

## Install

`gram setup` writes `~/.local/share/fcitx5/addon/gram.conf` with an absolute `Library=` path and restarts fcitx5. To install the descriptor by hand on a test account, [build the add-on](development.md#build-the-fcitx5-c-add-on) with a C++17 compiler first. Agents must [use a private session](development.md#5-live--headless-desktop-checks).

```sh
mkdir -p ~/.local/share/fcitx5/addon
cp target/addon/gram.conf ~/.local/share/fcitx5/addon/gram.conf
```

`target/addon/gram.conf` already holds an absolute `Library=` path to the built `libgramaddon` without `.so`. fcitx5 5.1 loads that without any environment variable; this is undocumented behaviour, so `gram doctor` checks the path again. fcitx5 reads add-ons at start, so it needs one restart. That restart interrupts input. Setup will ask for consent first. `gram setup --yes` applies the shown changes without asking.

Do not install the add-on into `/usr/lib/fcitx5`.

## Reset

`gram reset` removes the add-on descriptor, gram's fcitx5 override and the other setup changes, then restarts fcitx5. It also asks before unsetting `GNOME_ACCESSIBILITY`, `QT_LINUX_ACCESSIBILITY_ALWAYS_ON` and `ACCESSIBILITY_ENABLED` for new processes in this session. `dbus-update-activation-environment` has no matching unset, so a program started by D-Bus activation keeps those values until the next login. `--purge` also removes settings and downloaded models. Only a development build also removes keyring items and the fallback secrets file. `--yes` applies the shown changes without asking.

## Testing

* `cargo test -p gram-linux` runs the client against a fake add-on on a private bus. With the built add-on and fcitx5 installed, it also tests the real add-on on a private bus. The two composition cases use fcitx5 Pinyin.
* `cargo test -p gram-linux` also runs the real add-on in a private fcitx5 (no compositor, no desktop) when the add-on is built under `target/addon` or `GRAM_ADDON_BUILD`. It checks that `ArmIn` arms only the context `FocusedId` named, and only for the daemon. It checks `BeginWrite`, `WriteRevision` and `GuardedCommit` against fcitx5's own D-Bus input-context API: a replacement, a deletion, an insertion at the caret, a pending surrounding-text window, a late selection, password fields and unauthorized callers.
* `python3 addon/tests/held-undo.py target/addon` checks held Undo against the built add-on on a private D-Bus. It needs Python with PyGObject, `dbus-daemon`, and `fcitx5`. It sends repeat and release events through fcitx5 and checks a guarded Undo across two paragraphs, pass-through, focus loss, and daemon disconnect.
* `scripts/check-addon.sh target/debug/gram` loads the add-on in a private nested session. It checks that an unauthorized caller cannot arm keys. It also checks that Ctrl+Z reaches the app after the deadline, even when the daemon is paused.
