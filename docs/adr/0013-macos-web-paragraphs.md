# Write across paragraphs in macOS web editors

For [#392](https://github.com/v3rse/gram/issues/392), this decision supersedes the newline restriction in [ADR 0006](0006-macos-platform-adapter.md#planned-native-work) for multiline web fields.

## Decision

Keep matching paragraph boundaries in place. When the structure changes, replace the verified selection and send each new break as Shift+Return. Never send plain Return, which can submit a chat message. Keep the clipboard out of the write path.

## Consequences

The editor controls how Shift+Return changes its document. Gram requires the exact text and caret after every key, including each break. If a key fails, gram stops even if part of the passage changed. Only a complete Rewrite gets one Undo. See [macOS writes](../macos-writes.md#multiline-rewrite-and-undo).
