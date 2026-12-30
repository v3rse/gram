//! Reliability measurements. The only data crossing this boundary are closed
//! enums and numbers. Never forward a log line, field, or error message.
use std::{
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Serialize, Serializer};

use crate::{
    Notice, SurfaceError, SurfaceState,
    logline::{self, Kind, ReplaceReason},
    platform::{FieldIdentity, PlatformError, ReplaceOutcome},
};

/// Cargo also builds the daemon as a normal dependency for integration tests.
/// The dev dependency on Core enables this flag for those binaries.
pub const TESTING: bool = cfg!(feature = "testing");

pub const TITLE: &str = "Share anonymous reliability stats";
pub const RECOMMENDATION: &str = "Recommended for beta testers";
#[cfg(feature = "local-only")]
pub const DESCRIPTION: &str = "Fix/Rewrite success rates, error codes, OS, and model tier. Your text never leaves your device.";
#[cfg(not(feature = "local-only"))]
pub const DESCRIPTION: &str = "Fix/Rewrite success rates, error codes, OS, and model tier. These stats never include your text.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub install_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    Fix,
    Review,
    Rewrite,
    AlwaysOnHint,
    Undo,
    ModelDownload,
}

impl From<logline::Flow> for Flow {
    fn from(flow: logline::Flow) -> Self {
        match flow {
            logline::Flow::Fix => Self::Fix,
            logline::Flow::Review => Self::Review,
            logline::Flow::Rewrite => Self::Rewrite,
            logline::Flow::AlwaysOn => Self::AlwaysOnHint,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Partial,
    Unconfirmed,
    Refused,
    NothingToFix,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    Fast,
    Balanced,
    Accurate,
    External,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorKind {
    WebChromium,
    WebGecko,
    Electron,
    Native,
    Unknown,
}

impl EditorKind {
    pub(crate) fn classify(identity: &FieldIdentity) -> Self {
        match identity.app.id.to_ascii_lowercase().as_str() {
            "slack"
            | "com.tinyspeck.slackmacgap"
            | "discord"
            | "com.hnc.discord"
            | "code"
            | "com.microsoft.vscode"
            | "electron" => Self::Electron,
            "org.mozilla.firefox" | "firefox" => Self::WebGecko,
            "com.apple.textedit" | "com.apple.notes" | "com.apple.mail" => Self::Native,
            "com.google.chrome"
            | "org.chromium.chromium"
            | "com.microsoft.edgemac"
            | "com.brave.browser" => Self::WebChromium,
            _ => match identity
                .toolkit
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "chromium" => Self::WebChromium,
                "gecko" => Self::WebGecko,
                "gtk" | "gtk3" | "gtk4" | "qt" | "appkit" => Self::Native,
                _ => Self::Unknown,
            },
        }
    }
}

impl Serialize for Kind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl Serialize for ReplaceReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Event {
    pub ts_ms: u64,
    pub flow: Flow,
    pub outcome: Outcome,
    pub reason: Option<ReplaceReason>,
    pub kind: Option<Kind>,
    pub model_tier: ModelTier,
    pub editor_kind: EditorKind,
    pub edit_count: u32,
    pub latency_ms: u32,
}

pub type Sink = Box<dyn FnOnce(Event) + Send>;
type Start = dyn Fn(Flow) -> Option<(ModelTier, Sink)> + Send + Sync;

#[derive(Clone, Default)]
pub struct Recorder(Option<Arc<Start>>);

impl Recorder {
    pub fn new(start: impl Fn(Flow) -> Option<(ModelTier, Sink)> + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(start)))
    }

    /// Bind each attempt to the current consent session. A later opt-in can
    /// never pick up work started while off or before an ID reset.
    pub fn start(&self, flow: Flow) -> Attempt {
        let Some((model_tier, send)) = self.0.as_ref().and_then(|start| start(flow)) else {
            return Attempt::default();
        };
        Attempt(Some(Arc::new(Measurement {
            started: Instant::now(),
            data: Mutex::new((
                Event {
                    ts_ms: 0,
                    flow,
                    outcome: Outcome::Cancelled,
                    reason: None,
                    kind: None,
                    model_tier,
                    editor_kind: EditorKind::Unknown,
                    edit_count: 0,
                    latency_ms: 0,
                },
                Some(send),
            )),
        })))
    }
}

struct Measurement {
    started: Instant,
    data: Mutex<(Event, Option<Sink>)>,
}

impl Measurement {
    fn finish(&self, outcome: Outcome) {
        let (mut event, send) = {
            let mut data = self.data.lock().unwrap();
            let Some(send) = data.1.take() else { return };
            (data.0, send)
        };
        // A terminal card must not hide an unconfirmed or partial platform write.
        if event.outcome == Outcome::Cancelled {
            event.outcome = outcome;
        }
        event.ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        event.latency_ms = self
            .started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u32::MAX);
        send(event);
    }
}

impl Drop for Measurement {
    fn drop(&mut self) {
        // Includes superseded commands, closed cards and focus loss.
        self.finish(Outcome::Cancelled);
    }
}

#[derive(Clone, Default)]
pub struct Attempt(Option<Arc<Measurement>>);

impl Attempt {
    pub(crate) fn active(&self) -> bool {
        self.0.is_some()
    }

    fn update(&self, f: impl FnOnce(&mut Event)) {
        if let Some(inner) = &self.0 {
            f(&mut inner.data.lock().unwrap().0);
        }
    }

    pub(crate) fn discard(&self) {
        if let Some(inner) = &self.0 {
            inner.data.lock().unwrap().1 = None;
        }
    }

    pub(crate) fn editor(&self, kind: EditorKind) {
        self.update(|e| e.editor_kind = kind);
    }

    pub(crate) fn write(&self, result: &ReplaceOutcome, requested: usize) {
        self.update(|e| {
            e.edit_count = e
                .edit_count
                .saturating_add(result.applied.try_into().unwrap_or(u32::MAX));
            if !result.is_complete(requested) {
                e.outcome = if result.unconfirmed {
                    Outcome::Unconfirmed
                } else {
                    Outcome::Partial
                };
                e.reason = Some(
                    result
                        .reason
                        .or_else(|| result.error.map(Into::into))
                        .unwrap_or(ReplaceReason::Incomplete),
                );
                e.kind = result.error.map(Kind::Platform);
            }
        });
    }

    pub(crate) fn refused(&self, kind: Kind) {
        self.update(|e| {
            e.kind = Some(kind);
            e.outcome = Outcome::Refused;
        });
    }

    pub fn failure(&self, error: SurfaceError) {
        self.update(|e| {
            if matches!(e.outcome, Outcome::Partial | Outcome::Unconfirmed) {
                return;
            }
            e.outcome = if e.edit_count > 0 {
                Outcome::Partial
            } else {
                match error {
                    SurfaceError::WriteRefused(_)
                    | SurfaceError::Platform(PlatformError::Changed | PlatformError::NoField) => {
                        Outcome::Refused
                    }
                    SurfaceError::Download(crate::DownloadError::Cancelled) => Outcome::Cancelled,
                    _ => Outcome::Error,
                }
            };
            e.kind = Some(match error {
                SurfaceError::WriteRefused(reason) => {
                    e.reason = Some(reason);
                    Kind::Platform(PlatformError::Changed)
                }
                SurfaceError::Platform(error) => {
                    if error == PlatformError::Changed {
                        e.reason = Some(ReplaceReason::Changed);
                    }
                    Kind::Platform(error)
                }
                SurfaceError::Correction(error) => Kind::Correction(error),
                SurfaceError::Rewrite(error) => Kind::Rewrite(error),
                SurfaceError::Download(error) => Kind::Download(error),
            });
        });
    }

    pub fn finish(&self, outcome: Outcome) {
        if let Some(inner) = &self.0 {
            inner.finish(outcome);
        }
    }

    pub(crate) fn hints(&self, count: usize, failed: Option<crate::CorrectionError>) {
        self.update(|e| {
            e.edit_count = count.try_into().unwrap_or(u32::MAX);
            e.kind = failed.map(Kind::Correction);
        });
        self.finish(match (count, failed) {
            (0, None) => Outcome::NothingToFix,
            (0, Some(_)) => Outcome::Error,
            (_, Some(_)) => Outcome::Partial,
            _ => Outcome::Ok,
        });
    }

    pub(crate) fn terminal(&self, state: &SurfaceState) {
        let outcome = match state {
            SurfaceState::Applied { partial: true, .. }
            | SurfaceState::Applied {
                interrupted: true, ..
            }
            | SurfaceState::Notice {
                notice:
                    Notice::PartialCheck
                    | Notice::ReviewKept { partial: true, .. }
                    | Notice::RewriteStopped,
                ..
            } => Outcome::Partial,
            SurfaceState::Applied { .. }
            | SurfaceState::Rewritten { .. }
            | SurfaceState::Notice {
                notice: Notice::ReviewKept { .. },
                ..
            } => Outcome::Ok,
            SurfaceState::Notice {
                notice: Notice::NothingToFix | Notice::NothingToRewrite,
                ..
            } => Outcome::NothingToFix,
            SurfaceState::Error { error, .. } => {
                self.failure(*error);
                Outcome::Error
            }
            SurfaceState::Notice { .. } => Outcome::Refused,
            _ => Outcome::Cancelled,
        };
        self.update(|e| {
            if outcome == Outcome::Partial && e.outcome == Outcome::Error {
                e.outcome = Outcome::Partial;
            }
        });
        self.finish(outcome);
    }
}
