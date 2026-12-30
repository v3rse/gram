//! Log lines shared by the daemon logger and `gram report`.
//!
//! One event is one line:
//!
//! ```text
//! <RFC3339> <LEVEL> <event-code> [key=value ...]
//! ```
//!
//! Example:
//!
//! ```text
//! 2026-12-02T18:04:00Z INFO trigger flow=fix app=firefox count=1 duration=40ms
//! 2026-12-02T18:04:01+01:00 WARN inference backend=local kind=timeout duration=1200ms
//! 2026-12-02T18:04:02.123Z ERROR error kind=replace_failed app=firefox toolkit=gtk
//! ```
//!
//! The daemon logger (GRAM-52) writes only with [`format_line`]. `gram report` keeps a
//! line only when [`parse_line`] accepts it, and drops every other line. Both use the
//! rules in this module, so a line the logger can write is a line the report can show.
//!
//! # Time and level
//!
//! The time is RFC 3339: `YYYY-MM-DDTHH:MM:SS`, an optional fraction of 1–9 digits,
//! then `Z` or a numeric offset `±HH:MM`. The level is `TRACE`, `DEBUG`, `INFO`,
//! `WARN`, or `ERROR`.
//!
//! # Event codes
//!
//! [`EventCode`] is closed. A new code is added here, and nowhere else:
//! `trigger`, `read`, `replace`, `refused`, `error`, `setup`, `inference` (development: `provider`),
//! `download`, `update`.
//!
//! # Fields
//!
//! Keys are [`FieldKey`]. A key appears at most once. Values have no spaces and no
//! quotes, so a sentence cannot be a value.
//!
//! | Key | Value |
//! |---|---|
//! | `count`, `bytes` | integer `0`–`9999999999`, no leading zero |
//! | `duration` | `<n>us`, `<n>ms`, or `<n>s`; `ms` and `s` may have a fraction of 1–3 digits |
//! | `reason` | one of the fixed [`ReplaceReason`] labels |
//! | `flow` | `fix`, `review`, `rewrite`, or `always_on` |
//! | `app` | app id, 1–64 of `A–Z a–z 0–9 . _ -` |
//! | `toolkit` | 1–32 of `A–Z a–z 0–9 . _ - +` |
//! | `kind`, `step`, `backend` (development: `provider`), `engine`, `result` | `[a-z][a-z0-9_-]{0,31}` |
//!
//! The grammar is a backstop. A single word from a field can match it. The writer uses
//! typed labels and takes app and toolkit values only from the platform adapter's metadata.
//! Field contents, window titles, config contents, and credentials must never reach the writer.
//! Secret detection is best effort. It rejects common key prefixes and token shapes, including
//! long hex strings. The source of each value is the privacy boundary.

use std::{borrow::Cow, collections::HashSet, fmt, sync::Arc, time::Duration};

use crate::{
    CorrectionEngine, CorrectionError, DownloadError, RewriteError, Trigger,
    platform::{AppIdentity, FieldIdentity, PlatformError},
};

/// Levels a log line may carry, from lowest to highest severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub const ALL: [Level; 5] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Warn,
        Level::Error,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == text)
    }
}

/// Closed set of event codes. GRAM-52 logs these and no others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventCode {
    Trigger,
    Read,
    Replace,
    Refused,
    Error,
    Setup,
    Provider,
    Download,
    Update,
}

impl EventCode {
    pub const ALL: [EventCode; 9] = [
        EventCode::Trigger,
        EventCode::Read,
        EventCode::Replace,
        EventCode::Refused,
        EventCode::Error,
        EventCode::Setup,
        EventCode::Provider,
        EventCode::Download,
        EventCode::Update,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EventCode::Trigger => "trigger",
            EventCode::Read => "read",
            EventCode::Replace => "replace",
            EventCode::Refused => "refused",
            EventCode::Error => "error",
            EventCode::Setup => "setup",
            EventCode::Provider => {
                if cfg!(feature = "local-only") {
                    "inference"
                } else {
                    "provider"
                }
            }
            EventCode::Download => "download",
            EventCode::Update => "update",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|code| code.as_str() == text)
    }
}

/// Keys that may follow an event code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldKey {
    App,
    Toolkit,
    Kind,
    Count,
    Duration,
    Step,
    Provider,
    Engine,
    Flow,
    Result,
    Reason,
    Bytes,
}

impl FieldKey {
    pub const ALL: [FieldKey; 12] = [
        FieldKey::App,
        FieldKey::Toolkit,
        FieldKey::Kind,
        FieldKey::Count,
        FieldKey::Duration,
        FieldKey::Step,
        FieldKey::Provider,
        FieldKey::Engine,
        FieldKey::Flow,
        FieldKey::Result,
        FieldKey::Reason,
        FieldKey::Bytes,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FieldKey::App => "app",
            FieldKey::Toolkit => "toolkit",
            FieldKey::Kind => "kind",
            FieldKey::Count => "count",
            FieldKey::Duration => "duration",
            FieldKey::Step => "step",
            FieldKey::Provider => {
                if cfg!(feature = "local-only") {
                    "backend"
                } else {
                    "provider"
                }
            }
            FieldKey::Engine => "engine",
            FieldKey::Flow => "flow",
            FieldKey::Result => "result",
            FieldKey::Reason => "reason",
            FieldKey::Bytes => "bytes",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.as_str() == text)
    }
}

macro_rules! labels {
    ($name:ident { $($variant:ident => $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub(crate) fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

labels!(Flow {
    Fix => "fix",
    Review => "review",
    Rewrite => "rewrite",
    AlwaysOn => "always_on",
});

impl From<Trigger> for Flow {
    fn from(trigger: Trigger) -> Self {
        match trigger {
            Trigger::Fix => Self::Fix,
            Trigger::Review => Self::Review,
            Trigger::Rewrite => Self::Rewrite,
        }
    }
}

#[cfg(feature = "local-only")]
labels!(ProviderId {Local => "local",});
#[cfg(not(feature = "local-only"))]
labels!(ProviderId {
    Local => "local",
    OpenAi => "openai",
    Google => "google",
    OpenRouter => "openrouter",
    Ollama => "ollama",
    LlamaCpp => "llama_cpp",
    Anthropic => "anthropic",
    OpenCode => "opencode",
});

labels!(Step {
    Startup => "startup",
    ToneMemory => "tone_memory",
    Autostart => "autostart",
    Sounds => "sounds",
    Tray => "tray",
    Accessibility => "accessibility",
    InputMethod => "input-method",
    Keys => "keys",
});

labels!(Outcome {
    Started => "started",
    Ok => "ok",
    Failed => "failed",
    Partial => "partial",
    Unconfirmed => "unconfirmed",
    Blocked => "blocked",
    NeedsFix => "needs_fix",
});

// Shared by refused preflights and partial or unconfirmed writes.
labels!(ReplaceReason {
    SelectionTimeout => "selection_timeout",
    KeyTimeout => "key_timeout",
    SelectionMismatch => "selection_mismatch",
    TextMismatch => "text_mismatch",
    SelectedTextMismatch => "selected_text_mismatch",
    FocusLost => "focus_lost",
    AmbiguousBoundary => "ambiguous_boundary",
    RangeUnsupported => "range_unsupported",
    KeyPostFailed => "key_post_failed",
    Changed => "changed",
    AccessDenied => "access_denied",
    InvalidRange => "invalid_range",
    Unsupported => "unsupported",
    Unavailable => "unavailable",
    Incomplete => "incomplete",
});

impl From<PlatformError> for ReplaceReason {
    fn from(error: PlatformError) -> Self {
        match error {
            PlatformError::Changed => Self::Changed,
            PlatformError::NoField => Self::FocusLost,
            PlatformError::AccessDenied => Self::AccessDenied,
            PlatformError::InvalidRange => Self::InvalidRange,
            PlatformError::Unsupported => Self::Unsupported,
            PlatformError::Unavailable
            | PlatformError::NeedsRestart
            | PlatformError::KeyringUnavailable
            | PlatformError::KeyringLocked => Self::Unavailable,
        }
    }
}

/// The source of an error or refusal. Each mapping uses a closed error type or a fixed label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Platform(PlatformError),
    Correction(CorrectionError),
    Rewrite(RewriteError),
    Download(DownloadError),
    BlockedApp,
    Password,
    PlayerMissing,
    PlayerFailed,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Platform(error) => match error {
                PlatformError::Changed => "text_changed",
                PlatformError::NoField => "no_field",
                PlatformError::AccessDenied => "access_denied",
                PlatformError::InvalidRange => "invalid_range",
                PlatformError::NeedsRestart => "needs_restart",
                #[cfg(feature = "local-only")]
                PlatformError::KeyringUnavailable | PlatformError::KeyringLocked => "unavailable",
                #[cfg(not(feature = "local-only"))]
                PlatformError::KeyringUnavailable => "keyring_unavailable",
                #[cfg(not(feature = "local-only"))]
                PlatformError::KeyringLocked => "keyring_locked",
                PlatformError::Unavailable => "platform_unavailable",
                PlatformError::Unsupported => "unsupported",
            },
            Self::Correction(error) => match error {
                CorrectionError::Unavailable => "corrector_unavailable",
                CorrectionError::KeyringLocked => {
                    Self::Platform(PlatformError::KeyringLocked).as_str()
                }
                CorrectionError::InvalidOutput => "invalid_correction",
                CorrectionError::RateLimited => "rate_limited",
                CorrectionError::Timeout => "timeout",
            },
            Self::Rewrite(error) => match error {
                RewriteError::Unavailable => "unavailable",
                RewriteError::Timeout => "timeout",
                RewriteError::Auth => "auth",
                RewriteError::KeyStore(error) => Self::Platform(error).as_str(),
                RewriteError::RateLimited => "rate_limited",
                RewriteError::BadOutput => "bad_output",
            },
            Self::Download(error) => match error {
                DownloadError::Failed => "download_failed",
                DownloadError::Mismatch => "checksum_mismatch",
                DownloadError::Cancelled => "download_cancelled",
            },
            Self::BlockedApp => "blocked_app",
            Self::Password => "password",
            Self::PlayerMissing => "player_missing",
            Self::PlayerFailed => "player_failed",
        }
    }
}

/// One typed `key=value`. Textual metadata is checked before it becomes a field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field<'a>(FieldKey, Cow<'a, str>);

impl<'a> Field<'a> {
    pub fn flow(value: Flow) -> Self {
        Self(FieldKey::Flow, value.as_str().into())
    }

    /// Build a kind field from a known event reason.
    ///
    /// ```compile_fail
    /// use gram_core::logline::Field;
    /// Field::kind("freeform");
    /// ```
    pub fn kind(value: Kind) -> Self {
        Self(FieldKey::Kind, value.as_str().into())
    }

    pub fn provider(value: ProviderId) -> Self {
        Self(FieldKey::Provider, value.as_str().into())
    }

    pub fn engine(value: CorrectionEngine) -> Self {
        Self(FieldKey::Engine, value.id().into())
    }

    pub fn result(value: Outcome) -> Self {
        Self(FieldKey::Result, value.as_str().into())
    }

    /// Only fixed codes can reach the log.
    /// ```compile_fail
    /// use gram_core::logline::Field;
    /// Field::reason("freeform");
    /// ```
    pub fn reason(value: ReplaceReason) -> Self {
        Self(FieldKey::Reason, value.as_str().into())
    }

    pub fn step(value: Step) -> Self {
        Self(FieldKey::Step, value.as_str().into())
    }

    pub fn count(value: usize) -> Self {
        Self(FieldKey::Count, value.to_string().into())
    }

    pub fn bytes(value: usize) -> Self {
        Self(FieldKey::Bytes, value.to_string().into())
    }

    pub fn duration(value: Duration) -> Self {
        Self(
            FieldKey::Duration,
            format!("{}ms", value.as_millis()).into(),
        )
    }

    pub(crate) fn app(app: &'a AppIdentity) -> Option<Self> {
        value_allowed(FieldKey::App, &app.id).then(|| Self(FieldKey::App, app.id.as_str().into()))
    }

    pub(crate) fn toolkit(identity: &'a FieldIdentity) -> Option<Self> {
        let name = identity.toolkit.as_deref()?;
        value_allowed(FieldKey::Toolkit, name).then(|| Self(FieldKey::Toolkit, name.into()))
    }
}

type Record = dyn Fn(Level, EventCode, &[Field<'_>]) + Send + Sync;

/// The core can emit diagnostics without depending on the filesystem or a global logger.
#[derive(Clone, Default)]
pub struct DiagnosticLog(Option<(Level, Arc<Record>)>);

impl DiagnosticLog {
    pub fn new(record: impl Fn(Level, EventCode, &[Field<'_>]) + Send + Sync + 'static) -> Self {
        Self::filtered(Level::Trace, record)
    }

    pub fn filtered(
        min_level: Level,
        record: impl Fn(Level, EventCode, &[Field<'_>]) + Send + Sync + 'static,
    ) -> Self {
        Self(Some((min_level, Arc::new(record))))
    }

    pub(crate) fn enabled(&self, level: Level) -> bool {
        self.0.as_ref().is_some_and(|(min, _)| level >= *min)
    }

    pub fn record(&self, level: Level, code: EventCode, fields: &[Field<'_>]) {
        if let Some((min, record)) = &self.0
            && level >= *min
        {
            record(level, code, fields);
        }
    }
}

/// One event, ready to be written as a single line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogEvent<'a> {
    pub time: &'a str,
    pub level: Level,
    pub code: EventCode,
    pub fields: &'a [Field<'a>],
}

/// Why [`format_line`] refused an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineError {
    /// The time is not RFC 3339, as this module defines it.
    Time,
    /// A value is empty, the wrong shape for its key, or a secret.
    Value,
    /// The same key appears twice.
    DuplicateKey,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            LineError::Time => "log time is not RFC 3339",
            LineError::Value => "log field value is not allowed",
            LineError::DuplicateKey => "log field key is repeated",
        })
    }
}

impl std::error::Error for LineError {}

/// A line [`parse_line`] accepted, in canonical form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLine {
    pub time: String,
    pub level: Level,
    pub code: EventCode,
    pub fields: Vec<(FieldKey, String)>,
}

impl fmt::Display for ParsedLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {}",
            self.time,
            self.level.as_str(),
            self.code.as_str()
        )?;
        for (key, value) in &self.fields {
            write!(f, " {}={value}", key.as_str())?;
        }
        Ok(())
    }
}

/// Writes one log line. The result is always a line [`parse_line`] accepts.
pub fn format_line(event: &LogEvent<'_>) -> Result<String, LineError> {
    if !valid_time(event.time) {
        return Err(LineError::Time);
    }
    let mut seen = HashSet::new();
    let mut line = format!(
        "{} {} {}",
        event.time,
        event.level.as_str(),
        event.code.as_str()
    );
    for field in event.fields {
        if !seen.insert(field.0) {
            return Err(LineError::DuplicateKey);
        }
        if !value_allowed(field.0, &field.1) {
            return Err(LineError::Value);
        }
        line.push(' ');
        line.push_str(field.0.as_str());
        line.push('=');
        line.push_str(&field.1);
    }
    Ok(line)
}

/// Accepts a log line, or `None` when it is not the format above.
///
/// The report uses this as its allow-list. Callers that show logs drop every
/// `None` and tell the reader how many lines were dropped.
pub fn parse_line(line: &str) -> Option<ParsedLine> {
    if line.is_empty() || line.chars().any(char::is_control) {
        return None;
    }
    let mut parts = line.split(' ');
    let time = parts.next()?;
    let level = Level::parse(parts.next()?)?;
    let code = EventCode::parse(parts.next()?)?;
    if !valid_time(time) {
        return None;
    }
    let mut fields = Vec::new();
    let mut seen = HashSet::new();
    for part in parts {
        let (key, value) = part.split_once('=')?;
        if value.is_empty() {
            return None;
        }
        let key = FieldKey::parse(key)?;
        if !seen.insert(key) || !value_allowed(key, value) {
            return None;
        }
        fields.push((key, value.to_owned()));
    }
    Some(ParsedLine {
        time: time.to_owned(),
        level,
        code,
        fields,
    })
}

/// The canonical line when `line` matches the format, otherwise `None`.
pub fn accepted_line(line: &str) -> Option<String> {
    parse_line(line).map(|parsed| parsed.to_string())
}

fn value_allowed(key: FieldKey, value: &str) -> bool {
    if value.is_empty() || looks_like_secret(value) {
        return false;
    }
    match key {
        FieldKey::Count | FieldKey::Bytes => is_count(value),
        FieldKey::Duration => is_duration(value),
        FieldKey::Reason => ReplaceReason::ALL
            .iter()
            .any(|reason| reason.as_str() == value),
        FieldKey::Flow => matches!(value, "fix" | "review" | "rewrite" | "always_on"),
        FieldKey::App => is_token(value, 64, "._-"),
        FieldKey::Toolkit => is_token(value, 32, "._-+"),
        FieldKey::Kind
        | FieldKey::Step
        | FieldKey::Provider
        | FieldKey::Engine
        | FieldKey::Result => is_label(value),
    }
}

/// Recognizes field values or standalone tokens that look like API keys or secrets.
pub fn looks_like_secret(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "gsk_",
        "aiza",
        "ghp_",
        "github_pat_",
        "xox",
        "akia",
        "glpat-",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
    ];
    if PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }
    if lower.contains("api_key") || lower.contains("apikey") {
        return true;
    }
    if value.len() >= 24 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return true;
    }
    let upper = value.chars().filter(|c| c.is_ascii_uppercase()).count();
    let lower_n = value.chars().filter(|c| c.is_ascii_lowercase()).count();
    value.len() >= 20 && !value.contains('.') && upper >= 2 && lower_n >= 2
}

/// Replaces any token in `text` matched by [`looks_like_secret`] with `[redacted]`.
pub fn scrub_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let len = rest
            .char_indices()
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .map_or(rest.len(), |(idx, _)| idx);
        if len > 0 {
            let token = &rest[..len];
            let trimmed = token.trim_end_matches('.');
            if !trimmed.is_empty() && looks_like_secret(trimmed) {
                out.push_str("[redacted]");
                out.push_str(&token[trimmed.len()..]);
            } else {
                out.push_str(token);
            }
            rest = &rest[len..];
        } else {
            let c = rest.chars().next().expect("rest is not empty");
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

fn is_count(value: &str) -> bool {
    if value == "0" {
        return true;
    }
    let bytes = value.as_bytes();
    (1..=10).contains(&bytes.len())
        && bytes[0] != b'0'
        && bytes.iter().all(|byte| byte.is_ascii_digit())
}

fn is_duration(value: &str) -> bool {
    let unit_at = value
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(unit_at);
    if !matches!(unit, "us" | "ms" | "s") {
        return false;
    }
    let Some((whole, frac)) = number.split_once('.') else {
        return is_count(number);
    };
    if unit == "us" {
        return false;
    }
    is_count(whole)
        && (1..=3).contains(&frac.len())
        && frac.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_label(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && value.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// App ids and toolkit names. `extra` is the punctuation allowed after the first character.
fn is_token(value: &str, max: usize, extra: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && value.len() <= max
        && chars.all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn valid_time(text: &str) -> bool {
    let bytes = text.as_bytes();
    if !(20..=35).contains(&bytes.len()) {
        return false;
    }
    if !(digits(&bytes[0..4])
        && bytes[4] == b'-'
        && digits(&bytes[5..7])
        && bytes[7] == b'-'
        && digits(&bytes[8..10])
        && bytes[10] == b'T'
        && digits(&bytes[11..13])
        && bytes[13] == b':'
        && digits(&bytes[14..16])
        && bytes[16] == b':'
        && digits(&bytes[17..19]))
    {
        return false;
    }
    let Ok(year) = text[0..4].parse::<u16>() else {
        return false;
    };
    let Ok(month) = text[5..7].parse::<u8>() else {
        return false;
    };
    let Ok(day) = text[8..10].parse::<u8>() else {
        return false;
    };
    let Ok(hour) = text[11..13].parse::<u8>() else {
        return false;
    };
    let Ok(minute) = text[14..16].parse::<u8>() else {
        return false;
    };
    let Ok(second) = text[17..19].parse::<u8>() else {
        return false;
    };
    valid_date(year, month, day)
        && hour <= 23
        && minute <= 59
        && second <= 60
        && valid_zone(&text[19..])
}

fn digits(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| byte.is_ascii_digit())
}

fn valid_date(year: u16, month: u8, day: u8) -> bool {
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap(year) => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max).contains(&day)
}

fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn valid_zone(rest: &str) -> bool {
    let rest = if let Some(rest) = rest.strip_prefix('.') {
        let digits = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if !(1..=9).contains(&digits) {
            return false;
        }
        &rest[digits..]
    } else {
        rest
    };
    if rest == "Z" {
        return true;
    }
    let Some(rest) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) else {
        return false;
    };
    if rest.len() != 5 || rest.as_bytes()[2] != b':' {
        return false;
    }
    let Ok(hour) = rest[0..2].parse::<u8>() else {
        return false;
    };
    let Ok(minute) = rest[3..5].parse::<u8>() else {
        return false;
    };
    digits(&rest.as_bytes()[0..2]) && digits(&rest.as_bytes()[3..5]) && hour <= 23 && minute <= 59
}
