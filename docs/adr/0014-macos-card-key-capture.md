# Keep Accessibility calls off the macOS key tap

For [#411](https://github.com/v3rse/gram/issues/411), this decision changes the per-key focus check and timeout handling in [ADR 0006](0006-macos-platform-adapter.md#native-shortcuts-and-undo).

## Decision

A slow Accessibility reply used to send Return to the editor after 40 ms.
In a chat editor, that can send the original draft.

Verify the field through Accessibility before installing the process tap.
A separate worker repeats the metadata check after each 40 ms pause.
Retry an unavailable metadata request once. A denial or a different field ends capture immediately.
The tap checks Secure Event Input, the frontmost process, the cached field and the current deadline.
It never waits for the editor to answer an Accessibility request.
A focus change within one app can take until the next observation to reach the tap.
Capture never authorizes a write. Every edit still requires the [guarded replacement checks](../macos-writes.md).

Keep the same tap and action queue across Rewrite tone changes and stream completion.
Update the requested keys and deadline together. Only the last stream releases the tap.
Queue only fresh requested actions. A pending Tab must leave room for Return.

After a timeout, resume only the same valid tap if the lease is still eligible.
A user disable or a failed restart ends the stream. Core hides the key hints before it checks focus and retries capture.

## Consequences

The editor keeps modified shortcuts, repeats and unrequested keys. A stopped tap cannot intercept events.
If macOS disables a tap, gram cannot recover a key the system already sent to the editor.
Use the card buttons when no key hints appear.
