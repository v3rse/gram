//! Hold an explicit Fix until the writer has seen the entire batch.
use super::*;
use crate::{ChangeCard, correction::normalize_edits};
use unicode_width::UnicodeWidthStr;

const MIN_VISIBLE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Peek {
    pub(super) edits: Vec<Correction>,
    drawn_at: Option<Instant>,
}

impl Peek {
    pub(super) fn drawn(&mut self, now: Instant) {
        self.drawn_at.get_or_insert(now);
    }

    pub(super) fn toggle(
        &mut self,
        state: &mut SurfaceState,
        frame: SurfaceFrame,
        row: usize,
    ) -> bool {
        if let SurfaceState::Peek {
            frame: shown,
            checked: Some(checked),
            ..
        } = state
            && *shown == frame
            && self.drawn_at.is_some()
            && let Some(included) = checked.get_mut(row)
        {
            *included = !*included;
            *shown = SurfaceFrame::new();
            self.drawn_at = None;
            return true;
        }
        false
    }

    pub(super) fn selected(self, checked: Option<&[bool]>) -> Vec<Correction> {
        let Some(checked) = checked else {
            return self.edits;
        };
        self.edits
            .into_iter()
            .zip(checked)
            .filter_map(|(edit, &on)| on.then_some(edit))
            .collect()
    }

    pub(super) fn ready(&self, now: Instant) -> bool {
        self.drawn_at.is_some_and(|at| now >= at + MIN_VISIBLE)
    }
}

/// A change card normally clips long words and folds excess rows into "+N more".
/// For a preview, reserve a full 12 px em per column in each half of a row.
fn full_card(
    placement: SurfacePlacement,
    changes: &[AppliedCorrection],
    checklist: bool,
) -> Option<ChangeCard> {
    let card = placement.applied_card(changes.len())?;
    let column = if checklist {
        ChangeCard::interactive_column_width(card.rect.width)
    } else {
        ChangeCard::column_width(card.rect.width)
    };
    let fits = |text: &str| {
        !text.contains(['\u{2028}', '\u{2029}'])
            && !text.chars().any(char::is_control)
            && text.width().max(1) as f64 * 12.0 <= column
    };
    (card.more == 0
        && changes
            .iter()
            .all(|edit| fits(&edit.before) && fits(&edit.after)))
    .then_some(card)
}

/// The stream is exhausted. Keep the same FixRun and snapshot for the guarded write.
pub(super) async fn show<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    config: &Config,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) {
    let flow = active.as_mut().unwrap();
    let peek = flow.peek.as_mut().unwrap();
    let check = flow.check.as_mut().unwrap();
    let Run::Fix(fix) = &check.run else {
        unreachable!()
    };
    let passage = fix.passage();
    let checklist = config.pre_checked_checklist;
    // Do not separate a dependent article and spelling change.
    let normalize = if checklist || flow.click_to_revert {
        crate::review_steps
    } else {
        normalize_edits
    };
    match normalize(passage, std::mem::take(&mut peek.edits)) {
        Ok(edits) => peek.edits = edits,
        Err(error) => {
            check.checked = 0;
            check.fail(error);
            end_check(active, platform, clock, emit, sounds).await;
            return;
        }
    }
    if peek.edits.is_empty() {
        end_check(active, platform, clock, emit, sounds).await;
        return;
    }
    let changes: Vec<_> = peek
        .edits
        .iter()
        .map(|edit| AppliedCorrection {
            before: passage[edit.range.clone()].to_owned(),
            after: edit.replacement.clone(),
        })
        .collect();
    let clipped = checklist && fix.truncated();
    let Some((placement, card)) = flow
        .placement
        .filter(|_| !clipped)
        .and_then(|p| Some((p, full_card(p, &changes, checklist)?)))
    else {
        finish(
            active,
            platform,
            clock,
            notice_state(if clipped {
                Notice::PartialCheck
            } else {
                Notice::NoPeekCard
            }),
            emit,
            sounds,
        )
        .await;
        return;
    };
    let field = flow.field.as_ref().unwrap();
    if verify_fix_field(platform, config, field).await.is_err() {
        *active = None;
        emit(SurfaceState::Idle);
        return;
    }
    let hotkey = hotkey_label(platform, &config.hotkeys, Trigger::Fix).await;
    let deadline = clock.now() + PREVIEW_LEASE;
    flow.busy_lease = None;
    flow.lease_renew = None;
    flow.lease = Some(deadline);
    flow.job = dismiss_at(clock, deadline).boxed();
    flow.keys = match platform
        .catch_keys(field, &[CaughtKey::Escape], Some(deadline))
        .await
    {
        Ok(keys) => Some(keys.boxed()),
        Err(PlatformError::Changed | PlatformError::NoField) => {
            *active = None;
            emit(SurfaceState::Idle);
            return;
        }
        Err(_) => None,
    };
    let state = SurfaceState::Peek {
        frame: SurfaceFrame::new(),
        checked: checklist.then(|| vec![true; changes.len()]),
        changes,
        placement,
        card,
        hotkey,
        escape: flow.keys.is_some(),
        partial: fix.truncated() || check.failed.is_some(),
    };
    flow.shown = Some(state.clone());
    emit(state);
}
