# Write across paragraphs in macOS web editors

For [#392](https://github.com/v3rse/gram/issues/392), this decision supersedes the newline restriction in [ADR 0006](0006-macos-platform-adapter.md#planned-native-work) for multiline web fields.

[ADR 0015](0015-macos-atomic-web-paste.md) supersedes the clipboard ban,
paragraph splitting and Shift+Return method below. The backward selection
and boundary checks still apply to web edits.

## Original decision

Keep matching paragraph boundaries in place. When the structure changes, replace the verified selection and send each new break as Shift+Return. Never send plain Return, which can submit a chat message. Keep the clipboard out of the write path.

For [#414](https://github.com/v3rse/gram/issues/414), select backward into a paragraph start from the end of the text to replace. Two positions in the document can share one Accessibility offset. The selected text alone cannot tell which block owns the start. A paragraph jump can reach only the start of the current paragraph. Cross mapped breaks separately and select partial paragraphs by grapheme.

When character bounds reveal a line or blank line, check the separation again as soon as a non-whitespace character on the right allows it. Confirm the text and caret after each key, even when it contains only spaces or a break. Refuse an edit that leaves no character to measure.

## Original consequences

The editor controls how Shift+Return changes its document. Gram requires the exact text and caret after every key, including each break. If a key fails, gram stops even if part of the passage changed. Only a complete Rewrite gets one Undo. See [macOS writes](../macos-writes.md#multiline-rewrite-and-undo).
