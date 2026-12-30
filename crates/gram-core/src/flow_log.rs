use std::time::Instant;

use crate::{
    SurfaceError,
    logline::{DiagnosticLog, EventCode, Field, Flow, Kind, Level, Outcome, ReplaceReason},
    platform::{
        FieldId, GuardedReplace, PlatformAdapter, PlatformError, PlatformResult, ReplaceOutcome,
        TextSnapshot,
    },
    telemetry::{Attempt, EditorKind, Flow as Action, Outcome as Status, Recorder},
};

#[derive(Clone)]
pub(crate) struct FlowLog<'a> {
    pub(crate) attempt: Attempt,
    recorder: Recorder,
    log: &'a DiagnosticLog,
    flow: Flow,
    now: &'a (dyn Fn() -> Instant + Sync),
}

impl<'a> FlowLog<'a> {
    pub(crate) fn new(
        log: &'a DiagnosticLog,
        flow: Flow,
        now: &'a (dyn Fn() -> Instant + Sync),
    ) -> Self {
        Self {
            log,
            flow,
            now,
            recorder: Recorder::default(),
            attempt: Attempt::default(),
        }
    }

    pub(crate) fn tracking(mut self, recorder: &Recorder) -> Self {
        self.recorder = recorder.clone();
        self.attempt = recorder.start(self.flow.into());
        self
    }

    pub(crate) fn practice(&mut self) {
        self.attempt.discard();
        self.recorder = Recorder::default();
        self.attempt = Attempt::default();
    }

    pub(crate) async fn undo(
        &self,
        platform: &impl PlatformAdapter,
        request: GuardedReplace<'_>,
    ) -> Result<ReplaceOutcome, SurfaceError> {
        let mut log = self.clone();
        log.attempt = self.recorder.start(Action::Undo);
        if log.attempt.active()
            && let Some(identity) = platform.field_identity(request.field).await
        {
            log.attempt.editor(EditorKind::classify(&identity));
        }
        let result = log.replace(platform, request).await;
        if let Err(error) = &result {
            log.attempt.failure(*error);
        }
        log.attempt.finish(Status::Ok);
        result
    }

    pub(crate) fn record(&self, level: Level, code: EventCode, field: Field<'_>) {
        self.log
            .record(level, code, &[Field::flow(self.flow), field]);
    }

    pub(crate) fn refused(&self, kind: Kind) {
        self.attempt.refused(kind);
        self.record(Level::Warn, EventCode::Refused, Field::kind(kind));
    }

    pub(crate) fn failure(&self, error: SurfaceError) {
        self.attempt.failure(error);
        let (code, kind) = match error {
            SurfaceError::WriteRefused(_) | SurfaceError::Platform(PlatformError::Changed) => {
                let reason = match error {
                    SurfaceError::WriteRefused(reason) => reason,
                    _ => ReplaceReason::Changed,
                };
                self.log.record(
                    Level::Warn,
                    EventCode::Refused,
                    &[
                        Field::flow(self.flow),
                        Field::kind(Kind::Platform(PlatformError::Changed)),
                        Field::reason(reason),
                    ],
                );
                return;
            }
            SurfaceError::Platform(reason @ PlatformError::NoField) => {
                self.record(
                    Level::Warn,
                    EventCode::Refused,
                    Field::kind(Kind::Platform(reason)),
                );
                return;
            }
            SurfaceError::Platform(reason) => (EventCode::Error, Kind::Platform(reason)),
            SurfaceError::Correction(reason) => (EventCode::Error, Kind::Correction(reason)),
            SurfaceError::Rewrite(reason) => (EventCode::Provider, Kind::Rewrite(reason)),
            SurfaceError::Download(reason) => (EventCode::Download, Kind::Download(reason)),
        };
        self.record(Level::Error, code, Field::kind(kind));
    }

    pub(crate) async fn read(
        &self,
        platform: &impl PlatformAdapter,
        field: &FieldId,
    ) -> PlatformResult<TextSnapshot> {
        if !self.log.enabled(Level::Debug) && !self.attempt.active() {
            return platform.read(field).await;
        }
        self.record(
            Level::Trace,
            EventCode::Read,
            Field::result(Outcome::Started),
        );
        let start = (self.now)();
        let snapshot = platform.read(field).await?;
        let elapsed = (self.now)().saturating_duration_since(start);
        let identity = platform.field_identity(field).await;
        if self.attempt.active()
            && let Some(identity) = &identity
        {
            self.attempt.editor(EditorKind::classify(identity));
        }
        if !self.log.enabled(Level::Debug) {
            return Ok(snapshot);
        }
        let mut fields = vec![
            Field::flow(self.flow),
            Field::bytes(snapshot.text.len()),
            Field::duration(elapsed),
        ];
        if let Some(identity) = &identity {
            fields.extend(Field::app(&identity.app));
            fields.extend(Field::toolkit(identity));
        }
        self.log.record(Level::Debug, EventCode::Read, &fields);
        Ok(snapshot)
    }

    pub(crate) async fn replace(
        &self,
        platform: &impl PlatformAdapter,
        request: GuardedReplace<'_>,
    ) -> Result<ReplaceOutcome, SurfaceError> {
        let count = request.edits.len();
        let outcome = platform
            .replace_for_flow(request, self.flow)
            .await
            .map_err(|failure| {
                if failure.error == PlatformError::Changed
                    && failure.reason != ReplaceReason::Changed
                {
                    SurfaceError::WriteRefused(failure.reason)
                } else {
                    SurfaceError::Platform(failure.error)
                }
            })?;
        self.attempt.write(&outcome, count);
        if self.log.enabled(Level::Info) && (outcome.applied > 0 || outcome.unconfirmed) {
            let result = if outcome.is_complete(count) {
                Outcome::Ok
            } else if outcome.unconfirmed {
                Outcome::Unconfirmed
            } else {
                Outcome::Partial
            };
            let mut fields = vec![
                Field::flow(self.flow),
                Field::count(outcome.applied),
                Field::result(result),
            ];
            if result != Outcome::Ok {
                let reason = outcome
                    .reason
                    .or_else(|| outcome.error.map(ReplaceReason::from))
                    .unwrap_or(ReplaceReason::Incomplete);
                fields.push(Field::reason(reason));
            }
            self.log.record(Level::Info, EventCode::Replace, &fields);
        }
        Ok(outcome)
    }
}
