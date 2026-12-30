//! Always-on: check the focused field after the user pauses typing and report how many
//! Corrections it holds. Nothing here writes to the field.

use std::{
    collections::HashMap,
    task::{Context, Poll},
    time::{Duration, Instant},
};

use futures::{FutureExt, StreamExt, future::BoxFuture, stream::BoxStream};

use crate::{
    Clock, Config, CorrectionError, CorrectionRequest, Corrector, Invalidation, SurfaceError,
    Trigger,
    command::{Followed, follow, subscribe},
    correction::normalize_edits,
    correction_run::within_deadline,
    flow_log::FlowLog,
    focus::{Focused, focused_field},
    hotkey::hotkey_label,
    logline::Flow,
    platform::{FieldId, PlatformAdapter, PlatformError},
    surface::SurfacePlacement,
};

/// How long typing must stop before Always-on checks the field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Pause {
    Ms500,
    #[default]
    Ms700,
    Ms1200,
}

impl Pause {
    pub const ALL: [Self; 3] = [Self::Ms500, Self::Ms700, Self::Ms1200];

    pub fn duration(self) -> Duration {
        Duration::from_millis(u64::from(self.millis()))
    }

    pub fn millis(self) -> u32 {
        match self {
            Self::Ms500 => 500,
            Self::Ms700 => 700,
            Self::Ms1200 => 1200,
        }
    }

    /// The setting for a `config.toml` value, if it is one of the three allowed.
    pub fn from_millis(millis: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|pause| pause.millis() == millis)
    }
}

const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(30);

pub(crate) enum AlwaysOnEvent {
    Invalidated(Invalidation),
    PauseElapsed,
    Checked(Checked),
    /// A focus event was checked against the field the indicator belongs to.
    /// `true` means that field still has focus.
    FocusChecked(bool),
    /// The follow lookup for the indicator's field finished.
    Moved(Followed),
}

pub(crate) enum MoveOutcome<'a> {
    Redraw(&'a Shown),
    Hide,
}

/// What the indicator shows. A result equal to this is not drawn again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shown {
    pub(crate) field: FieldId,
    pub(crate) count: usize,
    pub(crate) hotkey: String,
    pub(crate) placement: Option<SurfacePlacement>,
}

pub(crate) enum Checked {
    ToFix(Shown),
    /// Nothing to report for the field: clean, blocked, a password or no field.
    Clear,
    /// The check could not finish. Keep whatever is shown.
    Failed(SurfaceError),
    /// This [`Corrector::source`] rate-limited the check. Keep whatever is shown.
    RateLimited(String),
    /// The source that would answer is still waiting out a rate limit, so nothing was
    /// sent. Keep whatever is shown.
    Held,
}

/// When each rate-limited [`Corrector::source`] may be asked again.
type Cooling = HashMap<String, Instant>;

/// Always-on state owned by `Core::run`: the watch subscription, the pause timer,
/// the running check and whether the indicator is on screen.
#[derive(Default)]
pub(crate) struct AlwaysOn<'a> {
    watch: Option<BoxStream<'a, Invalidation>>,
    timer: Option<BoxFuture<'a, ()>>,
    check: Option<BoxFuture<'a, Checked>>,
    cooling: Cooling,
    /// The error the last completed check failed with, so a failure that keeps
    /// repeating on every pause is logged once, not once per pause.
    last_failure: Option<SurfaceError>,
    /// Asks whether the indicator's field still has focus after a focus event.
    focus: Option<BoxFuture<'a, bool>>,
    /// When the last invalidation arrived. The pause counts from here.
    quiet_since: Option<Instant>,
    shown: Option<Shown>,
    /// Re-reads where the indicator's field is, so the capsule follows a dragged
    /// window. Runs only while the indicator is on screen.
    follow: Option<BoxFuture<'a, Followed>>,
}

impl<'a> AlwaysOn<'a> {
    pub(crate) fn set_enabled(&mut self, enabled: bool, platform: &'a impl PlatformAdapter) {
        match (enabled, self.watch.is_some()) {
            (true, false) => self.watch = Some(subscribe(platform.watch())),
            (false, true) => {
                self.watch = None;
                self.last_failure = None;
            }
            _ => {}
        }
    }

    /// Drop the pending pause and any running check. Returns whether an indicator was
    /// on screen, which the caller must dismiss.
    pub(crate) fn cancel(&mut self) -> bool {
        self.timer = None;
        self.check = None;
        self.focus = None;
        self.follow = None;
        self.shown.take().is_some()
    }

    pub(crate) fn restart_pause(&mut self, clock: &'a impl Clock, pause: Pause) {
        let now = clock.now();
        self.check = None;
        self.quiet_since = Some(now);
        self.timer = Some(clock.sleep_until(now + pause.duration()).boxed());
    }

    /// A new pause setting applies to a check that is already waiting: it still counts
    /// from the last invalidation.
    pub(crate) fn change_pause(&mut self, clock: &'a impl Clock, pause: Pause) {
        if let (Some(_), Some(since)) = (&self.timer, self.quiet_since) {
            self.timer = Some(clock.sleep_until(since + pause.duration()).boxed());
        }
    }

    /// After a focus event, find out whether the field behind the indicator lost focus.
    /// Focus events can come from unrelated objects while the same field keeps focus.
    pub(crate) fn confirm_focus(&mut self, platform: &'a impl PlatformAdapter, config: Config) {
        self.focus = self.shown.as_ref().map(|shown| {
            let field = shown.field.clone();
            async move {
                matches!(
                    focused_field(platform, &config).await,
                    Ok(Focused::Field(now)) if now == field
                )
            }
            .boxed()
        });
    }

    pub(crate) fn start_check(
        &mut self,
        platform: &'a impl PlatformAdapter,
        corrector: &'a impl Corrector,
        clock: &'a impl Clock,
        config: Config,
        log: FlowLog<'a>,
    ) {
        let now = clock.now();
        self.cooling.retain(|_, until| now < *until);
        // Do not even read the field for a source that is waiting.
        if self.cooling.contains_key(&corrector.source()) {
            log.attempt.discard();
            self.check = self
                .shown
                .is_some()
                .then(|| async { Checked::Held }.boxed());
            return;
        }
        let cooling = self.cooling.clone();
        self.check = Some(
            async move {
                let result = check(platform, corrector, clock, config, cooling, &log).await;
                match &result {
                    Checked::Failed(error) => log.attempt.failure(*error),
                    Checked::RateLimited(_) => log
                        .attempt
                        .failure(SurfaceError::Correction(CorrectionError::RateLimited)),
                    Checked::Clear | Checked::Held => log.attempt.discard(),
                    Checked::ToFix(_) => {}
                }
                result
            }
            .boxed(),
        );
    }

    /// Record a result. Returns false if the indicator already shows exactly this.
    pub(crate) fn show(&mut self, shown: &Shown) -> bool {
        let changed = self.shown.as_ref() != Some(shown);
        if changed {
            self.shown = Some(shown.clone());
        }
        changed
    }

    pub(crate) fn hide(&mut self) -> bool {
        self.focus = None;
        self.follow = None;
        self.shown.take().is_some()
    }

    /// Start following the indicator's field. Call after `show` changed the indicator.
    pub(crate) fn follow(&mut self, platform: &'a impl PlatformAdapter, clock: &'a impl Clock) {
        self.follow = self
            .shown
            .as_ref()
            .map(|shown| follow(platform, clock, shown.field.clone()).boxed());
    }

    /// Apply a follow result. A lost field hides the capsule; a failed geometry lookup
    /// leaves it where it is.
    pub(crate) fn moved(
        &mut self,
        followed: Followed,
        platform: &'a impl PlatformAdapter,
        clock: &'a impl Clock,
    ) -> Option<MoveOutcome<'_>> {
        if followed == Followed::Lost {
            return self.hide().then_some(MoveOutcome::Hide);
        }
        self.follow(platform, clock);
        let shown = self.shown.as_mut()?;
        let placement = match followed {
            Followed::Placed(placement) => Some(placement),
            Followed::Hidden => None,
            Followed::Lost | Followed::Unknown => return None,
        };
        if shown.placement == placement {
            return None;
        }
        shown.placement = placement;
        Some(MoveOutcome::Redraw(shown))
    }

    pub(crate) fn poll(
        &mut self,
        cx: &mut Context<'_>,
        clock: &impl Clock,
        log: &FlowLog<'_>,
    ) -> Poll<AlwaysOnEvent> {
        if let Some(watch) = &mut self.watch
            && let Poll::Ready(Some(invalidation)) = watch.poll_next_unpin(cx)
        {
            return Poll::Ready(AlwaysOnEvent::Invalidated(invalidation));
        }
        if let Some(focus) = &mut self.focus
            && let Poll::Ready(same) = focus.poll_unpin(cx)
        {
            self.focus = None;
            return Poll::Ready(AlwaysOnEvent::FocusChecked(same));
        }
        if let Some(follow) = &mut self.follow
            && let Poll::Ready(followed) = follow.poll_unpin(cx)
        {
            self.follow = None;
            return Poll::Ready(AlwaysOnEvent::Moved(followed));
        }
        if let Some(timer) = &mut self.timer
            && timer.poll_unpin(cx).is_ready()
        {
            self.timer = None;
            return Poll::Ready(AlwaysOnEvent::PauseElapsed);
        }
        if let Some(check) = &mut self.check
            && let Poll::Ready(result) = check.poll_unpin(cx)
        {
            self.check = None;
            let failure = match &result {
                Checked::Failed(error) => Some(*error),
                Checked::RateLimited(source) => {
                    self.cooling
                        .insert(source.clone(), clock.now() + RATE_LIMIT_COOLDOWN);
                    Some(SurfaceError::Correction(CorrectionError::RateLimited))
                }
                // Nothing was asked, so the story of the last failure goes on.
                Checked::Held => return Poll::Ready(AlwaysOnEvent::Checked(result)),
                Checked::Clear | Checked::ToFix(_) => None,
            };
            // Log a failure only when it is new. The same failure on the next
            // pause (a missing model, a lost bus) is one story; a check that
            // clears ends it, so the failure returning is news again.
            if let Some(error) = failure.filter(|error| self.last_failure != Some(*error)) {
                log.failure(error);
            }
            self.last_failure = failure;
            return Poll::Ready(AlwaysOnEvent::Checked(result));
        }
        Poll::Pending
    }
}

/// Look at the field only after the Blocklist and password rules allow it.
async fn check(
    platform: &impl PlatformAdapter,
    corrector: &impl Corrector,
    clock: &impl Clock,
    config: Config,
    cooling: Cooling,
    log: &FlowLog<'_>,
) -> Checked {
    let field: FieldId = match focused_field(platform, &config).await {
        Ok(Focused::Field(field)) => field,
        Ok(Focused::Blocked(_) | Focused::Password | Focused::NoField)
        | Err(SurfaceError::Platform(PlatformError::Changed | PlatformError::NoField)) => {
            return Checked::Clear;
        }
        Err(error) => return Checked::Failed(error),
    };
    // The Setup shortcut sample is for explicit offline practice only.
    if !matches!(platform.is_setup_practice(&field).await, Ok(false)) {
        return Checked::Clear;
    }
    let snapshot = match log.read(platform, &field).await {
        Ok(snapshot) => snapshot,
        Err(PlatformError::Changed | PlatformError::NoField) => return Checked::Clear,
        Err(error) => return Checked::Failed(SurfaceError::Platform(error)),
    };
    // The settings can change while the field is read. What the request names is what
    // answers it, so that is what must not be waiting, and what a rate limit holds back.
    let start =
        crate::english::passage_start(&snapshot.text, 0..snapshot.text.len(), snapshot.start != 0);
    let CorrectionRequest { source, parts } =
        corrector.prepare_with_start(snapshot.text.clone(), Flow::AlwaysOn, start);
    if cooling
        .get(&source)
        .is_some_and(|until| clock.now() < *until)
    {
        return Checked::Held;
    }
    // The capsule shows one count for the field, so it waits for the last part.
    let mut parts = within_deadline(parts, clock);
    let mut count = 0;
    let mut failed = None;
    while let Some(part) = parts.next().await {
        match part.and_then(|edits| normalize_edits(&snapshot.text, edits)) {
            Ok(edits) => count += edits.len(),
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    log.attempt.hints(count, failed);
    match failed {
        // What was found is there to fix, whatever the rest of the field holds.
        _ if count > 0 => {}
        Some(CorrectionError::RateLimited) => return Checked::RateLimited(source),
        Some(error) => return Checked::Failed(SurfaceError::Correction(error)),
        None => return Checked::Clear,
    }
    let placement = platform
        .locate_surface(&field)
        .await
        .ok()
        .and_then(|(_, placement)| placement);
    // The full count can include grammar changes that spelling-only Fix cannot apply.
    let trigger = if config.instant_spelling_only_fix {
        Trigger::Review
    } else {
        Trigger::Fix
    };
    let hotkey = hotkey_label(platform, &config.hotkeys, trigger).await;
    Checked::ToFix(Shown {
        field,
        count,
        hotkey,
        placement,
    })
}
