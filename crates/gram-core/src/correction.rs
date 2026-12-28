use std::{fmt, ops::Range};

use futures::{
    StreamExt, TryStreamExt,
    stream::{self, BoxStream},
};

use crate::platform::PlatformError;

/// An edit in UTF-8 byte offsets relative to the original input to the Corrector.
#[derive(Clone, PartialEq, Eq)]
pub struct Correction {
    pub range: Range<usize>,
    pub replacement: String,
}

impl Correction {
    pub fn new(range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }
}

impl fmt::Debug for Correction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Correction")
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

/// Which model tier runs Corrections (`Super+.`, `Super+Shift+.`, and Always-on).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CorrectionEngine {
    /// Built-in Proofbird 60M tagger + Harper spelling (offline, fast).
    Fast,
    /// Selected local Qwen3.5 model via gram's `llama-server`, diff-guarded (offline, higher accuracy).
    #[default]
    LocalLlm,
    /// Uses the Provider chosen in Settings → Advanced, diff-guarded.
    Provider,
    /// Spike-only guard on Fast word substitutions using the Hex typing model.
    #[cfg(feature = "hex-spike")]
    Hex,
}

impl CorrectionEngine {
    /// Choices shown in Settings.
    pub const ALL: [Self; 2] = [Self::LocalLlm, Self::Provider];

    pub fn id(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::LocalLlm => "local_llm",
            Self::Provider => "provider",
            #[cfg(feature = "hex-spike")]
            Self::Hex => "hex",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::LocalLlm => "Local AI",
            Self::Provider => {
                if cfg!(feature = "local-only") {
                    "Local AI"
                } else {
                    "Bring your own AI"
                }
            }
            #[cfg(feature = "hex-spike")]
            Self::Hex => "Hex spike",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        #[cfg(feature = "hex-spike")]
        if text == Self::Hex.id() {
            return Some(Self::Hex);
        }
        // Older profiles used the Proofbird engine. The Fast model tier is independent.
        if text == Self::Fast.id() {
            return Some(Self::LocalLlm);
        }
        Self::ALL.into_iter().find(|engine| engine.id() == text)
    }
}

/// System prompt sent to LLM-backed Correction engines.
pub const CORRECTION_INSTRUCTIONS: &str = "\
Correct spelling, grammar, and punctuation in the user's text. Make only necessary changes. \
Keep names, numbers, links, code and Markdown unchanged. Output only the full corrected text, \
with no introduction or explanation.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorrectionError {
    Unavailable,
    KeyringLocked,
    RateLimited,
    InvalidOutput,
    Timeout,
}

impl CorrectionError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Unavailable => "Correction engine unavailable",
            Self::KeyringLocked => PlatformError::KeyringLocked.message(),
            Self::RateLimited => "Correction rate-limited",
            Self::InvalidOutput => "Correction engine returned invalid edits",
            Self::Timeout => "Correction timed out",
        }
    }
}

pub type CorrectionStream<'a> = BoxStream<'a, Result<Correction, CorrectionError>>;

/// Verify that `edits` are ordered, disjoint, and land on UTF-8 character boundaries in `text`.
pub(crate) fn validate_edits(text: &str, edits: &[Correction]) -> bool {
    let mut end = 0;
    for edit in edits {
        if edit.range.start < end || text.get(edit.range.clone()).is_none() {
            return false;
        }
        end = edit.range.end;
    }
    true
}

/// Drop no-op edits, sort by range, and verify that the remaining edits are disjoint
/// and valid UTF-8 ranges within `passage`.
pub(crate) fn normalize_edits(
    passage: &str,
    mut corrections: Vec<Correction>,
) -> Result<Vec<Correction>, CorrectionError> {
    corrections.retain(|edit| passage.get(edit.range.clone()) != Some(&edit.replacement));
    corrections.sort_by_key(|edit| (edit.range.start, edit.range.end));
    if !validate_edits(passage, &corrections) {
        return Err(CorrectionError::InvalidOutput);
    }
    Ok(corrections)
}

/// The Corrections for one part of a passage, such as a sentence. The part is finished: nothing
/// that arrives later changes or joins them. An error means that this part was not checked.
pub type CorrectionPart = Result<Vec<Correction>, CorrectionError>;

/// The parts of a passage, in order. Ranges are against the whole passage.
pub type PartStream<'a> = BoxStream<'a, CorrectionPart>;

/// A Correction request bound to what answers it.
pub struct CorrectionRequest<'a> {
    /// The [`Corrector::source`] that answers this request.
    pub source: String,
    /// Nothing is sent until this is polled.
    pub parts: PartStream<'a>,
}

/// What the field snapshot tells us about the start of the requested passage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PassageStart {
    /// The passage can be checked as starting a sentence.
    #[default]
    Standalone,
    /// The first word can continue a sentence, including when its left context was clipped.
    MidSentence,
}

/// Produces independent Corrections against the original input. Dropping the
/// stream must cancel the work for that request.
pub trait Corrector: Send + Sync {
    fn correct<'a>(&'a self, text: &'a str) -> CorrectionStream<'a>;

    /// Names what answers Corrections now, such as a Provider and its model. A rate limit
    /// holds back Always-on only for the source that returned it.
    fn source(&self) -> String {
        String::new()
    }

    /// Bind a request to one reading of the settings, so that its `source` names what
    /// really answers it. Override this if the source can change, or if the Corrector can
    /// finish one part of the passage before the next. By default the passage is one part.
    /// `flow` says what triggered it, for diagnostics.
    fn prepare(&self, text: String, _flow: crate::logline::Flow) -> CorrectionRequest<'_> {
        CorrectionRequest {
            source: self.source(),
            parts: stream::once(async move { self.correct(&text).try_collect().await }).boxed(),
        }
    }

    /// Prepare a Correction using only the requested text and a sentence position hint.
    fn prepare_with_start(
        &self,
        text: String,
        flow: crate::logline::Flow,
        _start: PassageStart,
    ) -> CorrectionRequest<'_> {
        self.prepare(text, flow)
    }
}
