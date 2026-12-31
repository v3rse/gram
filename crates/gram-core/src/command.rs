mod peek;
mod revert;

use std::{
    collections::HashSet,
    future::poll_fn,
    ops::Range,
    pin::{Pin, pin},
    sync::Arc,
    task::Poll,
    time::{Duration, Instant},
};

use futures::{
    FutureExt, Stream, StreamExt,
    channel::oneshot,
    future::{BoxFuture, MaybeDone, maybe_done},
    stream::{self, BoxStream},
};

use crate::{
    AppliedCorrection, CaughtKey, Clock, Correction, CorrectionEngine, CorrectionPart, Corrector,
    DownloadError, DownloadProgress, HotkeyOverrides, Invalidation, Notice, PlatformAdapter,
    ReviewAction, ReviewKeys, RewriteAction, RewriteError, RewriteStream, Rewriter, SurfaceError,
    SurfaceFrame, SurfacePlacement, SurfaceState, Tone, Trigger, UpdateFeed, UpdateReport,
    always_on::{AlwaysOn, AlwaysOnEvent, Checked, MoveOutcome, Pause},
    correction_run::{Check, FixRun, Run, within_deadline},
    flow_log::FlowLog,
    focus::{Focused, focused_field, lookup_field},
    hotkey::hotkey_label,
    logline::{DiagnosticLog, EventCode, Field, Flow as LogFlow, Kind, Level, Outcome, Step},
    platform::{
        AppIdentity, EventStream, FieldId, GuardedReplace, PlatformError, PlatformResult,
        ReplaceGuard, ScreenRect, TextSnapshot,
    },
    review::{REVIEW_LEASE, ReviewSession},
    rewrite::{DownloadPrompt, PREVIEW_LEASE, REQUEST_DEADLINE, RewriteDraft, RewriteInput},
    sound::{Sound, Sounds},
    spelling_hint::{Spell, SpellingHint},
    update::{self, UpdateRun},
};

const UNDO_WINDOW: Duration = Duration::from_secs(4);
/// How long Esc stays caught during a Fix check before gram renews the lease.
const BUSY_ESCAPE_LEASE: Duration = Duration::from_secs(10);
/// How long Esc stays caught before gram renews the lease. A download can outlast any one lease,
/// but the lease must expire if the daemon hangs.
const DOWNLOAD_LEASE: Duration = Duration::from_secs(2 * 60);
/// How long after the Undo window gram waits for an in-flight capture and its keys.
const LATE_KEY_WAIT: Duration = Duration::from_millis(500);
/// How long the undo-skipped notice stays before it fades.
const UNDO_NOTICE_DURATION: Duration = Duration::from_secs(2);
/// How often a visible surface re-reads where its field is. With the lookup's own
/// time, a dragged window's surfaces settle within 200 ms.
const FOLLOW_INTERVAL: Duration = Duration::from_millis(100);
/// A Rewrite press this soon after the one that closed Review, or after the last press of that
/// run, belongs to it. The shell's double-click interval.
const DOUBLE_PRESS_INTERVAL: Duration = Duration::from_millis(500);
/// How long a notice or error capsule stays before it fades. The spec asks for 4 to 6 seconds.
const NOTICE_DURATION: Duration = Duration::from_secs(5);

/// The finish of Settings, onboarding, the status orb and writing pop-ups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurfaceTheme {
    #[default]
    Cobalt,
    Graphite,
    Ember,
}

impl SurfaceTheme {
    pub const ALL: [Self; 3] = [Self::Cobalt, Self::Graphite, Self::Ember];

    pub fn id(self) -> &'static str {
        match self {
            Self::Cobalt => "cobalt",
            Self::Graphite => "graphite",
            Self::Ember => "ember",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.id() == id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    // Keep ConfigChanged compact on the command queue.
    pub telemetry: Box<crate::telemetry::Settings>,
    pub theme: SurfaceTheme,
    /// Platform app IDs that gram must skip before reading text. Matching ignores ASCII case.
    pub blocklist: HashSet<String>,
    /// The user's own words, which are Protected text. Stored lowercase.
    pub dictionary: HashSet<String>,
    /// Start gram when the user logs in. On unless `config.toml` says otherwise.
    /// The platform turns the user unit on or off to match.
    pub launch_at_login: bool,
    /// Play the start, done and error sounds. `gram mute` and Settings turn this off.
    pub sounds: bool,
    /// Check for updates once a day. An update installs only when the user clicks.
    pub update_check: bool,
    /// Check the focused field when typing pauses and show how many Corrections it holds.
    /// Off by default. Always-on never writes to the field.
    pub always_on: bool,
    pub pause: Pause,
    /// Suggest spelling fixes while typing in Writing → Try it here. Off by default. It
    /// never reaches other apps and never runs a remote check.
    pub live_spelling_practice: bool,
    /// Display local spelling suggestions in other apps. Never changes the field.
    pub live_spelling_other_apps: bool,
    /// Labs: preview the complete batch before a second Fix can write it.
    pub peek_before_fix: bool,
    /// Labs: let a click undo one change during the seven-second Fix window.
    pub click_to_revert: bool,
    /// Labs: preview Fix with every proposed change checked.
    pub pre_checked_checklist: bool,
    /// Labs: use built-in spelling for explicit Fix, including Peek.
    pub instant_spelling_only_fix: bool,
    /// Labs: preload the installed local model when the daemon starts.
    pub warm_up_on_startup: bool,
    /// Labs: let the local model verify drafts from repeated text.
    pub speculative_decoding: bool,
    /// Which engine runs Corrections.
    pub correction_engine: CorrectionEngine,
    /// The global shortcuts the user chose; the platform's policy fills in the rest. The
    /// platform binds them. Surfaces name these when it cannot say what is bound.
    pub hotkeys: HotkeyOverrides,
}

/// The apps on the default Blocklist, each under every ID it is known by. Settings groups
/// aliases with the same friendly name into one row.
const KNOWN_APPS: [(&str, &str); 11] = [
    ("keepassxc", "KeePassXC"),
    ("org.keepassxc.keepassxc", "KeePassXC"),
    ("1password", "1Password"),
    ("com.onepassword.onepassword", "1Password"),
    ("bitwarden", "Bitwarden"),
    ("com.bitwarden.desktop", "Bitwarden"),
    ("com.1password.1password", "1Password"),
    ("com.agilebits.onepassword7", "1Password"),
    ("com.apple.Passwords", "Apple Passwords"),
    ("com.apple.keychainaccess", "Keychain Access"),
    ("in.sinew.Enpass-Desktop", "Enpass"),
];

/// The built-in Blocklist IDs, in the order Settings writes them.
pub const DEFAULT_BLOCKLIST: [&str; KNOWN_APPS.len()] = [
    KNOWN_APPS[0].0,
    KNOWN_APPS[1].0,
    KNOWN_APPS[2].0,
    KNOWN_APPS[3].0,
    KNOWN_APPS[4].0,
    KNOWN_APPS[5].0,
    KNOWN_APPS[6].0,
    KNOWN_APPS[7].0,
    KNOWN_APPS[8].0,
    KNOWN_APPS[9].0,
    KNOWN_APPS[10].0,
];

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: SurfaceTheme::default(),
            blocklist: DEFAULT_BLOCKLIST.into_iter().map(String::from).collect(),
            dictionary: HashSet::new(),
            launch_at_login: true,
            telemetry: Default::default(),
            sounds: true,
            update_check: true,
            always_on: false,
            pause: Pause::default(),
            live_spelling_practice: false,
            live_spelling_other_apps: false,
            peek_before_fix: false,
            click_to_revert: false,
            pre_checked_checklist: false,
            instant_spelling_only_fix: false,
            warm_up_on_startup: false,
            speculative_decoding: false,
            correction_engine: CorrectionEngine::default(),
            hotkeys: HotkeyOverrides::default(),
        }
    }
}

impl Config {
    /// Send the result in `Command::ConfigChanged` to apply it live.
    pub fn with_always_on(mut self, enabled: bool) -> Self {
        self.always_on = enabled;
        self
    }

    pub fn with_pause(mut self, pause: Pause) -> Self {
        self.pause = pause;
        self
    }

    /// Whether the Blocklist holds this app ID, by [`app_ids_match`].
    pub fn blocks(&self, app_id: &str) -> bool {
        self.blocklist.iter().any(|id| app_ids_match(id, app_id))
    }
}

/// The one rule for comparing app IDs: equal ignoring case, for any script. Saving, removing and
/// checking the Blocklist all use it, so an ID saved from Settings is the ID the check finds.
pub fn app_ids_match(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Trigger(Trigger),
    CaughtKey(CaughtKey),
    ConfigChanged(Config),
    Invalidated(Invalidation),
    /// The shell drew a preview or Review card. The card answers only after this.
    SurfaceDrawn(SurfaceFrame),
    /// A check box or single-change Undo on this exact change card.
    ChangeRow {
        frame: SurfaceFrame,
        row: usize,
    },
    /// A Review card button was clicked on `frame`.
    ReviewAction {
        frame: SurfaceFrame,
        action: ReviewAction,
    },
    /// A tone tab or button on a drawn Rewrite card.
    RewriteAction {
        frame: SurfaceFrame,
        action: RewriteAction,
    },
    /// Install the verified build Settings showed. Does nothing unless the offer
    /// still has this version and SHA-256.
    InstallUpdate {
        version: String,
        sha256_hex: String,
    },
    /// The add-on that is loaded is not the one this gram was built with.
    ShowUpdateNotice,
}

/// How a trigger affects callers waiting for a Fix reply.
pub enum TriggerRoute<'a> {
    /// Supersede any previous request, including when a trigger answers Review.
    New,
    /// Keep this caller separate while the field comparison is pending.
    ComparingFix,
    /// Wait for the same check.
    JoinFix,
    /// Answer with the completed result without presenting it again.
    RepeatFix(&'a SurfaceState),
    /// Only the new request failed or was overtaken by a caught key or expiry.
    CancelFix,
}

pub struct Core<P, C, T> {
    platform: P,
    corrector: C,
    spelling_corrector: Option<Box<dyn Corrector>>,
    local_spelling: Option<Box<Spell>>,
    clock: T,
    config: Config,
    rewriter: Option<Box<dyn Rewriter>>,
    rewrite_tone: Tone,
    remember_tone: Option<Box<dyn Fn(Tone) + Send + Sync>>,
    sounds: Sounds,
    update_feed: Option<Arc<dyn UpdateFeed>>,
    update_version: String,
    update_target: String,
    update_key: [u8; 32],
    update_report: Option<Box<dyn FnMut(UpdateReport) + Send>>,
    /// A check restored from the last run. `None` means gram has not checked yet.
    update_checked_at: Option<Instant>,
    update_checked_hook: Option<Box<dyn Fn() + Send>>,
    log: DiagnosticLog,
    telemetry: crate::telemetry::Recorder,
}

impl<P: PlatformAdapter, C: Corrector, T: Clock> Core<P, C, T> {
    pub fn new(platform: P, corrector: C, clock: T) -> Self {
        Self {
            platform,
            corrector,
            spelling_corrector: None,
            local_spelling: None,
            clock,
            config: Config::default(),
            rewriter: None,
            rewrite_tone: Tone::default(),
            remember_tone: None,
            sounds: Sounds::default(),
            update_feed: None,
            update_version: String::new(),
            update_target: String::new(),
            update_key: [0; 32],
            update_report: None,
            update_checked_at: None,
            update_checked_hook: None,
            log: DiagnosticLog::default(),
            telemetry: Default::default(),
        }
    }

    pub fn with_telemetry(mut self, recorder: crate::telemetry::Recorder) -> Self {
        self.telemetry = recorder;
        self
    }

    /// Use built-in spelling for the Setup sample and Instant spelling-only Fix.
    pub fn with_spelling_corrector(mut self, corrector: impl Corrector + 'static) -> Self {
        self.spelling_corrector = Some(Box::new(corrector));
        self
    }

    /// The spelling-only worker is independent of the configured Corrector.
    pub fn with_local_spelling(
        mut self,
        spell: impl Fn(String) -> BoxFuture<'static, Vec<Correction>> + Send + Sync + 'static,
    ) -> Self {
        self.local_spelling = Some(Box::new(spell));
        self
    }

    /// Check `feed` for a build newer than `current_version` for `target`, and accept
    /// one only when `public_key` verifies its signature and target platform. Nothing is
    /// installed until [`Command::InstallUpdate`].
    pub fn with_updates(
        mut self,
        current_version: impl Into<String>,
        target: impl Into<String>,
        public_key: [u8; 32],
        feed: impl UpdateFeed + 'static,
    ) -> Self {
        self.update_version = current_version.into();
        self.update_target = target.into();
        self.update_key = public_key;
        self.update_feed = Some(Arc::new(feed));
        self
    }

    /// Hear the result of a check. The callback must return at once.
    pub fn on_update(&mut self, report: impl FnMut(UpdateReport) + Send + 'static) {
        self.update_report = Some(Box::new(report));
    }

    /// Treat `checked_at` as the last check, so a restart does not look again
    /// until a day has passed. `None` checks on the next poll.
    pub fn restore_update_check(mut self, checked_at: Option<Instant>) -> Self {
        self.update_checked_at = checked_at;
        self
    }

    /// Called when a check starts, so the caller can remember the time.
    /// The callback must return at once.
    pub fn on_update_checked(&mut self, hook: impl Fn() + Send + 'static) {
        self.update_checked_hook = Some(Box::new(hook));
    }

    pub fn with_rewriter(mut self, rewriter: impl Rewriter + 'static) -> Self {
        self.rewriter = Some(Box::new(rewriter));
        self
    }

    pub fn with_log(mut self, log: DiagnosticLog) -> Self {
        self.log = log;
        self
    }

    /// Restore the last-used Tone and remember each change across all fields.
    pub fn with_tone_preference(
        mut self,
        tone: Tone,
        remember: impl Fn(Tone) + Send + Sync + 'static,
    ) -> Self {
        self.rewrite_tone = tone;
        self.remember_tone = Some(Box::new(remember));
        self
    }

    /// Send each sound to `sink`, right after the surface it goes with. Nothing is sent while
    /// `Config::sounds` is off. The sink must not wait: see [`crate::Sound`].
    pub fn set_sound_sink(&mut self, sink: impl FnMut(Sound) + Send + 'static) {
        self.sounds.set_sink(sink);
    }

    /// Call `silencer` when sounds are turned off, so a player can drop sounds that were already
    /// sent to the sink but have not started. Like the sink, it must not wait.
    pub fn set_sound_silencer(&mut self, silencer: impl FnMut() + Send + 'static) {
        self.sounds.set_silencer(silencer);
    }

    /// Run until the command stream closes. A started write finishes before
    /// the loop takes another command.
    pub async fn run(
        &mut self,
        commands: impl Stream<Item = Command> + Send,
        emit: impl FnMut(SurfaceState) + Send,
    ) {
        self.run_with_routes(commands, |_| {}, emit).await;
    }

    /// Tell the host how to route replies before a trigger can change the surface.
    pub async fn run_with_routes(
        &mut self,
        commands: impl Stream<Item = Command> + Send,
        mut route: impl FnMut(TriggerRoute<'_>) + Send,
        mut emit: impl FnMut(SurfaceState) + Send,
    ) {
        let log = &self.log;
        let now = || self.clock.now();
        let always_on_log = FlowLog::new(log, LogFlow::AlwaysOn, &now);
        let mut commands = pin!(commands);
        let mut active: Option<Flow<'_>> = None;
        let mut pending_fix: Option<PendingFix<'_>> = None;
        let mut always_on = AlwaysOn::default();
        let mut spelling = SpellingHint::default();
        // Set when the Rewrite shortcut closes Review: until then another press is ignored.
        let mut rewrite_held_until: Option<Instant> = None;
        let mut updates = match self.update_feed.clone() {
            Some(feed) => UpdateRun::new(
                self.update_version.clone(),
                self.update_target.clone(),
                self.update_key,
                feed,
                self.update_report.take(),
                self.config.update_check,
                self.update_checked_at,
                self.update_checked_hook.take(),
            ),
            None => UpdateRun::disabled(),
        };

        while let Some(event) = poll_fn(|cx| {
            // Only a comparison belongs to the old flow. A pending lookup
            // can be a new press in the field that just took focus.
            if matches!(pending_fix, Some(PendingFix::Compare(_)))
                && active
                    .as_ref()
                    .is_none_or(|flow| flow.lingering || flow.closing)
            {
                pending_fix = None;
                route(TriggerRoute::CancelFix);
            }
            // A key can arrive during the read itself. Keep its result until
            // capture, caught keys and the original deadline have had a turn.
            if let Some(request) = &mut pending_fix {
                request.poll(cx);
            }
            if let Some(flow) = &mut active
                && (flow.undo.is_some() || pending_fix.is_some())
            {
                // Capture may have kept a key before replying. Give that reply and any
                // caught key a turn before a trigger or focus event can drop the Undo.
                if let Some(arming) = &mut flow.arming
                    && let Poll::Ready(captured) = arming.capture.as_mut().poll(cx)
                {
                    let retry = arming.retry;
                    flow.arming = None;
                    return Poll::Ready(Some(Event::Armed { captured, retry }));
                }
                if let Some(keys) = &mut flow.keys
                    && let Poll::Ready(Some(key)) = keys.as_mut().poll_next(cx)
                {
                    return Poll::Ready(Some(Event::Command(Command::CaughtKey(key))));
                }
                if pending_fix.is_some()
                    && flow.undo.is_some()
                    && let Poll::Ready(result) = flow.job.as_mut().poll(cx)
                {
                    return Poll::Ready(Some(Event::Job(result)));
                }
            }
            if let Some(event) = pending_fix.as_mut().and_then(PendingFix::take_ready) {
                pending_fix = None;
                return Poll::Ready(Some(event));
            }
            // A selection check is optional. It may never hold up a key, a
            // command, the correction stream or either deadline.
            if let Some(flow) = &mut active
                && let Some(observe) = &mut flow.observe_selection
                && let Poll::Ready(result) = observe.as_mut().poll(cx)
            {
                flow.observe_selection = None;
                flow.selection_kept = result.ok();
            }
            // Typing or Esc can already be waiting when the next Fix arrives.
            if let Some(flow) = &mut active
                && flow.peek.is_some()
                && let Some(event) = poll_field_input(&mut flow.watch, flow.keys.as_mut(), cx)
            {
                return Poll::Ready(Some(event));
            }
            if let Poll::Ready(command) = commands.as_mut().poll_next(cx) {
                return Poll::Ready(command.map(Event::Command));
            }
            if let Poll::Ready(result) = updates.poll(&self.clock, cx) {
                return Poll::Ready(Some(Event::Checked(result)));
            }
            if let Poll::Ready(event) = always_on.poll(cx, &self.clock, &always_on_log) {
                return Poll::Ready(Some(Event::AlwaysOn(event)));
            }
            let Some(flow) = &mut active else {
                return spelling.poll(cx).map(|state| Some(Event::Spelling(state)));
            };
            if let Some(event) = flow.poll_card_capture(cx, &self.clock) {
                return Poll::Ready(Some(event));
            }
            if let Some(event) = poll_field_input(
                &mut flow.watch,
                flow.keys.as_mut().filter(|_| flow.card_capture.is_none()),
                cx,
            ) {
                return Poll::Ready(Some(event));
            }
            if let Some(follow) = &mut flow.follow
                && let Poll::Ready(placement) = follow.as_mut().poll(cx)
            {
                return Poll::Ready(Some(Event::Moved(placement)));
            }
            if let Some(renew) = &mut flow.lease_renew
                && renew.as_mut().poll(cx).is_ready()
            {
                return Poll::Ready(Some(Event::LeaseRenew));
            }
            if let Poll::Ready(result) = flow.job.as_mut().poll(cx) {
                return Poll::Ready(Some(Event::Job(result)));
            }
            // A preview owns a finished stream until the next Fix or dismissal.
            if let Some(check) = &mut flow.check
                && !matches!(flow.shown, Some(SurfaceState::Peek { .. }))
            {
                // A local check can do substantial work in one poll. An Escape or a new
                // command may have arrived in that time. Leave the part in the stream
                // until input has had its turn, so unrelated events cannot lose a part.
                if std::task::ready!(check.parts.as_mut().poll_peek(cx)).is_none() {
                    return Poll::Ready(Some(Event::Part(None)));
                }
                if let Poll::Ready(command) = commands.as_mut().poll_next(cx) {
                    return Poll::Ready(command.map(Event::Command));
                }
                if let Some(event) = poll_field_input(&mut flow.watch, flow.keys.as_mut(), cx) {
                    return Poll::Ready(Some(event));
                }
                return check
                    .parts
                    .as_mut()
                    .poll_next(cx)
                    .map(|part| Some(Event::Part(part)));
            }
            if let Some(draft) = &mut flow.rewrite
                && let Some(stream) = &mut draft.stream
            {
                return stream
                    .as_mut()
                    .poll_next(cx)
                    .map(|chunk| Some(Event::Rewrite(chunk)));
            }
            if let Some(prompt) = &mut flow.prompt
                && let Some(download) = &mut prompt.download
            {
                return download
                    .as_mut()
                    .poll_next(cx)
                    .map(|progress| Some(Event::Download(progress)));
            }
            Poll::Pending
        })
        .await
        {
            let now_time = self.clock.now();
            let expired = active.as_ref().is_some_and(|flow| {
                flow.undo
                    .as_ref()
                    .is_some_and(|(_, deadline)| now_time >= *deadline)
            });
            if pending_fix.is_some()
                && ((expired && matches!(pending_fix, Some(PendingFix::Compare(_))))
                    || matches!(
                        event,
                        Event::Command(Command::Trigger(_) | Command::CaughtKey(_))
                    )
                    || matches!(&event, Event::Command(Command::ConfigChanged(config))
                        if self.config.blocklist != config.blocklist
                            || self.config.instant_spelling_only_fix != config.instant_spelling_only_fix))
            {
                pending_fix = None;
                route(TriggerRoute::CancelFix);
            }
            // A repeat belongs to the preview even if it arrived during a cold check.
            // Never queue a press to run later when the draw guard opens.
            if matches!(event, Event::Command(Command::Trigger(Trigger::Fix)))
                && let Some(flow) = &mut active
                && let Some(peek) = &flow.peek
            {
                let Some(state @ SurfaceState::Peek { checked, .. }) = &flow.shown else {
                    route(TriggerRoute::JoinFix);
                    continue;
                };
                if !peek.ready(now_time) {
                    route(TriggerRoute::RepeatFix(state));
                    continue;
                }
                if checked.as_ref().is_some_and(|rows| !rows.contains(&true)) {
                    route(TriggerRoute::RepeatFix(state));
                    active = None;
                    emit(SurfaceState::Idle);
                    continue;
                }
                route(TriggerRoute::New);
                let field = flow.field.as_ref().unwrap();
                let (expected, _) = flow.fix_snapshot().unwrap();
                if verify_fix_field(&self.platform, &self.config, field)
                    .await
                    .is_err()
                    || !matches!(
                        compare_input(&self.platform, field, &expected).await,
                        Ok(FixInput::Same)
                    )
                    || flow.lease.is_none_or(|until| self.clock.now() >= until)
                {
                    active = None;
                    emit(SurfaceState::Idle);
                    continue;
                }
                let edits = flow.peek.take().unwrap().selected(checked.as_deref());
                flow.keys = None;
                flow.lease = None;
                take_part(
                    &mut active,
                    &self.platform,
                    &self.clock,
                    &self.config,
                    Some(Ok(edits)),
                    &mut emit,
                    &mut self.sounds,
                )
                .await;
                continue;
            }
            let mut fix_target = None;
            let event = match event {
                Event::Command(Command::Trigger(Trigger::Fix))
                    if let Some(flow) = &mut active
                        && flow.trigger == Trigger::Fix
                        && flow.prompt.is_none()
                        && !flow.lingering
                        && !flow.closing
                        && !expired =>
                {
                    if let Some(field) = flow.field.clone() {
                        route(TriggerRoute::ComparingFix);
                        flow.observe_selection = None;
                        pending_fix = Some(PendingFix::lookup(
                            &self.platform,
                            self.config.clone(),
                            field,
                        ));
                    } else {
                        // The first lookup may already describe a stale field. Neither
                        // request has started a check, so prepare their target afresh.
                        flow.job = prepare_field(
                            &self.platform,
                            self.config.clone(),
                            flow.log.clone(),
                            None,
                        )
                        .boxed();
                        route(TriggerRoute::JoinFix);
                    }
                    continue;
                }
                Event::CleanRepeat(Ok(None)) => {
                    route(TriggerRoute::RepeatFix(&notice_state(Notice::NothingToFix)));
                    continue;
                }
                Event::FixTarget(Err(_)) | Event::CleanRepeat(Err(_)) => {
                    route(TriggerRoute::CancelFix);
                    continue;
                }
                Event::FixTarget(Ok((previous, Focused::Field(field)))) if field == previous => {
                    if let Some(flow) = &mut active
                        && flow.field.as_ref() == Some(&field)
                        && !flow.lingering
                        && !flow.closing
                        && !expired
                    {
                        pending_fix = Some(flow.compare_fix(&self.platform, &self.config, field));
                    } else {
                        route(TriggerRoute::CancelFix);
                    }
                    continue;
                }
                Event::FixTarget(Ok((_, target))) | Event::CleanRepeat(Ok(Some(target))) => {
                    fix_target = Some(target);
                    Event::Command(Command::Trigger(Trigger::Fix))
                }
                Event::FixCompared(Ok(FixInput::New)) => {
                    let field = active
                        .as_ref()
                        .and_then(|flow| flow.field.clone())
                        .expect("only an active Fix compares its input");
                    fix_target = Some(Focused::Field(field));
                    Event::Command(Command::Trigger(Trigger::Fix))
                }
                other => other,
            };
            if matches!(event, Event::Command(Command::Trigger(_))) {
                route(TriggerRoute::New);
            }
            // The lease is the card's life. A command that arrives at or after its deadline
            // comes after the timer, whatever order the two became ready in. Where gram cannot
            // catch keys, the trigger keys answer or close the card, so check that the card's
            // field still has focus: a trigger can be ready before the focus event is.
            let restarts = matches!(event, Event::Command(Command::Trigger(_)));
            let lease_over = matches!(event, Event::Command(_))
                && active.as_ref().is_some_and(|flow| {
                    (flow.review.is_some() && flow.lease.is_some_and(|lease| now_time >= lease))
                        || flow.prompt.as_ref().is_some_and(|prompt| {
                            !prompt.is_downloading() && now_time >= prompt.deadline
                        })
                        || flow
                            .rewrite
                            .as_ref()
                            .is_some_and(|draft| draft.is_ready() && now_time >= draft.deadline)
                });
            let fallback_field = active
                .as_ref()
                .and_then(|flow| flow.review.as_ref())
                .filter(|review| {
                    !review.catches_keys && matches!(event, Event::Command(Command::Trigger(_)))
                })
                .map(|review| review.field().clone());
            let field_moved = match &fallback_field {
                Some(field) if !lease_over => {
                    !still_focused(&self.platform, &self.config, field).await
                }
                _ => false,
            };
            if lease_over || field_moved {
                active = None;
                // A trigger starts a new flow. Idle would answer the waiting
                // Fix command, which belongs to that flow, so only clear the card.
                emit(if restarts {
                    SurfaceState::Busy { placement: None }
                } else {
                    SurfaceState::Idle
                });
            }
            let event = match event {
                Event::Command(Command::RewriteAction { frame, action }) => {
                    let Some(field) = active
                        .as_ref()
                        .and_then(|flow| flow.rewrite_button_field(frame, action, now_time))
                    else {
                        continue;
                    };
                    // The click can arrive before the focus notification. Detach if focus
                    // moved, including from an in-progress download.
                    if !still_focused(&self.platform, &self.config, field).await {
                        active = None;
                        emit(SurfaceState::Idle);
                        continue;
                    }
                    Event::RewriteButton(action)
                }
                event => event,
            };
            match event {
                Event::Spelling(state) => {
                    always_on.hide();
                    emit(state);
                }
                Event::Checked(result) => update::note(&mut updates, result),
                Event::Command(Command::InstallUpdate {
                    version,
                    sha256_hex,
                }) => match updates.take_for_install(&version, &sha256_hex) {
                    Some(build) => {
                        if self.platform.install_and_restart(&build).await.is_ok() {
                            updates.installed(&build);
                        } else {
                            updates.restore(build);
                            if active.is_none() {
                                spelling.cancel();
                                active = Some(resting_flow(
                                    Trigger::Fix,
                                    FlowLog::new(log, Trigger::Fix.into(), &now),
                                ));
                                finish(
                                    &mut active,
                                    &self.platform,
                                    &self.clock,
                                    notice_state(Notice::UpdateFailed),
                                    &mut emit,
                                    &mut self.sounds,
                                )
                                .await;
                            }
                        }
                    }
                    // Settings showed an offer that has since changed. Show the current one.
                    None => updates.retell(),
                },
                Event::Command(Command::ShowUpdateNotice) => {
                    if active.is_none() {
                        spelling.cancel();
                        let fix =
                            hotkey_label(&self.platform, &self.config.hotkeys, Trigger::Fix).await;
                        active = Some(resting_flow(
                            Trigger::Fix,
                            FlowLog::new(log, Trigger::Fix.into(), &now),
                        ));
                        finish(
                            &mut active,
                            &self.platform,
                            &self.clock,
                            notice_state(Notice::Updated(fix)),
                            &mut emit,
                            &mut self.sounds,
                        )
                        .await;
                    }
                }
                // A second fast press of the shortcut that closed Review must not start a Rewrite.
                Event::Command(Command::Trigger(Trigger::Rewrite))
                    if active.is_none()
                        && rewrite_held_until.is_some_and(|until| now_time < until) =>
                {
                    rewrite_held_until = Some(now_time + DOUBLE_PRESS_INTERVAL);
                }
                // Where gram cannot catch keys in the field, Esc goes to the app, so the Rewrite
                // shortcut closes Review. A card not yet on screen is not closed, and the press
                // starts nothing.
                Event::Command(Command::Trigger(Trigger::Rewrite))
                    if active
                        .as_ref()
                        .and_then(|flow| flow.review.as_ref())
                        .is_some_and(|review| !review.catches_keys) =>
                {
                    if active
                        .as_ref()
                        .and_then(|flow| flow.review.as_ref())
                        .is_some_and(ReviewSession::is_drawn)
                    {
                        cancel_active_flow(&mut active, &self.rewriter, &mut emit);
                        rewrite_held_until = Some(now_time + DOUBLE_PRESS_INTERVAL);
                    }
                }
                // Where gram cannot catch keys in the field, the trigger keys answer Review.
                Event::Command(Command::Trigger(trigger @ (Trigger::Fix | Trigger::Review)))
                    if active
                        .as_ref()
                        .and_then(|flow| flow.review.as_ref())
                        .is_some_and(|review| !review.catches_keys) =>
                {
                    review_step(
                        &mut active,
                        &self.platform,
                        &self.clock,
                        trigger == Trigger::Fix,
                        &mut emit,
                        &mut self.sounds,
                    )
                    .await;
                }
                // The same keys pressed while that Review waits for its next sentence answer no
                // card. They must not start a Fix of the whole field instead.
                Event::Command(Command::Trigger(Trigger::Fix | Trigger::Review))
                    if active
                        .as_ref()
                        .and_then(|flow| flow.check.as_ref())
                        .is_some_and(Check::holds_triggers) => {}
                // The keys answer a card only once the shell has drawn it.
                Event::Command(Command::CaughtKey(
                    key @ (CaughtKey::Enter | CaughtKey::ShiftEnter),
                )) if active
                    .as_ref()
                    .and_then(|flow| flow.review.as_ref())
                    .is_some_and(ReviewSession::is_drawn) =>
                {
                    review_step(
                        &mut active,
                        &self.platform,
                        &self.clock,
                        key == CaughtKey::Enter,
                        &mut emit,
                        &mut self.sounds,
                    )
                    .await;
                }
                // A Review button click answers only the drawn card identified by `frame`, and
                // routes through the exact same step and close handlers as the keyboard shortcuts.
                Event::Command(Command::ReviewAction { frame, action })
                    if active
                        .as_ref()
                        .and_then(|flow| flow.review.as_ref())
                        .is_some_and(|review| review.matches_drawn_card(frame)) =>
                {
                    match action {
                        ReviewAction::Accept | ReviewAction::Skip => {
                            review_step(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                action == ReviewAction::Accept,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                        ReviewAction::Close => {
                            cancel_active_flow(&mut active, &self.rewriter, &mut emit);
                        }
                    }
                }
                Event::Command(
                    Command::Trigger(Trigger::Rewrite) | Command::CaughtKey(CaughtKey::Tab),
                )
                | Event::RewriteButton(RewriteAction::SelectTone(_))
                    if active
                        .as_ref()
                        .and_then(|flow| flow.rewrite.as_ref())
                        .is_some_and(|draft| self.clock.now() < draft.deadline) =>
                {
                    let flow = active.as_mut().unwrap();
                    let draft = flow.rewrite.as_mut().unwrap();
                    // A new Tone always starts from the original passage. The card stays
                    // up; Enter still checks the field has not changed before it writes.
                    let tone = match event {
                        Event::RewriteButton(RewriteAction::SelectTone(tone)) => tone,
                        _ => self.rewrite_tone.next(),
                    };
                    if tone == self.rewrite_tone {
                        continue;
                    }
                    self.rewrite_tone = tone;
                    if let Some(remember) = &self.remember_tone {
                        remember(tone);
                    }
                    let deadline = self.clock.now() + REQUEST_DEADLINE;
                    let stream = rewrite_stream(&self.rewriter, &draft.input.passage, tone);
                    draft.restart(stream, deadline);
                    flow.card_capture = rewrite_keys(&self.platform, draft);
                    flow.job = request_timeout(&self.clock, deadline).boxed();
                    emit(rewrite_state(flow, tone));
                }
                // Keep the drawn consent or progress card on repeated shortcut presses.
                // Fix has a waiting caller and must still issue a reply.
                Event::Command(Command::Trigger(
                    trigger @ (Trigger::Review | Trigger::Rewrite),
                )) if active
                    .as_ref()
                    .is_some_and(|flow| flow.trigger == trigger && flow.prompt.is_some()) => {}
                Event::Command(Command::Trigger(trigger)) => {
                    let flow_log =
                        FlowLog::new(log, trigger.into(), &now).tracking(&self.telemetry);
                    flow_log.record(
                        Level::Info,
                        EventCode::Trigger,
                        Field::result(Outcome::Started),
                    );
                    // A run of Rewrite presses ends at any other request.
                    rewrite_held_until = None;
                    let previous = active.take();
                    let hint = spelling.cancel();
                    let indicator = always_on.cancel() || hint;
                    if matches!(trigger, Trigger::Fix | Trigger::Review | Trigger::Rewrite) {
                        if indicator || previous.is_some_and(|flow| flow.placement.is_some()) {
                            // Dismiss the previous surface before a slow lookup can leave
                            // it on screen past its cancelled expiry timer.
                            emit(SurfaceState::Busy { placement: None });
                        }
                        let field = match &fix_target {
                            Some(Focused::Field(field)) => Some(field.clone()),
                            _ => None,
                        };
                        active = Some(Flow {
                            trigger,
                            log: flow_log.clone(),
                            job: prepare_field(
                                &self.platform,
                                self.config.clone(),
                                flow_log,
                                fix_target,
                            )
                            .boxed(),
                            check: None,
                            click_to_revert: trigger == Trigger::Fix && self.config.click_to_revert,
                            drawn_revert: None,
                            peek: (trigger == Trigger::Fix
                                && (self.config.peek_before_fix
                                    || self.config.pre_checked_checklist))
                                .then(peek::Peek::default),
                            spelling: None,
                            review: None,
                            field,
                            lease: None,
                            busy_lease: None,
                            lease_renew: None,
                            rewrite: None,
                            prompt: None,
                            watch: None,
                            keys: None,
                            card_capture: None,
                            undo: None,
                            observe_selection: None,
                            selection_kept: None,
                            placement: None,
                            lingering: false,
                            field_hidden: false,
                            follow: None,
                            shown: None,
                            arming: None,
                            closing: false,
                        });
                    } else if indicator || previous.is_some() {
                        emit(SurfaceState::Idle);
                    }
                }
                Event::Command(Command::CaughtKey(CaughtKey::Escape)) => {
                    stop_active_flow(
                        &mut active,
                        &self.platform,
                        &self.clock,
                        &self.rewriter,
                        &mut emit,
                        &mut self.sounds,
                    )
                    .await;
                }
                Event::RewriteButton(RewriteAction::Dismiss) => {
                    cancel_active_flow(&mut active, &self.rewriter, &mut emit);
                }
                Event::Command(Command::CaughtKey(CaughtKey::Enter))
                | Event::RewriteButton(RewriteAction::Download)
                    if active.as_ref().is_some_and(|flow| {
                        flow.prompt
                            .as_ref()
                            .is_some_and(|prompt| prompt.can_start(self.clock.now()))
                    }) =>
                {
                    let flow = active.as_mut().unwrap();
                    let prompt = flow.prompt.as_mut().unwrap();
                    let download = self
                        .rewriter
                        .as_ref()
                        .map(|rewriter| rewriter.download(flow.trigger, &prompt.offer))
                        .unwrap_or_else(|| stream::iter([Err(DownloadError::Failed)]).boxed());
                    prompt.start(download);
                    let deadline = self.clock.now() + DOWNLOAD_LEASE;
                    flow.card_capture = prompt_keys(&self.platform, prompt, deadline);
                    flow.job = lease_timer(&self.clock, deadline).boxed();
                    emit(rewrite_state(flow, self.rewrite_tone));
                }
                // A late capture reply has no key timestamps. Never let a queued
                // Enter approve text that may not have been drawn at the time.
                Event::Command(Command::CaughtKey(CaughtKey::Enter))
                    if active
                        .as_ref()
                        .and_then(|flow| flow.card_capture.as_ref())
                        .is_some_and(|capture| capture.crossed_draw) => {}
                Event::Command(Command::CaughtKey(CaughtKey::Enter))
                | Event::RewriteButton(RewriteAction::Accept)
                    if active.as_ref().is_some_and(|flow| {
                        flow.rewrite
                            .as_ref()
                            .is_some_and(|draft| draft.can_accept(self.clock.now()))
                    }) =>
                {
                    let flow = active.as_mut().unwrap();
                    flow.card_capture = None;
                    if flow.keys.take().is_some() {
                        emit(rewrite_state(flow, self.rewrite_tone));
                    }
                    let Some(draft) = flow.rewrite.take() else {
                        unreachable!();
                    };
                    let placement = flow.placement.expect("a Rewrite card is placed");
                    // Finish any started write before accepting another command.
                    match accept_rewrite(&self.platform, draft, flow.log.clone()).await {
                        Ok(undo) => {
                            let shown_at = self.clock.now();
                            start_undo(flow, &self.platform, &self.clock, undo, shown_at);
                            let state = SurfaceState::Rewritten {
                                shown_at,
                                placement,
                                undo_key: None,
                            };
                            flow.log.attempt.terminal(&state);
                            flow.shown = Some(state.clone());
                            emit(state);
                            self.sounds.play(Sound::Done);
                        }
                        Err(failure) => {
                            let state = match failure {
                                RewriteFailure::Stopped => notice_state(Notice::RewriteStopped),
                                RewriteFailure::Refused(error) => {
                                    failure_state(
                                        &self.platform,
                                        flow.log.clone(),
                                        Trigger::Rewrite,
                                        error,
                                    )
                                    .await
                                }
                            };
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                    }
                }
                Event::Command(Command::CaughtKey(CaughtKey::Undo)) => {
                    // The add-on kept this key from the app, and it keeps keys only inside
                    // the window, so the Undo is owed however late gram gets to it.
                    if let Some(flow) = &mut active
                        && let Some(placement) = flow.placement
                        && let Some((undo, _)) = flow.undo.take()
                    {
                        flow.keys = None;
                        flow.follow = None;
                        flow.arming = None;
                        let state = match undo.apply(&self.platform, flow.log.clone()).await {
                            Ok(None) => SurfaceState::Idle,
                            Ok(Some(notice)) => SurfaceState::Notice {
                                notice,
                                placement: Some(placement.for_undo_notice()),
                            },
                            Err(
                                SurfaceError::Platform(PlatformError::Changed)
                                | SurfaceError::WriteRefused(_),
                            ) => SurfaceState::Notice {
                                notice: Notice::UndoSkipped,
                                placement: Some(placement.for_undo_notice()),
                            },
                            Err(error) => {
                                failure_state(&self.platform, flow.log.clone(), flow.trigger, error)
                                    .await
                            }
                        };
                        finish(
                            &mut active,
                            &self.platform,
                            &self.clock,
                            state,
                            &mut emit,
                            &mut self.sounds,
                        )
                        .await;
                    }
                }
                Event::Command(Command::Invalidated(Invalidation::Text))
                    if active.as_ref().is_some_and(|flow| flow.peek.is_some()) =>
                {
                    active = None;
                    emit(SurfaceState::Idle);
                }
                // Focus events can come from unrelated windows or objects, so check
                // what holds focus before cancelling an active card, Rewrite, Undo,
                // or lingering feedback.
                Event::Command(Command::Invalidated(Invalidation::Focus))
                    if active.as_mut().is_some_and(|flow| {
                        flow.review.is_some()
                            || (flow.peek.is_some() && flow.field.is_some())
                            || flow.check.as_mut().and_then(Check::written_fix).is_some()
                            || flow.prompt.is_some()
                            || flow.trigger == Trigger::Rewrite
                            || flow.undo.is_some()
                            || flow.lingering
                            || (flow.trigger == Trigger::Review && flow.field.is_some())
                    }) =>
                {
                    let flow = active.as_mut().expect("a focus event has an active flow");
                    let cancel = !flow.still_focused(&self.platform, &self.config).await;
                    if cancel {
                        active = None;
                        emit(SurfaceState::Idle);
                    }
                }
                Event::Command(Command::CaughtKey(CaughtKey::ShiftEnter))
                | Event::RewriteButton(RewriteAction::NextPage) => {
                    if let Some(flow) = &mut active
                        && let Some(draft) = &mut flow.rewrite
                        && draft.next_page(self.clock.now())
                    {
                        emit(rewrite_state(flow, self.rewrite_tone));
                    }
                }
                Event::Command(Command::ChangeRow { frame, row }) => {
                    let Some(flow) = &mut active else { continue };
                    if let Some(peek) = &mut flow.peek {
                        if flow.lease.is_some_and(|until| now_time < until)
                            && let Some(state) = &mut flow.shown
                            && peek.toggle(state, frame, row)
                        {
                            emit(state.clone());
                        }
                    } else if !expired && flow.can_revert(frame, row) {
                        if pending_fix.take().is_some() {
                            route(TriggerRoute::CancelFix);
                        }
                        if let Some(state) = revert::one(
                            flow,
                            row,
                            &self.platform,
                            &self.config,
                            &self.clock,
                            &mut emit,
                        )
                        .await
                        {
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                    }
                }
                Event::Command(Command::SurfaceDrawn(frame)) => {
                    if let Some(flow) = &mut active {
                        if let Some(peek) = &mut flow.peek {
                            if matches!(flow.shown, Some(SurfaceState::Peek { frame: shown, .. }) if frame == shown)
                            {
                                peek.drawn(now_time);
                            }
                        } else if flow.click_to_revert && flow.undo.is_some() {
                            if matches!(&flow.shown, Some(SurfaceState::Applied { card: Some(card), .. }) if card.revert == Some(frame))
                            {
                                flow.drawn_revert = Some(frame);
                            }
                        } else if let Some(review) = &mut flow.review {
                            if review.confirm_draw(frame)
                                && !arm_review_keys(flow, &self.platform, &mut emit).await
                            {
                                active = None;
                                emit(SurfaceState::Idle);
                            }
                        } else if let Some(prompt) = &mut flow.prompt {
                            let now_time = self.clock.now();
                            if prompt.is_downloading() || now_time < prompt.deadline {
                                let was_drawn =
                                    prompt.can_start(now_time) || prompt.is_downloading();
                                prompt.confirm_draw(frame);
                                if !was_drawn && prompt.can_start(now_time) {
                                    let deadline = prompt.deadline;
                                    flow.card_capture =
                                        prompt_keys(&self.platform, prompt, deadline);
                                }
                            }
                        } else if let Some(draft) = &mut flow.rewrite
                            && self.clock.now() < draft.deadline
                        {
                            let was_visible = draft.visible;
                            let could_accept = draft.can_accept(now_time);
                            draft.confirm_draw(frame);
                            if !could_accept
                                && draft.can_accept(now_time)
                                && let Some(arming) = &mut flow.card_capture
                                && arming.can_have_keys()
                            {
                                arming.crossed_draw = true;
                            }
                            if !was_visible && draft.visible {
                                flow.card_capture = rewrite_keys(&self.platform, draft);
                            }
                        }
                    }
                }
                Event::Command(Command::ConfigChanged(config)) => {
                    // A finish change repaints in place, even during a spelling hint.
                    if self.config.theme != config.theme {
                        self.config.theme = config.theme;
                        if self.config == config {
                            continue;
                        }
                    }
                    let blocklist_changed = self.config.blocklist != config.blocklist;
                    let launch_at_login_changed =
                        config.launch_at_login != self.config.launch_at_login;
                    let launch_at_login = config.launch_at_login;
                    let stale_preview = active.as_ref().is_some_and(|flow| flow.peek.is_some())
                        && (config.peek_before_fix != self.config.peek_before_fix
                            || config.pre_checked_checklist != self.config.pre_checked_checklist
                            || config.dictionary != self.config.dictionary
                            || config.hotkeys != self.config.hotkeys);
                    let mode_changed =
                        self.config.instant_spelling_only_fix != config.instant_spelling_only_fix;
                    let flow_ended =
                        (blocklist_changed || stale_preview) && active.take().is_some();
                    if !config.click_to_revert
                        && let Some(flow) = &mut active
                        && flow.click_to_revert
                    {
                        flow.click_to_revert = false;
                        if flow.undo.is_some()
                            && let Some(SurfaceState::Applied {
                                card: Some(card), ..
                            }) = &mut flow.shown
                            && card.revert.take().is_some()
                        {
                            emit(flow.shown.clone().unwrap());
                        }
                    }
                    // Stop the old engine before its next write. Leave Undo and
                    // downloads the writer already approved alone.
                    if mode_changed
                        && active.as_ref().is_some_and(|flow| {
                            flow.trigger == Trigger::Fix
                                && flow.undo.is_none()
                                && !flow.lingering
                                && !flow
                                    .prompt
                                    .as_ref()
                                    .is_some_and(DownloadPrompt::is_downloading)
                        })
                    {
                        stop_active_flow(
                            &mut active,
                            &self.platform,
                            &self.clock,
                            &self.rewriter,
                            &mut emit,
                            &mut self.sounds,
                        )
                        .await;
                    }
                    let indicator_ended = (blocklist_changed || mode_changed || !config.always_on)
                        && always_on.cancel();
                    let hint_ended = spelling.cancel();
                    if flow_ended || indicator_ended || hint_ended {
                        emit(SurfaceState::Idle);
                    }
                    always_on.set_enabled(
                        config.always_on || config.live_spelling_other_apps,
                        &self.platform,
                    );
                    if config.pause != self.config.pause {
                        always_on.change_pause(&self.clock, config.pause);
                    }
                    self.sounds.set_enabled(config.sounds);
                    updates.set_enabled(config.update_check);
                    self.config = config;
                    // Only a change of the setting talks to the platform. Reading
                    // the unit on every config edit would block the command loop.
                    if launch_at_login_changed {
                        let outcome = self.platform.set_autostart(launch_at_login).await;
                        let (level, result) = if outcome.is_ok() {
                            (Level::Info, Outcome::Ok)
                        } else {
                            (Level::Warn, Outcome::Failed)
                        };
                        log.record(
                            level,
                            EventCode::Setup,
                            &[Field::step(Step::Autostart), Field::result(result)],
                        );
                    }
                }
                Event::AlwaysOn(AlwaysOnEvent::Invalidated(invalidation)) => {
                    // A flow owns the field until it ends, including its own writes.
                    if active.is_none() {
                        if invalidation == Invalidation::Focus {
                            // The event may come from an object other than the field.
                            always_on.confirm_focus(&self.platform, self.config.clone());
                        }
                        if spelling.cancel() {
                            emit(SurfaceState::Idle);
                        }
                        if self.config.always_on {
                            always_on.restart_pause(&self.clock, self.config.pause);
                        }
                        if invalidation == Invalidation::Text
                            && self.config.live_spelling_other_apps
                            && let Some(spell) = self.local_spelling.as_deref()
                        {
                            spelling.start(&self.platform, &self.clock, self.config.clone(), spell);
                        }
                    }
                }
                Event::AlwaysOn(AlwaysOnEvent::FocusChecked(same_field)) => {
                    if !same_field && active.is_none() && always_on.hide() {
                        emit(SurfaceState::Idle);
                    }
                }
                Event::AlwaysOn(AlwaysOnEvent::Moved(followed)) => {
                    match always_on.moved(followed, &self.platform, &self.clock) {
                        Some(MoveOutcome::Redraw(shown)) => emit(SurfaceState::ToFix {
                            count: shown.count,
                            hotkey: shown.hotkey.clone(),
                            shown_at: self.clock.now(),
                            placement: shown.placement,
                        }),
                        Some(MoveOutcome::Hide) => emit(SurfaceState::Idle),
                        None => {}
                    }
                }
                Event::AlwaysOn(AlwaysOnEvent::PauseElapsed) => {
                    if active.is_none() {
                        if spelling.cancel() {
                            emit(SurfaceState::Idle);
                        }
                        always_on.start_check(
                            &self.platform,
                            &self.corrector,
                            &self.clock,
                            self.config.clone(),
                            always_on_log.clone(),
                            self.telemetry.clone(),
                        );
                    }
                }
                Event::AlwaysOn(AlwaysOnEvent::Checked(checked)) => match checked {
                    Checked::ToFix(shown) => {
                        if always_on.show(&shown) {
                            always_on.follow(&self.platform, &self.clock);
                            emit(SurfaceState::ToFix {
                                count: shown.count,
                                hotkey: shown.hotkey,
                                shown_at: self.clock.now(),
                                placement: shown.placement,
                            });
                        }
                    }
                    Checked::Clear
                    | Checked::Failed(_)
                    | Checked::RateLimited(_)
                    | Checked::Held => {
                        if always_on.hide() {
                            emit(SurfaceState::Idle);
                        }
                    }
                },
                Event::Command(
                    Command::CaughtKey(_)
                    | Command::Invalidated(_)
                    | Command::ReviewAction { .. }
                    | Command::RewriteAction { .. },
                )
                | Event::RewriteButton(_) => {}
                Event::RenewRewriteKeys => {
                    let flow = active.as_mut().unwrap();
                    flow.card_capture =
                        rewrite_keys(&self.platform, flow.rewrite.as_ref().unwrap());
                }
                Event::CardArmed(Ok(())) => {
                    emit(rewrite_state(active.as_ref().unwrap(), self.rewrite_tone));
                }
                Event::CardArmed(Err(PlatformError::Changed | PlatformError::NoField)) => {
                    active = None;
                    emit(SurfaceState::Idle);
                }
                Event::CardArmed(Err(_)) => {
                    let flow = active.as_mut().unwrap();
                    if let Some(draft) = &mut flow.rewrite {
                        draft.use_pointer_controls();
                    } else if let Some(prompt) = &mut flow.prompt {
                        prompt.use_pointer_controls();
                    }
                    emit(rewrite_state(flow, self.rewrite_tone));
                }
                Event::KeysEnded => {
                    handle_keys_ended(
                        &mut active,
                        &self.platform,
                        &self.clock,
                        self.rewrite_tone,
                        &self.config,
                        &mut emit,
                    )
                    .await;
                }
                Event::Armed { captured, retry } => {
                    let Some(flow) = &mut active else { continue };
                    let Some((_, deadline)) = &flow.undo else {
                        continue;
                    };
                    let late = self.clock.now() >= *deadline;
                    match captured {
                        // The add-on may have kept a key before this late answer.
                        Ok(keys) if late => {
                            if !flow.closing {
                                close_undo(flow, &self.clock, &mut emit);
                            }
                            flow.keys = Some(keys.fuse().boxed());
                        }
                        Ok(keys) if flow.placement.is_some() => {
                            flow.keys = Some(keys.fuse().boxed());
                            set_undo_cue(flow, Some(self.platform.undo_label()), &mut emit);
                        }
                        // Nothing is held and the capsule is already gone.
                        Err(_) if flow.closing => active = None,
                        // An ended key stream has the loop check focus and try once more.
                        Err(_) if !late && flow.placement.is_some() && retry => {
                            flow.keys = Some(stream::empty().boxed());
                        }
                        // Nobody wants it: dropping a stream releases the keys.
                        _ => {}
                    }
                }
                Event::LeaseRenew => {
                    if let Some(flow) = &mut active {
                        if flow.busy_lease.is_some()
                            && flow.review.is_none()
                            && flow.undo.is_none()
                            && !flow.lingering
                        {
                            let deadline = self.clock.now() + BUSY_ESCAPE_LEASE;
                            flow.busy_lease = Some(deadline);
                            flow.lease_renew = Some(self.clock.sleep_until(deadline).boxed());
                            if flow.placement.and_then(|placement| placement.orb).is_some()
                                && let Some(field) = flow.field.clone()
                            {
                                flow.keys = Some(renew_escape_key(
                                    &self.platform,
                                    field,
                                    deadline,
                                    flow.keys.take(),
                                ));
                            }
                        } else {
                            flow.lease_renew = None;
                        }
                    }
                }
                Event::Moved(followed) => {
                    let flow = active.as_mut().expect("only active flows follow");
                    let placement = match followed {
                        Followed::Placed(placement) => Some(placement),
                        // The field scrolled or clipped out of sight: take the surface away.
                        Followed::Hidden => None,
                        // A failed lookup leaves the surface where it is.
                        Followed::Unknown => flow.placement,
                        Followed::Lost => {
                            active = None;
                            emit(SurfaceState::Idle);
                            continue;
                        }
                    };
                    let field = flow.field.clone().expect("a followed flow has a field");
                    flow.follow = Some(follow(&self.platform, &self.clock, field).boxed());
                    // Like Review, a preview stays at the position where it was drawn.
                    if matches!(flow.shown, Some(SurfaceState::Peek { .. })) {
                        if placement.is_none() {
                            active = None;
                            emit(SurfaceState::Idle);
                        }
                        continue;
                    }
                    // Review and Rewrite use the card drawn at the original placement.
                    if flow.trigger == Trigger::Fix
                        && flow.placement != placement
                        && let Some(shown) = flow.shown.take()
                    {
                        let was_hidden = flow.placement.is_none();
                        flow.placement = placement;
                        let mut moved = match shown {
                            SurfaceState::Applied {
                                changes,
                                skipped,
                                shown_at,
                                partial,
                                interrupted,
                                undo_key,
                                ..
                            } => SurfaceState::Applied {
                                card: revert::card(flow, changes.len()),
                                changes,
                                skipped,
                                shown_at,
                                placement,
                                partial,
                                interrupted,
                                undo_key,
                            },
                            _ => SurfaceState::Busy { placement },
                        };
                        if placement.is_none() {
                            // Nothing is on screen, so no key is caught.
                            flow.keys = None;
                            flow.arming = None;
                            if let SurfaceState::Applied { undo_key, .. } = &mut moved {
                                *undo_key = None;
                            }
                        } else if was_hidden {
                            if flow.undo.is_some() {
                                arm_undo(flow, &self.platform, true);
                            } else {
                                flow.keys = regain_keys(&self.platform, flow, placement);
                            }
                        }
                        flow.shown = Some(moved.clone());
                        emit(moved);
                    }
                }
                Event::FixTarget(_) | Event::CleanRepeat(_) => {
                    unreachable!("a Fix target is routed before dispatch")
                }
                Event::FixCompared(result) => {
                    let flow = active
                        .as_mut()
                        .expect("only an active Fix compares its input");
                    if matches!(result, Ok(FixInput::Preparing))
                        && flow.check.is_some()
                        && let Some(field) = flow.field.clone()
                    {
                        // The first read finished while the repeat verified focus.
                        pending_fix = Some(flow.compare_fix(&self.platform, &self.config, field));
                        continue;
                    }
                    if let Ok(FixInput::Written { selected }) = result {
                        flow.selection_kept = Some(selected);
                    }
                    route(match &flow.shown {
                        _ if result.is_err() || expired => TriggerRoute::CancelFix,
                        Some(state @ SurfaceState::Applied { .. }) => {
                            TriggerRoute::RepeatFix(state)
                        }
                        _ => TriggerRoute::JoinFix,
                    });
                }
                Event::Part(part) => {
                    let clean = take_part(
                        &mut active,
                        &self.platform,
                        &self.clock,
                        &self.config,
                        part,
                        &mut emit,
                        &mut self.sounds,
                    )
                    .await;
                    if let Some((field, input)) = clean
                        && let Some(request) = pending_fix.take()
                    {
                        pending_fix = Some(request.after_clean(
                            &self.platform,
                            self.config.clone(),
                            field,
                            input,
                        ));
                        continue;
                    }
                    // This part may have changed the expected text. A stale
                    // comparison must not mistake our own write for new input.
                    if matches!(pending_fix, Some(PendingFix::Compare(_)))
                        && let Some(flow) = &mut active
                        && !flow.lingering
                        && let Some(field) = flow.field.clone()
                    {
                        pending_fix = Some(flow.compare_fix(&self.platform, &self.config, field));
                    }
                }
                Event::Rewrite(chunk) => {
                    let flow = active.as_mut().unwrap();
                    let draft = flow.rewrite.as_mut().unwrap();
                    let progress = match chunk {
                        Some(Ok(chunk)) if chunk.is_empty() => continue,
                        Some(Ok(chunk)) => draft.append(&chunk),
                        Some(Err(error)) => Err(error),
                        None => {
                            let deadline = self.clock.now() + PREVIEW_LEASE;
                            draft.complete(deadline).map(|()| {
                                flow.job = dismiss_at(&self.clock, deadline).boxed();
                                // Keep any request that can already have caught a
                                // key, including a retry past its focus checks.
                                if let Some(arming) = &mut flow.card_capture
                                    && arming.can_have_keys()
                                {
                                    arming.renew = true;
                                } else {
                                    flow.card_capture = rewrite_keys(&self.platform, draft);
                                }
                            })
                        }
                    };
                    match progress {
                        Ok(()) => emit(rewrite_state(flow, self.rewrite_tone)),
                        Err(error) => {
                            flow.rewrite = None;
                            flow.keys = None;
                            flow.card_capture = None;
                            let state = failure_state(
                                &self.platform,
                                flow.log.clone(),
                                Trigger::Rewrite,
                                SurfaceError::Rewrite(error),
                            )
                            .await;
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                    }
                }
                Event::Download(progress) => {
                    let flow = active.as_mut().unwrap();
                    match progress {
                        Some(Ok(progress)) => {
                            if flow.prompt.as_mut().unwrap().record(progress) {
                                emit(rewrite_state(flow, self.rewrite_tone));
                            }
                        }
                        None => {
                            let prompt = flow.prompt.take().unwrap();
                            flow.card_capture = None;
                            flow.keys = None;
                            if let Some(input) = prompt.rewrite {
                                emit(start_draft(
                                    &self.rewriter,
                                    &self.clock,
                                    self.rewrite_tone,
                                    flow,
                                    input,
                                    prompt.rect,
                                ));
                            } else {
                                // A download can outlast the original edit. Ask for a fresh trigger.
                                let state = notice_state(Notice::ModelReady(flow.trigger));
                                finish(
                                    &mut active,
                                    &self.platform,
                                    &self.clock,
                                    state,
                                    &mut emit,
                                    &mut self.sounds,
                                )
                                .await;
                            }
                        }
                        Some(Err(DownloadError::Cancelled)) => {
                            // Cancelled explicitly (e.g. from Settings while this toast was
                            // attached): close quietly without showing an error capsule.
                            flow.prompt = None;
                            flow.keys = None;
                            active = None;
                            emit(SurfaceState::Idle);
                        }
                        Some(Err(error)) => {
                            flow.prompt = None;
                            flow.keys = None;
                            flow.card_capture = None;
                            // The daemon download watcher logs download failures once; build
                            // the error capsule directly here so attached toasts don't duplicate.
                            let state = SurfaceState::Error {
                                error: SurfaceError::Download(error),
                                hotkey: self.platform.bind_label(flow.trigger).await.ok(),
                                placement: None,
                            };
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                    }
                }
                Event::Job(result) => {
                    let flow = active.as_mut().expect("only active flows run jobs");
                    match result {
                        Ok(JobResult::FieldFound { field, practice }) => {
                            if practice
                                || (flow.trigger == Trigger::Fix
                                    && self.config.instant_spelling_only_fix)
                            {
                                if practice {
                                    flow.log.practice();
                                    flow.click_to_revert = false;
                                    flow.peek = None;
                                }
                                // Neither the Setup sample nor spelling-only Fix can fall back to AI.
                                let Some(corrector) = self
                                    .spelling_corrector
                                    .as_deref()
                                    .filter(|_| flow.trigger == Trigger::Fix)
                                else {
                                    finish(
                                        &mut active,
                                        &self.platform,
                                        &self.clock,
                                        notice_state(Notice::NoTextField),
                                        &mut emit,
                                        &mut self.sounds,
                                    )
                                    .await;
                                    continue;
                                };
                                flow.spelling = Some(corrector);
                            }
                            if flow.trigger == Trigger::Fix {
                                flow.field = Some(field.clone());
                            }
                            flow.job = locate_field(&self.platform, field, flow.trigger).boxed();
                        }
                        // The normal focus, password and Blocklist guards have passed.
                        // Ask before reading text when a Correction needs local files.
                        Ok(JobResult::FieldLocated {
                            field,
                            placement,
                            field_hidden,
                        }) if flow.trigger != Trigger::Rewrite
                            && flow.spelling.is_none()
                            && let Some(rewriter) = self.rewriter.as_deref()
                            && let Some(offer) = rewriter.download_offer(flow.trigger) =>
                        {
                            flow.peek = None;
                            flow.field_hidden = field_hidden;
                            flow.field = Some(field.clone());
                            flow.placement = placement.map(SurfacePlacement::for_card);
                            if let Some(placement) = flow.placement
                                && let Some(rect) = placement.rewrite_rect()
                            {
                                flow.watch = Some(subscribe(self.platform.watch()));
                                flow.follow = Some(
                                    follow(&self.platform, &self.clock, field.clone()).boxed(),
                                );
                                let catches_keys =
                                    self.platform.can_catch_keys(&field).await.unwrap_or(false);
                                let prompt = DownloadPrompt::new(
                                    field,
                                    catches_keys,
                                    rect,
                                    placement.card_slot.above,
                                    offer,
                                    self.clock.now() + PREVIEW_LEASE,
                                );
                                offer_download(flow, prompt, rewriter, &self.platform, &self.clock);
                                emit(rewrite_state(flow, self.rewrite_tone));
                            } else {
                                finish(
                                    &mut active,
                                    &self.platform,
                                    &self.clock,
                                    notice_state(Notice::DownloadModel),
                                    &mut emit,
                                    &mut self.sounds,
                                )
                                .await;
                            }
                        }
                        Ok(JobResult::FieldLocated {
                            field,
                            placement,
                            field_hidden,
                        }) if flow.trigger == Trigger::Review => {
                            flow.field_hidden = field_hidden;
                            flow.placement = placement;
                            flow.field = Some(field.clone());
                            let Some((placement, rect)) = placement
                                .and_then(|placement| Some((placement, placement.review_rect()?)))
                            else {
                                // Review needs its card. Without room or a placed field, keys
                                // stay with the app, as with a Fix that has no surface.
                                finish(
                                    &mut active,
                                    &self.platform,
                                    &self.clock,
                                    notice_state(Notice::NoReviewCard),
                                    &mut emit,
                                    &mut self.sounds,
                                )
                                .await;
                                continue;
                            };
                            flow.watch = Some(subscribe(self.platform.watch()));
                            flow.follow =
                                Some(follow(&self.platform, &self.clock, field.clone()).boxed());
                            flow.keys = placement.orb.map(|_| {
                                catch_keys(
                                    &self.platform,
                                    field.clone(),
                                    &[CaughtKey::Escape],
                                    Some(self.clock.now() + REVIEW_LEASE),
                                )
                            });
                            emit(SurfaceState::Busy {
                                placement: Some(placement),
                            });
                            flow.job =
                                read_passage(&self.platform, field, Some(rect), flow.log.clone())
                                    .boxed();
                        }
                        Ok(JobResult::PassageRead {
                            field,
                            snapshot,
                            passage,
                            review_rect,
                        }) => {
                            let parts = crate::correction_run::passage_parts(
                                flow.spelling.unwrap_or(&self.corrector),
                                &snapshot,
                                passage.clone(),
                                &self.config.dictionary,
                                flow.trigger.into(),
                            );
                            let run = match review_rect {
                                Some(rect) => {
                                    let mut review =
                                        ReviewSession::new(field, snapshot, passage, rect);
                                    *review.hotkeys = self.config.hotkeys.clone();
                                    Run::Review(Some(review))
                                }
                                None => Run::Fix(FixRun::new(field, snapshot, passage)),
                            };
                            let parts = within_deadline(parts, &self.clock);
                            flow.check = Some(Check::new(parts, run));
                            flow.job = futures::future::pending().boxed();
                        }
                        Ok(JobResult::FieldLocated {
                            field,
                            placement,
                            field_hidden,
                        }) if flow.trigger == Trigger::Rewrite => {
                            flow.field_hidden = field_hidden;
                            let placement = placement.map(SurfacePlacement::for_card);
                            flow.placement = placement;
                            flow.field = Some(field.clone());
                            if let Some(rect) =
                                placement.and_then(|placement| placement.rewrite_rect())
                            {
                                flow.watch = Some(subscribe(self.platform.watch()));
                                flow.follow = Some(
                                    follow(&self.platform, &self.clock, field.clone()).boxed(),
                                );
                                flow.job =
                                    prepare_rewrite(&self.platform, field, rect, flow.log.clone())
                                        .boxed();
                            } else {
                                let notice = if self
                                    .rewriter
                                    .as_ref()
                                    .and_then(|rewriter| rewriter.download_offer(flow.trigger))
                                    .is_some()
                                {
                                    Notice::DownloadModel
                                } else {
                                    Notice::NoRewritePreview
                                };
                                finish(
                                    &mut active,
                                    &self.platform,
                                    &self.clock,
                                    notice_state(notice),
                                    &mut emit,
                                    &mut self.sounds,
                                )
                                .await;
                            }
                        }
                        Ok(JobResult::FieldLocated {
                            field,
                            placement,
                            field_hidden,
                        }) => {
                            flow.field_hidden = field_hidden;
                            flow.watch = Some(subscribe(self.platform.watch()));
                            // Decision (GRAM-29 over GRAM-30): Esc is caught only while a gram
                            // surface is on screen. Before the orb is placed, or when the
                            // field has none, Esc goes to the app. A new trigger still cancels.
                            if placement.and_then(|placement| placement.orb).is_some() {
                                let deadline = self.clock.now() + BUSY_ESCAPE_LEASE;
                                flow.busy_lease = Some(deadline);
                                flow.lease_renew = Some(self.clock.sleep_until(deadline).boxed());
                                flow.keys = Some(catch_keys(
                                    &self.platform,
                                    field.clone(),
                                    &[CaughtKey::Escape],
                                    Some(deadline),
                                ));
                            }
                            flow.placement = placement;
                            if placement.is_some() {
                                flow.follow = Some(
                                    follow(&self.platform, &self.clock, field.clone()).boxed(),
                                );
                            }
                            let state = SurfaceState::Busy { placement };
                            flow.shown = Some(state.clone());
                            emit(state);
                            self.sounds.play(Sound::Start);
                            flow.job =
                                read_passage(&self.platform, field, None, flow.log.clone()).boxed();
                        }
                        Ok(JobResult::RewriteReady { input, rect }) => {
                            if let Some(rewriter) = self.rewriter.as_deref()
                                && let Some(offer) = rewriter.download_offer(flow.trigger)
                            {
                                let above = flow
                                    .placement
                                    .is_some_and(|placement| placement.card_slot.above);
                                let mut prompt = DownloadPrompt::new(
                                    input.field.clone(),
                                    input.catches_keys,
                                    rect,
                                    above,
                                    offer,
                                    self.clock.now() + PREVIEW_LEASE,
                                );
                                prompt.rewrite = Some(input);
                                offer_download(flow, prompt, rewriter, &self.platform, &self.clock);
                                emit(rewrite_state(flow, self.rewrite_tone));
                            } else {
                                let state = start_draft(
                                    &self.rewriter,
                                    &self.clock,
                                    self.rewrite_tone,
                                    flow,
                                    input,
                                    rect,
                                );
                                emit(state);
                            }
                        }
                        Ok(JobResult::DownloadLease) => {
                            if let Some(prompt) = flow.prompt.as_ref()
                                && prompt.is_downloading()
                            {
                                let deadline = self.clock.now() + DOWNLOAD_LEASE;
                                flow.card_capture = prompt_keys(&self.platform, prompt, deadline);
                                flow.job = lease_timer(&self.clock, deadline).boxed();
                            }
                        }
                        Ok(JobResult::UndoExpired) => {
                            if flow.arming.is_some() {
                                // The add-on may have kept a key while its reply was in flight.
                                close_undo(flow, &self.clock, &mut emit);
                            } else {
                                active = None;
                                emit(SurfaceState::Idle);
                            }
                        }
                        Ok(JobResult::LetGo) => active = None,
                        Ok(JobResult::Done(state)) => {
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                        Err(error) => {
                            if flow.trigger == Trigger::Rewrite {
                                flow.rewrite = None;
                                flow.prompt = None;
                                flow.keys = None;
                                flow.card_capture = None;
                            }
                            let state = failure_state(
                                &self.platform,
                                flow.log.clone(),
                                flow.trigger,
                                error,
                            )
                            .await;
                            finish(
                                &mut active,
                                &self.platform,
                                &self.clock,
                                state,
                                &mut emit,
                                &mut self.sounds,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }
}

fn poll_field_input(
    watch: &mut Option<BoxStream<'_, Invalidation>>,
    keys: Option<&mut BoxStream<'_, CaughtKey>>,
    cx: &mut std::task::Context<'_>,
) -> Option<Event> {
    if let Some(watch) = watch
        && let Poll::Ready(Some(invalidation)) = watch.as_mut().poll_next(cx)
    {
        return Some(Event::Command(Command::Invalidated(invalidation)));
    }
    if let Some(keys) = keys
        && let Poll::Ready(key) = keys.as_mut().poll_next(cx)
    {
        return Some(match key {
            Some(key) => Event::Command(Command::CaughtKey(key)),
            None => Event::KeysEnded,
        });
    }
    None
}

struct Flow<'a> {
    trigger: Trigger,
    log: FlowLog<'a>,
    /// A Fix or Review check. Peek keeps the completed check until confirmation.
    check: Option<Check<'a>>,
    peek: Option<peek::Peek>,
    click_to_revert: bool,
    drawn_revert: Option<SurfaceFrame>,
    spelling: Option<&'a dyn Corrector>,
    review: Option<ReviewSession>,
    /// The field the flow targets, once known.
    field: Option<FieldId>,
    /// When the Review or Peek card and its keys expire.
    lease: Option<Instant>,
    /// Current Esc lease deadline while a Fix check is running.
    busy_lease: Option<Instant>,
    lease_renew: Option<BoxFuture<'a, ()>>,
    rewrite: Option<RewriteDraft<'a>>,
    /// The consent card, before and during a download. Never together with `rewrite`.
    prompt: Option<DownloadPrompt<'a>>,
    job: BoxFuture<'a, Result<JobResult, SurfaceError>>,
    watch: Option<BoxStream<'a, Invalidation>>,
    keys: Option<BoxStream<'a, CaughtKey>>,
    card_capture: Option<CardCapture<'a>>,
    undo: Option<(Undo, Instant)>,
    /// Only a confirmed observation distinguishes a cleared selection from
    /// an editor that never restored it.
    observe_selection: Option<BoxFuture<'a, PlatformResult<bool>>>,
    selection_kept: Option<bool>,
    placement: Option<SurfacePlacement>,
    /// A notice or error is on screen and the flow only waits for it to fade.
    lingering: bool,
    field_hidden: bool,
    /// Checks for silent focus loss. Fix also follows the field's position.
    follow: Option<BoxFuture<'a, Followed>>,
    /// The orb or capsule on screen, redrawn when the field moves.
    shown: Option<SurfaceState>,
    /// The undo keys being captured, while the capsule is already on screen.
    arming: Option<Arming<'a>>,
    /// The undo window closed and the capsule left, but a kept key may still arrive.
    closing: bool,
}

enum FixInput {
    New,
    /// The original check had not yet read its input when verification began.
    Preparing,
    Same,
    Written {
        selected: bool,
    },
}

type FixTarget = Result<(FieldId, Focused), SurfaceError>;
/// A match shares the clean result. A different input needs a new check.
type CleanRepeat = Result<Option<Focused>, SurfaceError>;

enum PendingFix<'a> {
    /// The press owns this lookup, even if a focus event retires the old Fix.
    Lookup(MaybeDone<BoxFuture<'a, FixTarget>>),
    /// Once the same field is confirmed, the comparison belongs to its flow.
    Compare(MaybeDone<BoxFuture<'a, PlatformResult<FixInput>>>),
    /// Only a press that overlapped the check can still share its clean result.
    Clean(MaybeDone<BoxFuture<'a, CleanRepeat>>),
}

impl<'a> PendingFix<'a> {
    fn lookup(platform: &'a impl PlatformAdapter, config: Config, previous: FieldId) -> Self {
        Self::Lookup(maybe_done(
            async move {
                let target = lookup_field(platform, &config, Some(&previous)).await?;
                if let Focused::Field(field) = &target
                    && *field != previous
                {
                    // This reply may have been in flight while focus moved on.
                    verify_fix_field(platform, &config, field)
                        .await
                        .map_err(SurfaceError::Platform)?;
                }
                Ok((previous, target))
            }
            .boxed(),
        ))
    }

    fn after_clean(
        self,
        platform: &'a impl PlatformAdapter,
        config: Config,
        field: FieldId,
        input: TextSnapshot,
    ) -> Self {
        Self::Clean(maybe_done(
            async move {
                // Finish the press's own lookup or read, even if the notice fades.
                // A new lookup here could redirect a delayed press to a third field.
                let compared = match self {
                    Self::Lookup(lookup) => {
                        let (_, target) = completed(lookup).await?;
                        if !matches!(&target, Focused::Field(id) if *id == field) {
                            return Ok(Some(target));
                        }
                        FixInput::Preparing
                    }
                    Self::Compare(compare) => {
                        completed(compare).await.map_err(SurfaceError::Platform)?
                    }
                    Self::Clean(_) => unreachable!("a check finishes once"),
                };
                verify_fix_field(platform, &config, &field)
                    .await
                    .map_err(SurfaceError::Platform)?;
                let result = match compared {
                    FixInput::Preparing => compare_input(platform, &field, &input).await,
                    other => Ok(other),
                };
                match result {
                    Ok(FixInput::Same) => Ok(None),
                    Ok(_) | Err(PlatformError::Changed) => Ok(Some(Focused::Field(field))),
                    Err(error) => Err(SurfaceError::Platform(error)),
                }
            }
            .boxed(),
        ))
    }

    fn poll(&mut self, cx: &mut std::task::Context<'_>) {
        let _ = match self {
            Self::Lookup(job) => Pin::new(job).poll(cx),
            Self::Compare(job) => Pin::new(job).poll(cx),
            Self::Clean(job) => Pin::new(job).poll(cx),
        };
    }

    fn take_ready(&mut self) -> Option<Event> {
        match self {
            Self::Lookup(job) => Pin::new(job).take_output().map(Event::FixTarget),
            Self::Compare(job) => Pin::new(job).take_output().map(Event::FixCompared),
            Self::Clean(job) => Pin::new(job).take_output().map(Event::CleanRepeat),
        }
    }
}

async fn completed<T>(mut job: MaybeDone<BoxFuture<'_, T>>) -> T {
    (&mut job).await;
    Pin::new(&mut job)
        .take_output()
        .expect("completed Fix lookup or comparison")
}

async fn compare_input(
    platform: &impl PlatformAdapter,
    field: &FieldId,
    expected: &TextSnapshot,
) -> PlatformResult<FixInput> {
    let now = platform.read(field).await?;
    Ok(if now == *expected {
        FixInput::Same
    } else {
        FixInput::New
    })
}

/// A repeat can be interrupted by Undo. Check the original field without
/// replacing the target that key needs.
async fn verify_fix_field(
    platform: &impl PlatformAdapter,
    config: &Config,
    field: &FieldId,
) -> PlatformResult<()> {
    let app = fix_app(platform, config).await?;
    platform.verify_field(&app, field).await
}

async fn fix_app(platform: &impl PlatformAdapter, config: &Config) -> PlatformResult<AppIdentity> {
    let Some(app) = platform.focused_app().await? else {
        return Err(PlatformError::Changed);
    };
    if config.blocks(&app.id) {
        return Err(PlatformError::Changed);
    }
    Ok(app)
}

impl Flow<'_> {
    fn poll_card_capture(
        &mut self,
        cx: &mut std::task::Context<'_>,
        clock: &impl Clock,
    ) -> Option<Event> {
        let arming = self.card_capture.as_mut()?;
        let now = clock.now();
        if self
            .rewrite
            .as_ref()
            .is_some_and(|draft| now >= draft.deadline)
            || self
                .prompt
                .as_ref()
                .is_some_and(|prompt| !prompt.is_downloading() && now >= prompt.deadline)
        {
            return None;
        }
        // Keep the old stream alive through renewal. Both Rewrite streams
        // share one queue, so only poll the new one.
        if let Some(request) = &mut arming.request {
            let Poll::Ready(result) = request.as_mut().poll(cx) else {
                return None;
            };
            match result {
                Err(error) => return Some(self.finish_card_capture(Err(error))),
                Ok(keys) => {
                    self.keys = Some(keys);
                    arming.request = None;
                }
            }
        }
        // Dispatch a key caught before the reply in this very turn. A Tone
        // change can replace the stream on the next turn. Leave all other
        // actions in the shared queue, and show hints only once a
        // poll actually waits for input instead of reporting closure.
        let keys = self.keys.as_mut().expect("installed card capture");
        Some(match keys.poll_next_unpin(cx) {
            Poll::Ready(Some(key)) => Event::Command(Command::CaughtKey(key)),
            Poll::Ready(None) => self.finish_card_capture(Err(PlatformError::Unavailable)),
            Poll::Pending => self.finish_card_capture(Ok(())),
        })
    }

    fn finish_card_capture(&mut self, result: PlatformResult<()>) -> Event {
        let arming = self.card_capture.take().expect("pending card capture");
        if let Err(error) = result {
            self.keys = None;
            // A streaming lease can end before its reply, even on a retry.
            // Recheck focus once for the completed preview's own lease.
            let renew = arming.renew
                && matches!(
                    error,
                    PlatformError::Unavailable | PlatformError::Unsupported
                );
            if arming.retry || renew {
                return Event::KeysEnded;
            }
        } else if arming.renew {
            return Event::RenewRewriteKeys;
        }
        Event::CardArmed(result)
    }

    async fn still_focused(&mut self, platform: &impl PlatformAdapter, config: &Config) -> bool {
        let Some(field) = &self.field else {
            return false;
        };
        if self.trigger == Trigger::Fix {
            // Retiring a Fix must not publish a competing target while
            // a new press is looking up the field that took focus.
            verify_fix_field(platform, config, field).await.is_ok()
        } else {
            still_focused(platform, config, field).await
        }
    }

    fn compare_fix<'a>(
        &mut self,
        platform: &'a impl PlatformAdapter,
        config: &Config,
        field: FieldId,
    ) -> PendingFix<'a> {
        // A late observation could be looking at a selection the user just made.
        self.observe_selection = None;
        let kept = self.selection_kept;
        let snapshot = self.fix_snapshot();
        let config = config.clone();
        PendingFix::Compare(maybe_done(
            async move {
                verify_fix_field(platform, &config, &field).await?;
                let Some((expected, written)) = snapshot else {
                    return Ok(FixInput::Preparing);
                };
                let result = if written {
                    platform
                        .written_selection(&field, &expected)
                        .await
                        .map(|selection| {
                            // Until the editor confirms which it did, either the resized
                            // passage or a collapsed selection can be our own write.
                            let selected = selection.is_some();
                            if kept.is_some_and(|was| was != selected)
                                || selected && selection != expected.selection
                            {
                                FixInput::New
                            } else {
                                FixInput::Written { selected }
                            }
                        })
                } else {
                    compare_input(platform, &field, &expected).await
                };
                match result {
                    Ok(FixInput::New) | Err(PlatformError::Changed) => {
                        // A change during the read can be lost focus. Never turn
                        // a delayed reply into a trigger in another field.
                        verify_fix_field(platform, &config, &field).await?;
                        Ok(FixInput::New)
                    }
                    other => other,
                }
            }
            .boxed(),
        ))
    }

    fn fix_snapshot(&self) -> Option<(TextSnapshot, bool)> {
        let (expected, written) = if let Some((undo, _)) = &self.undo {
            (&undo.expected, true)
        } else if let Some(Run::Fix(fix)) = self.check.as_ref().map(|check| &check.run) {
            fix.snapshot()
        } else {
            return None;
        };
        Some((expected.clone(), written))
    }

    fn rewrite_button_field(
        &self,
        frame: SurfaceFrame,
        action: RewriteAction,
        now: Instant,
    ) -> Option<&FieldId> {
        if let Some(draft) = &self.rewrite {
            return (action != RewriteAction::Download && draft.matches_drawn_card(frame, now))
                .then_some(&draft.input.field);
        }
        let prompt = self.prompt.as_ref()?;
        (matches!(action, RewriteAction::Download | RewriteAction::Dismiss)
            && prompt.matches_drawn_card(frame, now))
        .then_some(&prompt.field)
    }
}

struct CardCapture<'a> {
    /// None while dispatching actions already waiting on the new stream.
    request: Option<BoxFuture<'a, PlatformResult<EventStream<CaughtKey>>>>,
    /// Only recovery can still be waiting on a replaceable focus check.
    before_arm: Option<oneshot::Receiver<()>>,
    /// The last page became acceptable while the request was in flight.
    crossed_draw: bool,
    retry: bool,
    /// Completion changed the deadline or keys before this request returned.
    renew: bool,
}

impl CardCapture<'_> {
    fn can_have_keys(&mut self) -> bool {
        // Completion and the final draw can both ask about the same request.
        // Once arming starts, keep that fact after consuming the notice.
        self.before_arm
            .take_if(|notice| matches!(notice.try_recv(), Ok(Some(()))));
        self.before_arm.is_none()
    }
}

struct Arming<'a> {
    capture: BoxFuture<'a, PlatformResult<EventStream<CaughtKey>>>,
    /// A failed first try is followed by a focus check and one more.
    retry: bool,
}

enum Event {
    Command(Command),
    FixTarget(FixTarget),
    CleanRepeat(CleanRepeat),
    FixCompared(PlatformResult<FixInput>),
    Checked(update::CheckResult),
    AlwaysOn(AlwaysOnEvent),
    Spelling(SurfaceState),
    Job(Result<JobResult, SurfaceError>),
    KeysEnded,
    RenewRewriteKeys,
    CardArmed(PlatformResult<()>),
    /// The capture of the undo keys finished.
    Armed {
        captured: PlatformResult<EventStream<CaughtKey>>,
        retry: bool,
    },
    LeaseRenew,
    Moved(Followed),
    /// The next part of the passage was checked. `None` after the last one.
    Part(Option<CorrectionPart>),
    Rewrite(Option<Result<String, RewriteError>>),
    RewriteButton(RewriteAction),
    Download(Option<Result<DownloadProgress, DownloadError>>),
}

// One job runs at a time, so the unused bytes of a small result do not add up.
#[allow(clippy::large_enum_variant)]
enum JobResult {
    /// The focused field passed the privacy checks. Its bounds are still to come.
    FieldFound {
        field: FieldId,
        practice: bool,
    },
    FieldLocated {
        field: FieldId,
        placement: Option<SurfacePlacement>,
        field_hidden: bool,
    },
    /// The text to check: the selection, else the whole field.
    PassageRead {
        field: FieldId,
        snapshot: TextSnapshot,
        passage: Range<usize>,
        /// Where the Review card goes. `None` for a Fix.
        review_rect: Option<ScreenRect>,
    },
    RewriteReady {
        input: RewriteInput,
        rect: ScreenRect,
    },
    /// The Esc lease of a running download is about to run out.
    DownloadLease,
    /// The undo window of the outcome on screen is over.
    UndoExpired,
    /// The wait for a late key is over.
    LetGo,
    Done(SurfaceState),
}

fn resting_flow<'a>(trigger: Trigger, log: FlowLog<'a>) -> Flow<'a> {
    Flow {
        trigger,
        log,
        check: None,
        peek: None,
        click_to_revert: false,
        drawn_revert: None,
        spelling: None,
        review: None,
        field: None,
        lease: None,
        busy_lease: None,
        lease_renew: None,
        rewrite: None,
        prompt: None,
        job: async { Ok(JobResult::Done(SurfaceState::Idle)) }.boxed(),
        watch: None,
        keys: None,
        card_capture: None,
        undo: None,
        observe_selection: None,
        selection_kept: None,
        placement: None,
        lingering: true,
        field_hidden: false,
        follow: None,
        shown: None,
        arming: None,
        closing: false,
    }
}

fn notice_state(notice: Notice) -> SurfaceState {
    SurfaceState::Notice {
        notice,
        placement: None,
    }
}

async fn failure_state(
    platform: &impl PlatformAdapter,
    log: FlowLog<'_>,
    trigger: Trigger,
    error: SurfaceError,
) -> SurfaceState {
    log.failure(error);
    match error {
        SurfaceError::WriteRefused(_) | SurfaceError::Platform(PlatformError::Changed) => {
            notice_state(Notice::TextChanged)
        }
        SurfaceError::Platform(PlatformError::NoField) => notice_state(Notice::NoTextField),
        // No accessibility root on an app that grows one after a restart.
        // `focus` walks that tree again and drops the last field, so the name
        // comes from the window list instead.
        SurfaceError::Platform(PlatformError::NeedsRestart) => {
            let name = match platform.focused_app().await {
                Ok(Some(app)) => friendly_app_name(&app.name),
                _ => "this app".into(),
            };
            notice_state(Notice::RestartApp(name))
        }
        error => SurfaceState::Error {
            error,
            hotkey: platform.bind_label(trigger).await.ok(),
            placement: None,
        },
    }
}

/// End a flow with its last surface. Notices and errors stay up for `NOTICE_DURATION`,
/// then go idle; a new trigger or a focus change dismisses them sooner.
async fn finish<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    mut state: SurfaceState,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) {
    if let Some(flow) = active.as_ref() {
        flow.log.attempt.terminal(&state);
    }
    if let SurfaceState::Notice { placement, .. } | SurfaceState::Error { placement, .. } =
        &mut state
        && let Some(flow) = active
    {
        if placement.is_none() {
            *placement = flow.placement;
        }
        if placement.is_none()
            && !flow.field_hidden
            && let Ok((window, area)) = platform.notice_anchor().await
        {
            *placement = SurfacePlacement::for_window_bottom(window, area);
        }
        flow.placement = *placement;
        flow.watch
            .get_or_insert_with(|| subscribe(platform.watch()));
        let duration = match state {
            SurfaceState::Notice {
                notice: Notice::UndoSkipped | Notice::UndoPartlyApplied | Notice::UndoUnverified,
                ..
            } => UNDO_NOTICE_DURATION,
            _ => NOTICE_DURATION,
        };
        let deadline = clock.now() + duration;
        flow.keys = None;
        flow.card_capture = None;
        flow.busy_lease = None;
        flow.lease_renew = None;
        flow.undo = None;
        flow.arming = None;
        flow.closing = false;
        flow.check = None;
        flow.peek = None;
        flow.review = None;
        flow.follow = None;
        flow.rewrite = None;
        flow.prompt = None;
        flow.lingering = true;
        flow.job = async move {
            clock.sleep_until(deadline).await;
            Ok(JobResult::Done(SurfaceState::Idle))
        }
        .boxed();
    } else {
        *active = None;
    }
    let sound = Sound::for_state(&state);
    emit(state);
    if let Some(sound) = sound {
        sounds.play(sound);
    }
}

fn catch_keys<'a>(
    platform: &'a impl PlatformAdapter,
    field: FieldId,
    keys: &'static [CaughtKey],
    deadline: Option<Instant>,
) -> BoxStream<'a, CaughtKey> {
    subscribe(async move { platform.catch_keys(&field, keys, deadline).await })
}

/// What one follow lookup found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Followed {
    Placed(SurfacePlacement),
    /// The lookup worked, but the field is out of sight or has no room for a surface.
    Hidden,
    /// The field lost focus, changed, or is no longer accessible.
    Lost,
    /// The geometry lookup failed temporarily. The surfaces stay where they are.
    Unknown,
}

/// After one `FOLLOW_INTERVAL`, look up where the field is now.
pub(crate) async fn follow(
    platform: &impl PlatformAdapter,
    clock: &impl Clock,
    field: FieldId,
) -> Followed {
    clock.sleep(FOLLOW_INTERVAL).await;
    match platform.locate_surface(&field).await {
        Ok((_, placement)) => placement.map_or(Followed::Hidden, Followed::Placed),
        Err(PlatformError::Changed | PlatformError::NoField | PlatformError::AccessDenied) => {
            Followed::Lost
        }
        Err(_) => Followed::Unknown,
    }
}

async fn handle_keys_ended<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    tone: Tone,
    config: &Config,
    emit: &mut impl FnMut(SurfaceState),
) {
    let Some(flow) = active.as_mut() else {
        return;
    };
    if flow.closing {
        *active = None;
        return;
    }
    flow.keys = None;
    flow.card_capture = None;
    // Withdraw hints before any focus, shortcut or capture lookup can block.
    if let Some(review) = &mut flow.review {
        if review.catches_keys && review.is_drawn() {
            emit(pending_review(flow.placement, review));
        }
    } else if flow.rewrite.is_some() || flow.prompt.is_some() {
        emit(rewrite_state(flow, tone));
    }
    // The cue goes the moment capture ends, before anything slow.
    if flow
        .undo
        .as_ref()
        .is_some_and(|(_, deadline)| clock.now() < *deadline)
    {
        set_undo_cue(flow, None, emit);
    }
    let Some(field) = flow.field.clone() else {
        return;
    };
    if let Some(draft) = &flow.rewrite {
        // Keep polling the provider, buttons and deadline during recovery.
        // Completion can supersede the focus checks until capture starts.
        if clock.now() < draft.deadline && draft.visible && draft.input.catches_keys {
            let config = config.clone();
            let keys = draft.keys();
            let deadline = draft.deadline;
            let (arming, before_arm) = oneshot::channel();
            flow.card_capture = Some(CardCapture {
                before_arm: Some(before_arm),
                crossed_draw: false,
                retry: false,
                renew: false,
                request: Some(
                    async move {
                        if !still_focused(platform, &config, &field).await {
                            return Err(PlatformError::Changed);
                        }
                        platform
                            .catch_keys_with_notice(&field, keys, Some(deadline), || {
                                let _ = arming.send(());
                            })
                            .await
                    }
                    .boxed(),
                ),
            });
        }
        return;
    }
    if !flow.still_focused(platform, config).await {
        *active = None;
        emit(SurfaceState::Idle);
        return;
    }
    if matches!(flow.shown, Some(SurfaceState::Peek { .. })) {
        *active = None;
        emit(SurfaceState::Idle);
        return;
    }
    let now = clock.now();
    if let Some(review) = flow.review.as_mut() {
        if flow.lease.is_some_and(|lease| now >= lease) {
            *active = None;
            emit(SurfaceState::Idle);
            return;
        }
        if review.is_drawn() && review.catches_keys && !arm_review_keys(flow, platform, emit).await
        {
            *active = None;
            emit(SurfaceState::Idle);
        }
        return;
    }
    if let Some(prompt) = flow.prompt.as_mut() {
        let downloading = prompt.is_downloading();
        if !downloading && now >= prompt.deadline {
            *active = None;
            emit(SurfaceState::Idle);
            return;
        }
        if prompt.catches_keys {
            let deadline = if downloading {
                clock.now() + DOWNLOAD_LEASE
            } else {
                prompt.deadline
            };
            let mut arming = arm_card(platform, field, prompt.keys(), deadline);
            arming.retry = false;
            flow.card_capture = Some(arming);
            if downloading {
                flow.job = lease_timer(clock, deadline).boxed();
            }
        }
        return;
    }
    if let Some((_, deadline)) = &flow.undo {
        if now < *deadline && flow.placement.is_some() {
            arm_undo(flow, platform, false);
        }
        return;
    }
    let escape_deadline = flow
        .busy_lease
        .or((flow.trigger == Trigger::Review && !flow.lingering).then(|| now + REVIEW_LEASE));
    if let Some(deadline) = escape_deadline
        && flow.placement.and_then(|p| p.orb).is_some()
        && now < deadline
        && let Ok(stream) = platform
            .catch_keys(&field, &[CaughtKey::Escape], Some(deadline))
            .await
    {
        flow.keys = Some(stream.boxed());
    }
}

fn renew_escape_key<'a>(
    platform: &'a impl PlatformAdapter,
    field: FieldId,
    deadline: Instant,
    previous: Option<BoxStream<'a, CaughtKey>>,
) -> BoxStream<'a, CaughtKey> {
    subscribe(async move {
        // Keep the old lease until the adapter replaces it so Esc stays caught.
        let renewed = platform
            .catch_keys(&field, &[CaughtKey::Escape], Some(deadline))
            .await;
        drop(previous);
        renewed
    })
}

/// Catch Esc again once a field under a running check is back in sight.
fn regain_keys<'a>(
    platform: &'a impl PlatformAdapter,
    flow: &Flow<'a>,
    placement: Option<SurfacePlacement>,
) -> Option<BoxStream<'a, CaughtKey>> {
    let field = flow.field.clone()?;
    let deadline = flow.busy_lease?;
    placement?
        .orb
        .map(|_| catch_keys(platform, field, &[CaughtKey::Escape], Some(deadline)))
}

async fn dismiss_at(clock: &impl Clock, deadline: Instant) -> Result<JobResult, SurfaceError> {
    clock.sleep_until(deadline).await;
    Ok(JobResult::Done(SurfaceState::Idle))
}

// If a subscription is unavailable, guarded reads and writes still enforce field safety.
pub(crate) fn subscribe<'a, T: Send + 'static>(
    open: impl Future<Output = PlatformResult<EventStream<T>>> + Send + 'a,
) -> BoxStream<'a, T> {
    stream::once(open)
        .filter_map(|result| async { result.ok() })
        .flatten()
        .fuse()
        .boxed()
}

async fn prepare_field(
    platform: &impl PlatformAdapter,
    config: Config,
    log: FlowLog<'_>,
    fix_target: Option<Focused>,
) -> Result<JobResult, SurfaceError> {
    let focused = match fix_target {
        // The previous Fix has retired. Refresh the editor's paragraph handles
        // now, without letting this press follow focus into another field.
        Some(Focused::Field(expected)) => {
            let app = fix_app(platform, &config)
                .await
                .map_err(SurfaceError::Platform)?;
            platform
                .refresh_fix_field(&app, &expected)
                .await
                .map_err(SurfaceError::Platform)?;
            Ok(Focused::Field(expected))
        }
        Some(target) => Ok(target),
        None => focused_field(platform, &config).await,
    };
    if matches!(
        focused,
        Ok(Focused::NoField) | Err(SurfaceError::Platform(PlatformError::NeedsRestart))
    ) && let Some(support) = platform.text_access_app().await
    {
        let notice = if config.blocks(&support.app.id) {
            log.refused(Kind::BlockedApp);
            Notice::OffIn(friendly_app_name(&support.app.name))
        } else {
            log.refused(Kind::Platform(PlatformError::NoField));
            if support.launcher_ready {
                Notice::RestartApp(support.app.name)
            } else {
                Notice::EnableTextAccess(support.app.name)
            }
        };
        return Ok(JobResult::Done(notice_state(notice)));
    }
    match focused? {
        Focused::Field(field) => Ok(JobResult::FieldFound {
            practice: platform
                .is_setup_practice(&field)
                .await
                .map_err(SurfaceError::Platform)?,
            field,
        }),
        Focused::Blocked(app) => {
            log.refused(Kind::BlockedApp);
            Ok(JobResult::Done(notice_state(Notice::OffIn(
                friendly_app_name(&app),
            ))))
        }
        Focused::Password => {
            log.refused(Kind::Password);
            Ok(JobResult::Done(SurfaceState::Idle))
        }
        Focused::NoField => {
            log.refused(Kind::Platform(PlatformError::NoField));
            Ok(JobResult::Done(notice_state(Notice::NoTextField)))
        }
    }
}

/// The name of the well-known app this ID belongs to. Two IDs with the same name here are
/// aliases of one app, so Settings may show them as one. An ID counts only as a whole
/// (by [`app_ids_match`], which ignores case): an unknown ID that merely contains a
/// known one, such as `notbitwarden`, is not the app.
pub fn known_app_name(app_id: &str) -> Option<&'static str> {
    KNOWN_APPS
        .iter()
        .find(|(id, _)| app_ids_match(id, app_id))
        .map(|(_, name)| *name)
}

/// Platform names can be raw window classes such as `org.keepassxc.KeePassXC`.
/// Name the apps on the default Blocklist properly; otherwise use the last dotted part.
pub fn friendly_app_name(name: &str) -> String {
    if let Some(known) = known_app_name(name) {
        return known.into();
    }
    match name.rsplit_once('.') {
        Some((_, last)) if !last.is_empty() && !name.contains(char::is_whitespace) => last.into(),
        _ => name.into(),
    }
}

async fn locate_field(
    platform: &impl PlatformAdapter,
    field: FieldId,
    trigger: Trigger,
) -> Result<JobResult, SurfaceError> {
    let located = platform.locate_surface(&field).await.ok();
    // `visible_bounds` of `None` means the field is out of sight, with or without
    // bounds or a caret to anchor to.
    let field_hidden = located.is_some_and(|(geometry, _)| geometry.visible_bounds.is_none());
    let placement = located.and_then(|(geometry, placement)| {
        placement.map(|placement| match trigger {
            Trigger::Review => placement.for_review(geometry),
            _ => placement,
        })
    });
    Ok(JobResult::FieldLocated {
        field,
        placement,
        field_hidden,
    })
}

/// Read the passage a Fix or Review covers: the selection, else the whole field.
async fn read_passage(
    platform: &impl PlatformAdapter,
    field: FieldId,
    review_rect: Option<ScreenRect>,
    log: FlowLog<'_>,
) -> Result<JobResult, SurfaceError> {
    let snapshot = log
        .read(platform, &field)
        .await
        .map_err(SurfaceError::Platform)?;
    let passage = snapshot
        .selection
        .clone()
        .filter(|range| range.start != range.end)
        .unwrap_or(0..snapshot.text.len());
    if snapshot.text.get(passage.clone()).is_none() {
        return Err(SurfaceError::Platform(PlatformError::InvalidRange));
    }
    Ok(JobResult::PassageRead {
        field,
        snapshot,
        passage,
        review_rect,
    })
}

/// Take the next finished part of a run: a Fix writes it, a Review adds its steps and shows its
/// card if none is up. A part that could not be checked does not stop the ones after it.
async fn take_part<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    config: &Config,
    part: Option<CorrectionPart>,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) -> Option<(FieldId, TextSnapshot)> {
    let flow = active.as_mut()?;
    let check = flow.check.as_mut()?;
    if let Some(peek) = &mut flow.peek {
        match part {
            Some(Ok(edits)) => {
                peek.edits.extend(edits);
                check.checked += 1;
            }
            Some(Err(error)) => check.fail(error),
            None => peek::show(active, platform, clock, config, emit, sounds).await,
        }
        return None;
    }
    let corrections = match part {
        Some(Ok(corrections)) => corrections,
        Some(Err(error)) => {
            check.fail(error);
            return None;
        }
        None => return end_check(active, platform, clock, emit, sounds).await,
    };
    let corrections = if flow.click_to_revert
        && !matches!(flow.shown, Some(SurfaceState::Peek { .. }))
        && let Run::Fix(fix) = &check.run
    {
        match crate::review_steps(fix.passage(), corrections) {
            Ok(steps) => steps,
            Err(error) => {
                check.fail(error);
                return None;
            }
        }
    } else {
        corrections
    };
    let checked = match &mut check.run {
        // Once the adapter starts a write, it commits or recovers before the next command.
        Run::Fix(fix) => match fix.write(platform, flow.log.clone(), corrections).await {
            Ok(wrote) => {
                if wrote {
                    let (expected, _) = fix.snapshot();
                    flow.selection_kept = None;
                    flow.observe_selection = expected.selection.as_ref().map(|_| {
                        let expected = expected.clone();
                        let field = flow.field.clone().expect("a running Fix has a field");
                        let config = config.clone();
                        async move {
                            verify_fix_field(platform, &config, &field).await?;
                            Ok(platform
                                .written_selection(&field, &expected)
                                .await?
                                .is_some())
                        }
                        .boxed()
                    });
                }
                Ok(fix.interrupted)
            }
            Err(SurfaceError::Correction(error)) => Err(error),
            // An edit can race the last snapshot check. Dismiss the stale preview quietly.
            Err(
                SurfaceError::WriteRefused(_)
                | SurfaceError::Platform(PlatformError::Changed | PlatformError::NoField),
            ) if matches!(flow.shown, Some(SurfaceState::Peek { .. })) => {
                *active = None;
                emit(SurfaceState::Idle);
                return None;
            }
            // The field changed, or left. Nothing more is written.
            Err(error) => {
                let Some(fix) = check.written_fix() else {
                    let state =
                        failure_state(platform, flow.log.clone(), flow.trigger, error).await;
                    finish(active, platform, clock, state, emit, sounds).await;
                    return None;
                };
                fix.interrupted = true;
                flow.log.failure(error);
                Ok(true)
            }
        },
        Run::Review(waiting) => {
            let review = waiting.as_mut().or(flow.review.as_mut())?;
            review.add(corrections).map(|_| false)
        }
    };
    let stopped = match checked {
        Ok(stopped) => stopped,
        Err(error) => {
            check.fail(error);
            false
        }
    };
    check.checked += usize::from(checked.is_ok());
    if !show_new_steps(flow, platform, clock, config, emit).await {
        *active = None;
        emit(SurfaceState::Idle);
        return None;
    }
    if stopped || flow.check.as_mut().is_some_and(Check::should_end) {
        return end_check(active, platform, clock, emit, sounds).await;
    }
    None
}

/// Show what the last part added to a Review: its first card, or the new step count on the card
/// that is up. Returns false when focus left the field.
async fn show_new_steps<'a>(
    flow: &mut Flow<'a>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    config: &Config,
    emit: &mut impl FnMut(SurfaceState),
) -> bool {
    let Some(Check {
        run: Run::Review(waiting),
        ..
    }) = &mut flow.check
    else {
        return true;
    };
    if let Some(review) = waiting.take_if(|review| !review.is_done()) {
        // The user may have moved on while the check ran.
        let focused = still_focused(platform, config, review.field()).await;
        flow.review = Some(review);
        return focused && show_review(flow, platform, clock, emit).await;
    }
    // The card keeps its frame, so it stays answerable while its count and dots change.
    if let Some(review) = &mut flow.review
        && review.has_grown()
    {
        emit(review_state(platform, flow.placement, review).await);
    }
    true
}

/// The run is over: the last part arrived, or a Fix stopped early. Say what it did.
/// Return the checked input only for a complete Fix with nothing to correct.
async fn end_check<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) -> Option<(FieldId, TextSnapshot)> {
    let flow = active.as_mut()?;
    let Check {
        run,
        failed,
        checked,
        ..
    } = flow.check.take()?;
    flow.busy_lease = None;
    flow.lease_renew = None;
    let mut clean = None;
    let truncated = match run {
        Run::Fix(fix) => {
            let (truncated, interrupted) = (fix.truncated(), fix.interrupted);
            let (_, written) = fix.snapshot();
            if !written && !truncated && failed.is_none() {
                clean = Some(fix.into_input());
            } else if let Some((changes, undo)) = fix.finish() {
                if let Some(error) = failed {
                    flow.log.failure(SurfaceError::Correction(error));
                }
                let shown_at = clock.now();
                start_undo(flow, platform, clock, undo, shown_at);
                let card = revert::card(flow, changes.len());
                let state = SurfaceState::Applied {
                    changes,
                    skipped: 0,
                    shown_at,
                    placement: flow.placement,
                    card,
                    partial: truncated || failed.is_some(),
                    interrupted,
                    undo_key: None,
                };
                flow.log.attempt.terminal(&state);
                flow.shown = Some(state.clone());
                emit(state);
                sounds.play(Sound::Done);
                return None;
            }
            truncated
        }
        Run::Review(waiting) => {
            let on_screen = waiting.is_none();
            if let Some(waiting) = waiting {
                flow.review = Some(waiting);
            }
            let review = flow.review.as_mut()?;
            if review.has_steps() {
                if let Some(error) = failed {
                    review.mark_missed();
                    flow.log.failure(SurfaceError::Correction(error));
                }
                if !on_screen {
                    end_review(active, platform, clock, emit, sounds).await;
                }
                return None;
            }
            let truncated = review.truncated();
            flow.review = None;
            truncated
        }
    };
    let state = match failed {
        Some(error) if checked == 0 => {
            let error = SurfaceError::Correction(error);
            failure_state(platform, flow.log.clone(), flow.trigger, error).await
        }
        Some(error) => {
            flow.log.failure(SurfaceError::Correction(error));
            notice_state(Notice::PartialCheck)
        }
        // Only the read part is known to be clean.
        None if truncated => notice_state(Notice::PartialCheck),
        None => notice_state(Notice::NothingToFix),
    };
    finish(active, platform, clock, state, emit, sounds).await;
    clean
}

/// Is `field` still the focused, readable field?
async fn still_focused(platform: &impl PlatformAdapter, config: &Config, field: &FieldId) -> bool {
    matches!(
        focused_field(platform, config).await,
        Ok(Focused::Field(now)) if now == *field
    )
}

/// Show the current Review step. Its keys come later, in `arm_review_keys`, once the shell
/// reports the card drawn, so the user never answers a card that is not on screen yet. Where
/// gram cannot catch keys in the field, the card shows the trigger keys instead.
///
/// Returns false when focus left the field while the card was prepared: Review ends and
/// shows nothing.
async fn show_review<'a>(
    flow: &mut Flow<'a>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    emit: &mut impl FnMut(SurfaceState),
) -> bool {
    let deadline = clock.now() + REVIEW_LEASE;
    flow.lease = Some(deadline);
    flow.job = dismiss_at(clock, deadline).boxed();
    let Some(review) = flow.review.as_mut() else {
        return true;
    };
    review.catches_keys = match platform.can_catch_keys(review.field()).await {
        Ok(can_catch) => can_catch,
        // Not the field Review was prepared for: a card for it would be a stale one.
        Err(PlatformError::Changed | PlatformError::NoField) => return false,
        Err(_) => false,
    };
    review.await_draw();
    emit(review_state(platform, flow.placement, review).await);
    if !review.catches_keys {
        flow.keys = None;
    }
    true
}

/// The shell drew the current card: catch Enter, Shift+Enter and Esc until the lease ends.
/// Returns false when focus left the field.
async fn arm_review_keys<'a>(
    flow: &mut Flow<'a>,
    platform: &'a impl PlatformAdapter,
    emit: &mut impl FnMut(SurfaceState),
) -> bool {
    let Some(review) = flow.review.as_mut() else {
        return true;
    };
    if !review.catches_keys {
        return true;
    }
    let keys = platform
        .catch_keys(
            review.field(),
            &[CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape],
            flow.lease,
        )
        .await;
    match keys {
        Ok(keys) => flow.keys = Some(keys),
        Err(PlatformError::Changed | PlatformError::NoField) => return false,
        Err(_) => {
            flow.keys = None;
            review.catches_keys = false;
        }
    }
    emit(review_state(platform, flow.placement, review).await);
    true
}

fn pending_review(placement: Option<SurfacePlacement>, review: &mut ReviewSession) -> SurfaceState {
    SurfaceState::Review {
        placement: placement.expect("a Review card is placed"),
        card: review.card(ReviewKeys::default()),
    }
}

async fn review_state(
    platform: &impl PlatformAdapter,
    placement: Option<SurfacePlacement>,
    review: &mut ReviewSession,
) -> SurfaceState {
    let keys = if review.catches_keys {
        if !review.is_drawn() {
            return pending_review(placement, review);
        }
        ReviewKeys::captured()
    } else {
        ReviewKeys {
            captured: false,
            accept: hotkey_label(platform, &review.hotkeys, Trigger::Fix).await,
            skip: hotkey_label(platform, &review.hotkeys, Trigger::Review).await,
            // Only a live shortcut: a configured one the system does not use closes nothing.
            stop: platform.bind_label(Trigger::Rewrite).await.ok(),
        }
    };
    SurfaceState::Review {
        placement: placement.expect("a Review card is placed"),
        card: review.card(keys),
    }
}

/// A Fix stopped halfway still says what it changed and offers its Undo.
async fn stop_active_flow<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    rewriter: &Option<Box<dyn Rewriter>>,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) {
    if let Some(fix) = active
        .as_mut()
        .and_then(|flow| flow.check.as_mut())
        .and_then(Check::written_fix)
    {
        fix.interrupted = true;
        end_check(active, platform, clock, emit, sounds).await;
    } else {
        cancel_active_flow(active, rewriter, emit);
    }
}

fn cancel_active_flow(
    active: &mut Option<Flow<'_>>,
    rewriter: &Option<Box<dyn Rewriter>>,
    emit: &mut impl FnMut(SurfaceState),
) {
    if active.as_ref().is_some_and(|flow| {
        flow.prompt
            .as_ref()
            .is_some_and(|prompt| prompt.is_downloading())
    }) && let Some(rewriter) = rewriter
    {
        rewriter.cancel_download();
    }
    *active = None;
    emit(SurfaceState::Idle);
}

/// Accept or skip the current Review step, then show the next one or the result.
async fn review_step<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    accept: bool,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) {
    let Some(flow) = active.as_mut() else { return };
    let Some(review) = flow.review.as_mut() else {
        return;
    };
    // A started write finishes before the loop takes another command.
    let step = if accept {
        review.accept(platform, flow.log.clone()).await
    } else {
        review.skip();
        Ok(())
    };
    if let Err(error) = step {
        flow.review = None;
        flow.keys = None;
        let state = failure_state(platform, flow.log.clone(), Trigger::Review, error).await;
        finish(active, platform, clock, state, emit, sounds).await;
        return;
    }
    if !review.is_done() {
        if !show_review(flow, platform, clock, emit).await {
            *active = None;
            emit(SurfaceState::Idle);
        }
        return;
    }
    // Every step so far has an answer, but the rest of the passage is still being checked.
    if let Some(check) = flow.check.as_mut() {
        let keys = review.catches_keys.then(|| {
            renew_escape_key(
                platform,
                review.field().clone(),
                clock.now() + REVIEW_LEASE,
                flow.keys.take(),
            )
        });
        check.run = Run::Review(flow.review.take());
        flow.keys = keys;
        flow.lease = None;
        flow.job = futures::future::pending().boxed();
        emit(SurfaceState::Busy {
            placement: flow.placement,
        });
        return;
    }
    end_review(active, platform, clock, emit, sounds).await;
}

/// Every step has an answer and the whole passage was checked: show the result.
async fn end_review<'a>(
    active: &mut Option<Flow<'a>>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    emit: &mut impl FnMut(SurfaceState),
    sounds: &mut Sounds,
) {
    let Some(flow) = active.as_mut() else { return };
    let Some(review) = flow.review.take() else {
        return;
    };
    let outcome = review.finish();
    flow.keys = None;
    let Some(undo) = outcome.undo else {
        let notice = Notice::ReviewKept {
            skipped: outcome.skipped,
            partial: outcome.partial,
        };
        finish(active, platform, clock, notice_state(notice), emit, sounds).await;
        return;
    };
    let shown_at = clock.now();
    start_undo(flow, platform, clock, undo, shown_at);
    let card = flow
        .placement
        .and_then(|placement| placement.applied_card(outcome.changes.len()));
    let state = SurfaceState::Applied {
        changes: outcome.changes,
        skipped: outcome.skipped,
        partial: outcome.partial,
        interrupted: false,
        shown_at,
        placement: flow.placement,
        card,
        undo_key: None,
    };
    flow.log.attempt.terminal(&state);
    flow.shown = Some(state.clone());
    emit(state);
    sounds.play(Sound::Done);
}

/// Attach to a download the user already started. Otherwise wait for consent
/// on this exact card before fetching any files.
fn offer_download<'a>(
    flow: &mut Flow<'a>,
    mut prompt: DownloadPrompt<'a>,
    rewriter: &'a dyn Rewriter,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
) {
    if let Some(progress) = rewriter.download_progress() {
        let deadline = clock.now() + DOWNLOAD_LEASE;
        prompt.start(rewriter.download(flow.trigger, &prompt.offer));
        prompt.record(progress);
        flow.card_capture = prompt_keys(platform, &prompt, deadline);
        flow.job = lease_timer(clock, deadline).boxed();
    } else {
        flow.job = dismiss_at(clock, prompt.deadline).boxed();
    }
    flow.prompt = Some(prompt);
}

fn rewrite_state(flow: &Flow<'_>, tone: Tone) -> SurfaceState {
    let mut card = match (&flow.rewrite, &flow.prompt) {
        (Some(draft), _) => draft.card(tone),
        (None, Some(prompt)) => prompt.card(tone),
        (None, None) => unreachable!("an active Rewrite card"),
    };
    card.catches_keys &= flow.keys.is_some() && flow.card_capture.is_none();
    SurfaceState::Rewrite {
        placement: flow.placement.expect("a Rewrite card is placed"),
        card,
        streaming: flow
            .rewrite
            .as_ref()
            .is_some_and(|draft| draft.stream.is_some()),
    }
}

/// Ask the Provider for the Rewrite and show its card, which waits to be drawn before it
/// takes keys.
fn start_draft<'a>(
    rewriter: &'a Option<Box<dyn Rewriter>>,
    clock: &'a impl Clock,
    tone: Tone,
    flow: &mut Flow<'a>,
    input: RewriteInput,
    rect: ScreenRect,
) -> SurfaceState {
    let stream = rewrite_stream(rewriter, &input.passage, tone);
    let deadline = clock.now() + REQUEST_DEADLINE;
    let above = flow
        .placement
        .is_some_and(|placement| placement.card_slot.above);
    flow.rewrite = Some(RewriteDraft::new(input, rect, above, stream, deadline));
    flow.job = request_timeout(clock, deadline).boxed();
    rewrite_state(flow, tone)
}

fn arm_card<'a>(
    platform: &'a impl PlatformAdapter,
    field: FieldId,
    keys: &'static [CaughtKey],
    deadline: Instant,
) -> CardCapture<'a> {
    CardCapture {
        before_arm: None,
        crossed_draw: false,
        request: Some(
            async move { platform.catch_keys(&field, keys, Some(deadline)).await }.boxed(),
        ),
        retry: true,
        renew: false,
    }
}

fn prompt_keys<'a>(
    platform: &'a impl PlatformAdapter,
    prompt: &DownloadPrompt<'_>,
    deadline: Instant,
) -> Option<CardCapture<'a>> {
    prompt
        .catches_keys
        .then(|| arm_card(platform, prompt.field.clone(), prompt.keys(), deadline))
}

async fn lease_timer(clock: &impl Clock, deadline: Instant) -> Result<JobResult, SurfaceError> {
    clock.sleep_until(deadline).await;
    Ok(JobResult::DownloadLease)
}

fn rewrite_keys<'a>(
    platform: &'a impl PlatformAdapter,
    draft: &RewriteDraft<'_>,
) -> Option<CardCapture<'a>> {
    if !draft.visible || !draft.input.catches_keys {
        return None;
    }
    Some(arm_card(
        platform,
        draft.input.field.clone(),
        draft.keys(),
        draft.deadline,
    ))
}

async fn prepare_rewrite(
    platform: &impl PlatformAdapter,
    field: FieldId,
    rect: ScreenRect,
    log: FlowLog<'_>,
) -> Result<JobResult, SurfaceError> {
    let snapshot = log
        .read(platform, &field)
        .await
        .map_err(SurfaceError::Platform)?;
    let input = RewriteInput::from_snapshot(platform, field, snapshot).await?;
    if input.passage.trim().is_empty() {
        return Ok(JobResult::Done(notice_state(Notice::NothingToRewrite)));
    }
    Ok(JobResult::RewriteReady { input, rect })
}

fn rewrite_stream<'a>(
    rewriter: &'a Option<Box<dyn Rewriter>>,
    passage: &str,
    tone: Tone,
) -> RewriteStream<'a> {
    match rewriter {
        Some(rewriter) => rewriter.rewrite(passage.to_owned(), tone),
        None => stream::iter([Err(RewriteError::Unavailable)]).boxed(),
    }
}

async fn request_timeout(clock: &impl Clock, deadline: Instant) -> Result<JobResult, SurfaceError> {
    clock.sleep_until(deadline).await;
    Err(SurfaceError::Rewrite(RewriteError::Timeout))
}

enum RewriteFailure {
    Refused(SurfaceError),
    Stopped,
}

async fn accept_rewrite(
    platform: &impl PlatformAdapter,
    draft: RewriteDraft<'_>,
    log: FlowLog<'_>,
) -> Result<Undo, RewriteFailure> {
    let RewriteInput {
        field,
        snapshot,
        range,
        passage,
        ..
    } = draft.input;
    let edits = [Correction::new(range.clone(), draft.output)];
    let outcome = log
        .replace(
            platform,
            GuardedReplace {
                field: &field,
                expected: &snapshot,
                guard: ReplaceGuard::Snapshot,
                edits: &edits,
            },
        )
        .await
        .map_err(RewriteFailure::Refused)?;
    if !outcome.is_complete(1) {
        // A sent write can leave a partial passage. Retrying would use it
        // as input, and only the editor knows what its Undo can restore.
        return Err(RewriteFailure::Stopped);
    }
    let written = outcome
        .confirmed(&edits)
        .map_err(|_| RewriteFailure::Stopped)?;
    Ok(Undo::after_replace(
        field,
        snapshot,
        range,
        passage,
        &written[0].replacement,
    ))
}

/// Keep the inverse ready from `shown_at`, and start capturing Ctrl+Z
/// and Esc beside the loop, so a slow adapter never holds back the outcome.
fn start_undo<'a>(
    flow: &mut Flow<'a>,
    platform: &'a impl PlatformAdapter,
    clock: &'a impl Clock,
    undo: Undo,
    shown_at: Instant,
) {
    // A clipped window cannot prove that the entire field is unchanged.
    flow.click_to_revert &= !undo.expected.truncated;
    let deadline = shown_at
        + if flow.click_to_revert {
            Duration::from_secs(7)
        } else {
            UNDO_WINDOW
        };
    flow.keys = None;
    // Keep the result for repeat requests even in a field with no visible cue.
    flow.undo = Some((undo, deadline));
    flow.job = undo_window(clock, deadline).boxed();
    if flow.placement.is_some() {
        arm_undo(flow, platform, true);
    }
}

async fn undo_window(clock: &impl Clock, deadline: Instant) -> Result<JobResult, SurfaceError> {
    clock.sleep_until(deadline).await;
    Ok(JobResult::UndoExpired)
}

async fn let_go(clock: &impl Clock, at: Instant) -> Result<JobResult, SurfaceError> {
    clock.sleep_until(at).await;
    Ok(JobResult::LetGo)
}

/// Hide the capsule and leave a bounded time for a pending capture to deliver keys.
fn close_undo<'a>(flow: &mut Flow<'a>, clock: &'a impl Clock, emit: &mut impl FnMut(SurfaceState)) {
    let (_, deadline) = flow.undo.as_ref().expect("a closing Undo has a deadline");
    flow.closing = true;
    flow.follow = None;
    flow.shown = None;
    flow.job = let_go(clock, *deadline + LATE_KEY_WAIT).boxed();
    emit(SurfaceState::Idle);
}

/// Capture the keys of the pending Undo, if there is one. The capsule gets its undo cue
/// only when they are held.
fn arm_undo<'a>(flow: &mut Flow<'a>, platform: &'a impl PlatformAdapter, retry: bool) {
    let keys: &'static [CaughtKey] = if flow.trigger == Trigger::Rewrite {
        &[CaughtKey::Undo]
    } else {
        &[CaughtKey::Undo, CaughtKey::Escape]
    };
    flow.arming = flow.undo.as_ref().map(|(undo, deadline)| {
        let (field, deadline) = (undo.field.clone(), *deadline);
        Arming {
            capture: async move { platform.catch_keys(&field, keys, Some(deadline)).await }.boxed(),
            retry,
        }
    });
}

/// Add or remove the undo cue on the capsule on screen.
fn set_undo_cue(flow: &mut Flow<'_>, cue: Option<String>, emit: &mut impl FnMut(SurfaceState)) {
    if let Some(SurfaceState::Applied { undo_key, .. } | SurfaceState::Rewritten { undo_key, .. }) =
        &mut flow.shown
        && *undo_key != cue
    {
        *undo_key = cue;
        emit(flow.shown.clone().expect("the capsule just changed"));
    }
}

/// Inverse edits for an in-window text field, checked against the text gram wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextUndo {
    expected: String,
    inverse: Vec<Correction>,
}

impl TextUndo {
    /// Whether the field still holds the exact text that gram wrote.
    pub fn applies_to(&self, current: &str) -> bool {
        current == self.expected
    }

    /// Restore the original text when the field still holds what gram wrote.
    pub fn apply(&self, current: &str) -> Result<String, PlatformError> {
        if current != self.expected {
            return Err(PlatformError::Changed);
        }
        let mut restored = current.to_owned();
        for edit in self.inverse.iter().rev() {
            if restored.get(edit.range.clone()).is_none() {
                return Err(PlatformError::InvalidRange);
            }
            restored.replace_range(edit.range.clone(), &edit.replacement);
        }
        Ok(restored)
    }

    /// The edits that restore the original text, in UTF-8 bytes of the fixed text.
    pub(crate) fn inverse(&self) -> &[Correction] {
        &self.inverse
    }

    /// The corrections that turned the original text into the fixed one, in UTF-8 bytes
    /// of the original text.
    pub fn original_corrections(&self) -> Vec<Correction> {
        let mut grown = 0isize;
        self.inverse
            .iter()
            .map(|edit| {
                let start = edit.range.start.saturating_add_signed(-grown);
                let replacement = self.expected[edit.range.clone()].to_owned();
                grown += edit.range.len() as isize - edit.replacement.len() as isize;
                Correction::new(start..start + edit.replacement.len(), replacement)
            })
            .collect()
    }
}

/// Outcome of running [`fix_text`] on an in-window text field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFix {
    pub text: String,
    pub changes: Vec<AppliedCorrection>,
    pub undo: TextUndo,
}

/// Apply validated `corrections` to `passage` and build an exact [`TextUndo`].
pub fn apply_corrections_to_text(
    passage: &str,
    corrections: Vec<Correction>,
) -> Result<Option<TextFix>, SurfaceError> {
    let edits = crate::correction::normalize_edits(passage, corrections)
        .map_err(SurfaceError::Correction)?;
    if edits.is_empty() {
        return Ok(None);
    }
    let mut text = passage.to_owned();
    for edit in edits.iter().rev() {
        text.replace_range(edit.range.clone(), &edit.replacement);
    }
    let (changes, inverse) = crate::correction_run::changes_and_inverse(passage, edits);
    Ok(Some(TextFix {
        undo: TextUndo {
            expected: text.clone(),
            inverse,
        },
        text,
        changes,
    }))
}

/// Run the real Correction pipeline and build an exact [`TextUndo`] for an in-window field.
pub async fn fix_text(
    corrector: &impl Corrector,
    clock: &impl Clock,
    passage: &str,
) -> Result<Option<TextFix>, SurfaceError> {
    let request = corrector.prepare(passage.to_owned(), LogFlow::Fix);
    let mut parts = within_deadline(request.parts, clock);
    let mut corrections = Vec::new();
    while let Some(part) = parts.next().await {
        corrections.extend(part.map_err(SurfaceError::Correction)?);
    }
    apply_corrections_to_text(passage, corrections)
}

pub(crate) struct Undo {
    pub(crate) field: FieldId,
    pub(crate) expected: TextSnapshot,
    pub(crate) inverse: Vec<Correction>,
}

impl Undo {
    /// Undo for one range replacement, including Rewrite's accepted draft.
    fn after_replace(
        field: FieldId,
        mut expected: TextSnapshot,
        range: Range<usize>,
        original: String,
        replacement: &str,
    ) -> Self {
        let written = range.start..range.start + replacement.len();
        expected.text.replace_range(range, replacement);
        expected.selection = None;
        Self {
            field,
            expected,
            inverse: vec![Correction::new(written, original)],
        }
    }

    /// What to tell the user when the field does not hold the whole undo, or may not.
    /// An error means that the field holds none of it.
    async fn apply(
        self,
        platform: &impl PlatformAdapter,
        log: FlowLog<'_>,
    ) -> Result<Option<Notice>, SurfaceError> {
        let outcome = log
            .undo(
                platform,
                GuardedReplace {
                    field: &self.field,
                    expected: &self.expected,
                    guard: ReplaceGuard::TextOnly,
                    edits: &self.inverse,
                },
            )
            .await?;
        Ok(if outcome.is_complete(self.inverse.len()) {
            None
        } else if outcome.unconfirmed {
            Some(Notice::UndoUnverified)
        } else {
            Some(Notice::UndoPartlyApplied)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CorrectionPipeline,
        correction_run::passage_parts,
        testing::{FakeCorrector, FakeField, FakePlatformAdapter},
    };

    #[test]
    fn clipped_fast_fix_and_undo_preserve_unicode_and_protected_text() {
        futures::executor::block_on(async {
            let prefix = "Renée dit ";
            let visible = "élann beside `teh` and a mesage.";
            let original = format!("{prefix}{visible}");
            let platform = FakePlatformAdapter::new(FakeField::new(original.clone()));
            let field = platform.focus().await.unwrap().unwrap().field.unwrap().id;
            let snapshot = TextSnapshot {
                text: visible.to_owned(),
                start: prefix.len(),
                selection: None,
                caret: Some(original.len()),
                truncated: true,
            };
            let protected = visible.find("teh").unwrap();
            let message = visible.find("mesage").unwrap();
            let fast = CorrectionPipeline::spelling_only(FakeCorrector::new([
                Correction::new(0.."élann".len(), "Élan"),
                Correction::new(protected..protected + 3, "the"),
                Correction::new(message..message + 6, "message"),
            ]));
            let flow = crate::logline::Flow::Fix;
            let passage = 0..visible.len();
            let mut parts =
                passage_parts(&fast, &snapshot, passage.clone(), &Default::default(), flow);
            let diagnostic = DiagnosticLog::default();
            let log = FlowLog::new(&diagnostic, flow, &Instant::now);
            let mut run = FixRun::new(field, snapshot, passage);
            run.write(&platform, log.clone(), parts.next().await.unwrap().unwrap())
                .await
                .unwrap();
            assert_eq!(
                platform.field_text().as_deref(),
                Some("Renée dit élan beside `teh` and a message.")
            );
            let (changes, undo) = run.finish().unwrap();
            assert_eq!(changes.len(), 2);
            assert_eq!(
                platform
                    .written_selection(&undo.field, &undo.expected)
                    .await,
                Ok(None)
            );
            assert!(undo.apply(&platform, log).await.unwrap().is_none());
            assert_eq!(platform.field_text().as_deref(), Some(original.as_str()));
        });
    }
}
