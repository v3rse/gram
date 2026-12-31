//! Rewrite and its inverse in Chromium editors with separate paragraph blocks.
use gram_core::{
    Correction, PlatformAdapter,
    platform::{GuardedReplace, LINE_BREAKS, PlatformError, PlatformResult, ReplaceOutcome},
};

pub(super) async fn replace(
    platform: &impl PlatformAdapter,
    request: GuardedReplace<'_>,
) -> PlatformResult<ReplaceOutcome> {
    request.validate()?;
    let [passage] = request.edits else {
        return Err(PlatformError::InvalidRange);
    };
    let original = &request.expected.text[passage.range.clone()];
    if !original.contains('\n') && !passage.replacement.contains('\n') {
        return platform.replace(request).await;
    }

    // A block can itself contain line feeds. Keep every break out of the
    // commits and let Chromium map byte ranges to the measured blocks.
    let mut edits = Vec::new();
    let mut start = passage.range.start;
    let mut lines = passage.replacement.split('\n');
    for before in original.split('\n') {
        let after = lines.next().ok_or(PlatformError::Unsupported)?;
        let end = start + before.len();
        if before != after {
            if !editable_line(before) || !editable_line(after) {
                return Err(PlatformError::Unsupported);
            }
            edits.push(Correction::new(start..end, after));
        }
        start = end + 1;
    }
    if lines.next().is_some() {
        return Err(PlatformError::Unsupported);
    }

    let mut outcome = platform
        .replace(GuardedReplace {
            edits: &edits,
            ..request
        })
        .await?;
    // Core submitted one passage. A confirmed prefix cannot arm its Undo.
    outcome.applied = usize::from(outcome.is_complete(edits.len()));
    Ok(outcome)
}

fn editable_line(line: &str) -> bool {
    !line.contains('\u{fffc}')
        && !line.contains(LINE_BREAKS)
        // Keep the same blank lines as Local Rewrite, even for other Providers.
        && line.chars().any(|c| {
            !c.is_whitespace()
                && !matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gram_core::{
        platform::ReplaceGuard,
        testing::{FakeField, FakePlatformAdapter},
    };

    async fn apply(
        platform: &FakePlatformAdapter,
        replacement: &str,
        guard: ReplaceGuard,
    ) -> PlatformResult<ReplaceOutcome> {
        let field = platform.focus().await?.unwrap().field.unwrap().id;
        let mut expected = platform.read(&field).await?;
        let range = expected.selection.clone().unwrap_or(0..expected.text.len());
        if guard == ReplaceGuard::TextOnly {
            expected.selection = None;
        }
        replace(
            platform,
            GuardedReplace {
                field: &field,
                expected: &expected,
                guard,
                edits: &[Correction::new(range, replacement)],
            },
        )
        .await
    }

    #[tokio::test]
    async fn one_batch_skips_blank_blocks_and_one_inverse_restores_the_passage() {
        let original = "café\n\n\n\u{fffc}\n\u{feff}\u{200b}\nsecond";
        let result = "tea\n\n\n\u{fffc}\n\u{feff}\u{200b}\nlast line";
        let mut field = FakeField::new(format!("🙂 {original}!"));
        let start = "🙂 ".len();
        field.selection = Some(start..start + original.len());
        let platform = FakePlatformAdapter::new(field);
        // Only the two changed lines can be submitted to the writer.
        platform.limit_next_replace(2);
        assert_eq!(
            apply(&platform, result, ReplaceGuard::Snapshot).await,
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(platform.field_text(), Some(format!("🙂 {result}!")));
        platform.set_field_selection(Some(start..start + result.len()));
        platform.limit_next_replace(2);
        assert_eq!(
            apply(&platform, original, ReplaceGuard::TextOnly).await,
            Ok(ReplaceOutcome::complete(1))
        );
        assert_eq!(platform.replace_count(), 2);
        assert_eq!(platform.field_text(), Some(format!("🙂 {original}!")));
    }

    #[tokio::test]
    async fn incompatible_layout_or_object_refuses_before_the_first_commit() {
        for (original, answer) in [
            ("first\n\nsecond", "new\nlast"),
            ("first\n\nsecond", "new\nextra\nlast"),
            ("first\n\nsecond", "new\n\nlast\n"),
            ("first\n\nsecond", "new\n\n\u{fffc}"),
            ("first\n\nsecond", "new\n\nlast\u{2029}line"),
            ("first\n\u{fffc}\nsecond", "new\n\nlast"),
            ("first\n\u{feff}\nsecond", "new\nadded\nlast"),
            (
                "first\n\u{200c}\u{200d}\u{2060}\nsecond",
                "new\nadded\nlast",
            ),
            ("first\n \u{a0}\nsecond", "new\n\nlast"),
        ] {
            let platform = FakePlatformAdapter::new(FakeField::new(original));
            assert_eq!(
                apply(&platform, answer, ReplaceGuard::Snapshot).await,
                Err(PlatformError::Unsupported)
            );
            assert_eq!(platform.replace_count(), 0);
            assert_eq!(platform.field_text().as_deref(), Some(original));
        }
    }

    #[tokio::test]
    async fn an_interruption_after_one_block_never_confirms_the_passage() {
        let platform = FakePlatformAdapter::new(FakeField::new("first\n\nsecond"));
        platform.limit_next_replace(1);
        let outcome = apply(&platform, "new\n\nlast", ReplaceGuard::Snapshot)
            .await
            .unwrap();
        assert_eq!(outcome.applied, 0);
        assert_eq!(outcome.error, Some(PlatformError::Changed));
        assert!(!outcome.is_complete(1));
        assert_eq!(platform.field_text().as_deref(), Some("new\n\nsecond"));
        assert_eq!(platform.replace_count(), 1);
    }

    #[tokio::test]
    async fn an_unconfirmed_second_commit_stays_unconfirmed_during_undo() {
        let platform = FakePlatformAdapter::new(FakeField::new("new\n\nlast"));
        platform.fail_next_replace_after(1, PlatformError::Unavailable);
        assert_eq!(
            apply(&platform, "first\n\nsecond", ReplaceGuard::TextOnly).await,
            Ok(ReplaceOutcome::unconfirmed(0, PlatformError::Unavailable))
        );
        assert_eq!(platform.replace_count(), 1);
    }
}
