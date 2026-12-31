//! Rewrite and its inverse in Chromium editors with separate paragraph blocks.
use gram_core::{
    Correction,
    platform::{GuardedReplace, LINE_BREAKS, PlatformError, PlatformResult, ReplaceOutcome},
};

use crate::chromium::{self, CommitField};

pub(super) async fn replace(
    field: &impl CommitField,
    request: GuardedReplace<'_>,
) -> PlatformResult<ReplaceOutcome> {
    request.validate()?;
    let [passage] = request.edits else {
        return Err(PlatformError::InvalidRange);
    };
    let original = &request.expected.text[passage.range.clone()];
    if !original.contains('\n') && !passage.replacement.contains('\n') {
        return chromium::replace(field, request).await;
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

    let mut outcome = chromium::replace_rewrite(
        field,
        GuardedReplace {
            edits: &edits,
            ..request
        },
    )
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
