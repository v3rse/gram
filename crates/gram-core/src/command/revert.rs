//! Click a visible Fix row to apply just its inverse. The batch deadline never moves.
use super::*;
use crate::ChangeCard;

pub(super) fn card(flow: &Flow<'_>, count: usize) -> Option<ChangeCard> {
    let mut card = flow.placement?.applied_card(count)?;
    if flow.click_to_revert && ChangeCard::interactive_column_width(card.rect.width) >= 12.0 {
        card.revert = Some(SurfaceFrame::new());
    }
    Some(card)
}

impl Flow<'_> {
    pub(super) fn can_revert(&self, frame: SurfaceFrame, row: usize) -> bool {
        self.undo.is_some()
            && self.drawn_revert == Some(frame)
            && matches!(&self.shown, Some(SurfaceState::Applied { card: Some(card), .. })
                if card.revert == Some(frame) && row < card.rows)
    }
}

/// Return a final state only when there is no longer a safe batch to undo.
pub(super) async fn one(
    flow: &mut Flow<'_>,
    row: usize,
    platform: &impl PlatformAdapter,
    config: &Config,
    clock: &impl Clock,
    emit: &mut impl FnMut(SurfaceState),
) -> Option<SurfaceState> {
    let (undo, deadline) = flow.undo.as_mut()?;
    flow.observe_selection = None;
    flow.selection_kept = None;
    // Bound the preflight by the original deadline. Once a guarded write
    // starts, let the adapter finish it before processing another command.
    let verify = async {
        verify_fix_field(platform, config, &undo.field).await?;
        platform
            .written_selection(&undo.field, &undo.expected)
            .await
    };
    match futures::future::select(pin!(verify), pin!(clock.sleep_until(*deadline))).await {
        futures::future::Either::Left((Err(_), _)) => return Some(SurfaceState::Idle),
        futures::future::Either::Left((Ok(_), _)) if clock.now() < *deadline => {}
        _ => return None,
    }
    let result = flow
        .log
        .replace(
            platform,
            GuardedReplace {
                field: &undo.field,
                expected: &undo.expected,
                guard: ReplaceGuard::TextOnly,
                edits: &undo.inverse[row..=row],
            },
        )
        .await;
    match result {
        Ok(outcome) if outcome.is_complete(1) => {}
        Err(
            SurfaceError::WriteRefused(_)
            | SurfaceError::Platform(PlatformError::Changed | PlatformError::NoField),
        ) => return Some(SurfaceState::Idle),
        other => {
            return Some(SurfaceState::Notice {
                notice: if other.is_ok_and(|outcome| outcome.unconfirmed) {
                    Notice::UndoUnverified
                } else {
                    Notice::UndoSkipped
                },
                placement: flow.placement.map(SurfacePlacement::for_undo_notice),
            });
        }
    }
    undo.remove_row(row);
    if undo.inverse.is_empty() {
        return Some(SurfaceState::Idle);
    }
    let remaining = undo.inverse.len();
    let next = card(flow, remaining);
    let Some(SurfaceState::Applied { changes, card, .. }) = &mut flow.shown else {
        unreachable!("only a Fix result can revert a row");
    };
    changes.remove(row);
    *card = next;
    emit(flow.shown.clone().unwrap());
    None
}

impl Undo {
    /// Each later inverse starts after this one, even when two deletions
    /// became insertions at the same byte. Shift only the following rows.
    fn remove_row(&mut self, row: usize) {
        let edit = self.inverse.remove(row);
        let shift = edit.replacement.len() as isize - edit.range.len() as isize;
        self.expected
            .text
            .replace_range(edit.range, &edit.replacement);
        for later in &mut self.inverse[row..] {
            later.range = later.range.start.strict_add_signed(shift)
                ..later.range.end.strict_add_signed(shift);
        }
        if let Some(selected) = &mut self.expected.selection {
            selected.end = selected.end.strict_add_signed(shift);
        }
    }
}
