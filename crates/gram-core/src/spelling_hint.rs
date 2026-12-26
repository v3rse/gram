//! One read-only suggestion. The field watch and full check outrank this work.
//! Dropping the pending future discards its result even if the worker finishes later.

use std::{
    task::{Context, Poll},
    time::Duration,
};

use futures::{
    FutureExt,
    future::{BoxFuture, Either, select},
};

use crate::{
    Clock, Config, Correction, PlatformAdapter, SurfacePlacement, SurfaceState,
    focus::{Focused, focused_field},
    live_spelling::finished_at,
    platform::{FieldId, LocateTarget},
    protected::ProtectedText,
};

pub(crate) type Spell = dyn Fn(String) -> BoxFuture<'static, Vec<Correction>> + Send + Sync;

#[derive(Default)]
pub(crate) struct SpellingHint<'a> {
    pending: Option<BoxFuture<'a, Option<Hint<'a>>>>,
    visible_until: Option<BoxFuture<'a, ()>>,
}

struct Hint<'a> {
    surface: SurfaceState,
    until: BoxFuture<'a, ()>,
}

impl<'a> SpellingHint<'a> {
    pub(crate) fn cancel(&mut self) -> bool {
        self.pending = None;
        self.visible_until.take().is_some()
    }

    pub(crate) fn start(
        &mut self,
        platform: &'a impl PlatformAdapter,
        clock: &'a impl Clock,
        config: Config,
        spell: &'a Spell,
    ) {
        // A slow reader or a cold dictionary must not surface a long-past word.
        let deadline = clock.sleep(Duration::from_millis(1200)).boxed();
        let check = suggest(platform, clock, config, spell).boxed();
        self.pending = Some(
            select(deadline, check)
                .map(|result| match result {
                    Either::Left(_) => None,
                    Either::Right((hint, _)) => hint,
                })
                .boxed(),
        );
    }

    pub(crate) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<SurfaceState> {
        if let Some(pending) = &mut self.pending
            && let Poll::Ready(result) = pending.poll_unpin(cx)
        {
            self.pending = None;
            if let Some(hint) = result {
                self.visible_until = Some(hint.until);
                return Poll::Ready(hint.surface);
            }
        }
        if let Some(until) = &mut self.visible_until
            && until.poll_unpin(cx).is_ready()
        {
            self.visible_until = None;
            return Poll::Ready(SurfaceState::Idle);
        }
        Poll::Pending
    }
}

async fn placement(
    platform: &impl PlatformAdapter,
    field: &FieldId,
    width: f64,
) -> Option<SurfacePlacement> {
    let geometry = platform.locate(field, LocateTarget::Field).await.ok()?;
    let caret = geometry.caret?;
    let visible = geometry
        .visible_bounds?
        .intersection(geometry.window)?
        .intersection(geometry.work_area)?;
    let room = geometry.window.intersection(geometry.work_area)?;
    if caret.intersection(visible)? != caret || room.width < width {
        return None;
    }
    // Leave space for descenders and the editor's line spacing. No fallback
    // to the pointer, field edge or bottom of the window.
    let mut anchor = caret;
    anchor.y -= 4.0;
    anchor.height += 8.0;
    let mut placed = SurfacePlacement::near_point(anchor, room, geometry.work_area)?;
    placed.capsule.x = (caret.x - width / 2.0).clamp(room.x, room.right() - width);
    placed.capsule.width = width;
    placed.orb = None;
    Some(placed)
}

async fn suggest<'a>(
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    config: Config,
    spell: &'a Spell,
) -> Option<Hint<'a>> {
    // Coalesce bursts without changing the configured pause.
    clock.sleep(Duration::from_millis(65)).await;
    let Focused::Field(field) = focused_field(platform, &config).await.ok()? else {
        return None;
    };
    let context = platform.spelling_context(&field).await?;
    let (text, caret) = &context;
    // The watch carries no keystrokes. Require a plain word next to the
    // measured caret, with enough context for the shared protection rules.
    let word = finished_at(text, *caret)?;
    let delimiter = text[word.end..*caret].chars().next()?;
    let original = &text[word.clone()];
    if delimiter.is_control()
        || word.end + delimiter.len_utf8() != *caret
        || text.contains('\u{fffc}')
        || !original.bytes().all(|b| b.is_ascii_alphabetic())
        || text[..word.start]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_whitespace())
        || ProtectedText::new(text, &config.dictionary).touches(&word)
    {
        return None;
    }
    let replacement = spell(text.clone())
        .await
        .into_iter()
        .find(|c| c.range == word)?
        .replacement;
    if original == replacement || replacement.is_empty() {
        return None;
    }
    let original = original.to_owned();
    // Reserve room for both words, the arrow and the capsule padding.
    let width = 46.0 + 8.0 * (original.len() + replacement.len()) as f64;
    let placed = placement(platform, &field, width).await?;
    let unchanged = async move || {
        matches!(focused_field(platform, &config).await, Ok(Focused::Field(now)) if now == field)
            && platform.spelling_context(&field).await.as_ref() == Some(&context)
            && placement(platform, &field, width).await == Some(placed)
    };
    if !unchanged().await {
        return None;
    }
    // Caret and selection changes need not generate a text or focus event.
    // Always expire, even if a re-read hangs.
    let stale = async move {
        loop {
            clock.sleep(Duration::from_millis(100)).await;
            if !unchanged().await {
                return;
            }
        }
    };
    Some(Hint {
        surface: SurfaceState::Spelling {
            original,
            replacement,
            placement: placed,
        },
        until: select(clock.sleep(Duration::from_secs(3)).boxed(), stale.boxed())
            .map(|_| ())
            .boxed(),
    })
}
