//! The seven jobs that connect gram to the host system.

use std::{fmt, future::Future, ops::Range, path::PathBuf, time::Instant};

use futures::stream::BoxStream;

use crate::{Correction, HotkeyPolicy, SurfacePlacement};

/// Hard separators preserved by Corrections. Each occupies one UTF-16 unit.
pub const LINE_BREAKS: [char; 5] = ['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'];

pub type PlatformResult<T> = Result<T, PlatformError>;
pub type EventStream<T> = BoxStream<'static, T>;

/// Error codes carry no field text or credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Changed,
    NoField,
    AccessDenied,
    /// The focused app has no accessibility tree yet, and one restart gives it one.
    /// Gram does not restart it.
    NeedsRestart,
    InvalidRange,
    KeyringUnavailable,
    KeyringLocked,
    Unavailable,
    Unsupported,
}

impl PlatformError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Changed => "Text changed. Press again.",
            Self::NoField => "No text field here",
            Self::AccessDenied => "Cannot access this field",
            Self::NeedsRestart => "Restart this app so gram can reach it",
            Self::InvalidRange => "Invalid text range",
            #[cfg(not(feature = "local-only"))]
            Self::KeyringUnavailable => "Keyring unavailable",
            #[cfg(not(feature = "local-only"))]
            Self::KeyringLocked => "Your keyring is locked. Unlock it and try again.",
            #[cfg(feature = "local-only")]
            Self::KeyringLocked | Self::KeyringUnavailable => "Storage unavailable",
            Self::Unavailable => "Platform service unavailable",
            Self::Unsupported => "Operation unavailable here",
        }
    }
}

impl fmt::Display for PlatformError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for PlatformError {}

/// A setup fix or reset failed. The text is the one-line reason shown by `gram setup`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    Failed(String),
}

impl SetupError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for SetupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SetupError {}

impl From<PlatformError> for SetupError {
    fn from(error: PlatformError) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Adapter-issued identity for a focused field. A focus change invalidates it,
/// including a move to another field with identical text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FieldId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIdentity {
    pub id: String,
    pub name: String,
}

/// An app whose launcher can turn on Text access at the next launch.
pub struct TextAccessApp {
    pub app: AppIdentity,
    pub launcher_ready: bool,
}

/// Adapter-supplied log metadata for a field. The app ID and toolkit identify the host.
pub struct FieldIdentity {
    pub app: AppIdentity,
    pub toolkit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusedField {
    pub id: FieldId,
    pub is_password: bool,
}

/// Focus metadata can be read before requesting typed text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Focus {
    pub app: AppIdentity,
    pub field: Option<FocusedField>,
}

/// The part of a field the adapter could read.
#[derive(Clone, PartialEq, Eq)]
pub struct TextSnapshot {
    pub text: String,
    /// Position of the snapshot in the field, in adapter-defined units.
    /// Callers pass it back unchanged when writing.
    pub start: usize,
    /// UTF-8 byte range relative to `text`. An empty range means no selection.
    pub selection: Option<Range<usize>>,
    /// Caret position from the start of the field, in adapter-defined units.
    /// Callers pass it back unchanged. None means the adapter has no reliable position.
    pub caret: Option<usize>,
    pub truncated: bool,
}

impl TextSnapshot {
    /// A write can move the caret. Only trust the selection if the text
    /// still matches what gram wrote in the same window.
    pub fn selection_if_unchanged(self, expected: &Self) -> PlatformResult<Option<Range<usize>>> {
        if self.start != expected.start
            || self.truncated != expected.truncated
            || self.text != expected.text
        {
            return Err(PlatformError::Changed);
        }
        Ok(self.selection.filter(|range| !range.is_empty()))
    }
}

/// One guarded batch. Edits are ordered and disjoint, with UTF-8 byte ranges
/// relative to `expected.text`.
pub struct GuardedReplace<'a> {
    pub field: &'a FieldId,
    pub expected: &'a TextSnapshot,
    /// Whether the selection and any adapter-required caret must still match. Undo uses
    /// [`ReplaceGuard::TextOnly`] so a later caret move does not block it.
    pub guard: ReplaceGuard,
    pub edits: &'a [Correction],
}

impl GuardedReplace<'_> {
    pub fn validate(&self) -> PlatformResult<()> {
        crate::correction::validate_edits(&self.expected.text, self.edits)
            .then_some(())
            .ok_or(PlatformError::InvalidRange)
    }

    /// Build the updated window for toolkits that accept a single text change.
    pub fn updated_text(&self) -> PlatformResult<String> {
        self.validate()?;
        let mut text = self.expected.text.clone();
        for edit in self.edits.iter().rev() {
            text.replace_range(edit.range.clone(), &edit.replacement);
        }
        Ok(text)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReplaceGuard {
    /// Require the original text, selection, and any adapter-required caret.
    Snapshot,
    /// Undo checks the new text. The user may have moved the selection since Apply.
    TextOnly,
}

/// A definite refusal before any edit, with text-free diagnostic detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriteFailure {
    pub error: PlatformError,
    pub reason: crate::logline::ReplaceReason,
}

impl From<PlatformError> for WriteFailure {
    fn from(error: PlatformError) -> Self {
        Self {
            error,
            reason: error.into(),
        }
    }
}

impl WriteFailure {
    pub fn changed(reason: crate::logline::ReplaceReason) -> Self {
        Self {
            error: PlatformError::Changed,
            reason,
        }
    }
}

/// What a later automatic Fix part must check after a confirmed write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixContinuation {
    /// The editor can keep or drop the original selection.
    TextOnly,
    /// The editor confirmed a collapsed selection at this adapter-defined offset.
    Caret(usize),
    /// The editor changed position or could not confirm it.
    Interrupted,
}

/// Outcome of a [`PlatformAdapter::replace`] batch.
///
/// `replace` returns `Err` only when none of its edits is in the field or on its way
/// there: it sent none, the app refused, or gram took the edit back and saw that. In
/// every other case `error` records the failure, so single-edit callers cannot mistake
/// a partial or unconfirmed batch for a clean success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplaceOutcome {
    /// The edits gram saw in the field, counted from the first.
    pub applied: usize,
    pub error: Option<PlatformError>,
    /// Optional detail for diagnostics. Never changes the error or Undo semantics.
    pub reason: Option<crate::logline::ReplaceReason>,
    /// The edit after those may or may not be in the field: it was sent, or may have
    /// been, and gram did not see the result.
    pub unconfirmed: bool,
    /// When the editor normalized quotes or paragraph breaks, the confirmed prefix with the
    /// actual replacement strings, in the original request coordinates.
    pub normalized: Option<Vec<Correction>>,
    /// Independent of this batch's result and of explicit Undo.
    pub continuation: FixContinuation,
}

impl ReplaceOutcome {
    pub fn complete(applied: usize) -> Self {
        Self {
            applied,
            error: None,
            unconfirmed: false,
            reason: None,
            normalized: None,
            continuation: FixContinuation::TextOnly,
        }
    }

    /// `applied` edits are in the field and the next one may be.
    pub fn unconfirmed(applied: usize, error: PlatformError) -> Self {
        Self {
            applied,
            error: Some(error),
            unconfirmed: true,
            reason: None,
            normalized: None,
            continuation: FixContinuation::TextOnly,
        }
    }

    pub fn with_reason(mut self, reason: crate::logline::ReplaceReason) -> Self {
        self.reason = Some(reason);
        self
    }

    /// Use the same confirmed text for later edits, the change list and Undo.
    pub(crate) fn confirmed<'a>(
        &'a self,
        edits: &'a [Correction],
    ) -> PlatformResult<&'a [Correction]> {
        let prefix = edits
            .get(..self.applied)
            .ok_or(PlatformError::InvalidRange)?;
        let Some(actual) = &self.normalized else {
            return Ok(prefix);
        };
        if actual.len() != prefix.len()
            || actual.iter().zip(prefix).any(|(a, b)| a.range != b.range)
        {
            return Err(PlatformError::InvalidRange);
        }
        Ok(actual)
    }

    pub fn is_complete(&self, expected: usize) -> bool {
        !self.unconfirmed && self.error.is_none() && self.applied == expected
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocateTarget {
    Field,
    /// UTF-8 byte range relative to the start of the field.
    Range(Range<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    /// Convert an AppKit rectangle `[x, y, width, height]` (origin at the bottom left of the
    /// primary screen, y up, in points) into gram's coordinates (origin at the top left of
    /// the primary screen, y down, in points). `primary_height` is the height of
    /// `NSScreen.screens[0].frame`. Accessibility and Core Graphics already use gram's
    /// coordinates, so only AppKit rectangles such as `NSScreen.visibleFrame` need this.
    pub fn from_appkit(primary_height: f64, [x, y, width, height]: [f64; 4]) -> Self {
        Self {
            x,
            y: primary_height - y - height,
            width,
            height,
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()) - x;
        let height = self.bottom().min(other.bottom()) - y;
        (width > 0.0 && height > 0.0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }
}

/// All rectangles use the same logical screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldGeometry {
    /// Bounds of the requested field or range, when known. A field rectangle
    /// can serve as a coarse anchor when an editor gives no range or caret bounds.
    pub bounds: Option<ScreenRect>,
    /// Visible portion of `bounds`, or of `caret` when there are no bounds.
    /// With either one known, `None` means hidden: scrolled or clipped away.
    pub visible_bounds: Option<ScreenRect>,
    /// A thin rectangle at the caret, at least 1 px wide. Adapters report it
    /// when `bounds` is unknown (Firefox) or the editor is tall for its window.
    pub caret: Option<ScreenRect>,
    pub window: ScreenRect,
    /// The output bounds with reserved areas removed.
    pub work_area: ScreenRect,
}

/// Watch events carry no text. A caller reads again to confirm a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalidation {
    Focus,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Trigger {
    Fix,
    Review,
    Rewrite,
}

impl Trigger {
    pub const ALL: [Self; 3] = [Self::Fix, Self::Review, Self::Rewrite];

    /// The name Settings shows.
    pub fn name(self) -> &'static str {
        match self {
            Self::Fix => "Fix",
            Self::Review => "Review",
            Self::Rewrite => "Rewrite",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CaughtKey {
    Enter,
    ShiftEnter,
    Tab,
    Escape,
    Undo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupStep {
    pub id: String,
    pub title: String,
    pub depends_on: Vec<String>,
    pub needs_app_restart: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupStatus {
    /// The step is in place. `warning` is reported, and the step still passes.
    Ready {
        warning: Option<String>,
    },
    NeedsFix {
        guidance: String,
    },
    /// The user must apply these instructions. Setup cannot apply them.
    Manual {
        guidance: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SecretStore {
    Keyring,
    File,
}

/// Whether a system keyring can take a key, and whether it is known to have no password.
///
/// `no_password` is `Some` only when that fact is cheap to see from the keyring's file header.
/// The header is not the stored key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyringStatus {
    pub available: bool,
    pub no_password: Option<bool>,
}

/// The core verifies the artifact before asking the adapter to install it.
///
/// `sha256_hex` is the hash the signature covered. The installer checks the
/// file still has those bytes before it unpacks them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedBuild {
    pub version: String,
    pub target: String,
    pub artifact: PathBuf,
    pub sha256_hex: String,
}

pub trait PlatformAdapter: Send + Sync {
    // Text access

    /// Only the app's own verified Setup shortcut field may use the offline
    /// practice engine through the desktop write path.
    fn is_setup_practice(
        &self,
        _field: &FieldId,
    ) -> impl Future<Output = PlatformResult<bool>> + Send {
        async { Ok(false) }
    }

    /// Read only if this field is still focused and can safely be read.
    fn read(&self, field: &FieldId) -> impl Future<Output = PlatformResult<TextSnapshot>> + Send;

    /// Keep accepted steps separate in one guarded Undo batch when replacing
    /// the intervening text can cross an editor boundary or erase formatting.
    fn review_undo_per_step(&self, _field: &FieldId) -> impl Future<Output = bool> + Send {
        async { false }
    }

    /// Single LFs that represent a visual blank line inside the Rewrite range.
    /// Return their UTF-8 byte offsets relative to the passage, in order.
    fn rewrite_blank_lines(
        &self,
        _field: &FieldId,
        _text: &str,
        _range: Range<usize>,
    ) -> impl Future<Output = PlatformResult<Vec<usize>>> + Send {
        async { Ok(Vec::new()) }
    }

    /// Return the selection in the exact window gram wrote, or Changed if
    /// its text differs. Adapters with capped reads must use the written range.
    fn written_selection(
        &self,
        field: &FieldId,
        expected: &TextSnapshot,
    ) -> impl Future<Output = PlatformResult<Option<Range<usize>>>> + Send {
        async { self.read(field).await?.selection_if_unchanged(expected) }
    }
    /// Local spelling needs the surrounding text and an unambiguous UTF-8 caret.
    /// Decline a selection, a clipped read or an unknown position.
    fn spelling_context(
        &self,
        _field: &FieldId,
    ) -> impl Future<Output = Option<(String, usize)>> + Send {
        async { None }
    }

    /// Metadata for a recent read, when known from the adapter. This does not read field text.
    fn field_identity(
        &self,
        _field: &FieldId,
    ) -> impl Future<Output = Option<FieldIdentity>> + Send {
        async { None }
    }

    fn locate(
        &self,
        field: &FieldId,
        target: LocateTarget,
    ) -> impl Future<Output = PlatformResult<FieldGeometry>> + Send;
    /// Locate the focused field and place its surfaces. An adapter can supply a
    /// placement from platform-specific measurements when field geometry is incomplete.
    fn locate_surface(
        &self,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<(FieldGeometry, Option<SurfacePlacement>)>> + Send
    {
        async move {
            let geometry = self.locate(field, LocateTarget::Field).await?;
            Ok((geometry, SurfacePlacement::for_field(geometry)))
        }
    }

    /// Bounds of the focused window and its work area, for feedback without a field.
    /// With no window, return the focused output's work area for both bounds.
    fn notice_anchor(
        &self,
    ) -> impl Future<Output = PlatformResult<(ScreenRect, ScreenRect)>> + Send;
    /// Check focus and the expected snapshot using `request.guard`, then apply
    /// the batch. A toolkit that applies edits separately can stop after a prefix
    /// if focus or text changes, returning the confirmed count and any post-commit
    /// failure. Errors before any edit leave the field text untouched.
    fn replace(
        &self,
        request: GuardedReplace<'_>,
    ) -> impl Future<Output = PlatformResult<ReplaceOutcome>> + Send;
    /// The originating flow stays the same for Undo. Adapters can use it
    /// to keep a Rewrite atomic even when its replacement is short.
    fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        _flow: crate::logline::Flow,
    ) -> impl Future<Output = Result<ReplaceOutcome, WriteFailure>> + Send {
        async move { self.replace(request).await.map_err(Into::into) }
    }
    fn watch(&self) -> impl Future<Output = PlatformResult<EventStream<Invalidation>>> + Send;

    // Setup

    fn setup_steps(&self) -> impl Future<Output = PlatformResult<Vec<SetupStep>>> + Send;
    fn check_setup(&self, id: &str) -> impl Future<Output = PlatformResult<SetupStatus>> + Send;
    fn fix_setup(&self, id: &str) -> impl Future<Output = Result<(), SetupError>> + Send;
    fn reset_setup(&self, id: &str) -> impl Future<Output = Result<(), SetupError>> + Send;

    // Keys

    /// This desktop's default shortcuts and the chords gram must not bind on it.
    fn hotkey_policy(&self) -> HotkeyPolicy;
    fn bind_label(&self, trigger: Trigger) -> impl Future<Output = PlatformResult<String>> + Send;
    /// The key chord that undoes the last Apply, as the platform labels it: `Ctrl+Z` on
    /// Linux, `Cmd+Z` on macOS. The add-on catches the same key as [`CaughtKey::Undo`].
    fn undo_label(&self) -> String;
    fn can_catch_keys(&self, field: &FieldId) -> impl Future<Output = PlatformResult<bool>> + Send;
    /// Catch only these keys while the stream is open, the field has focus,
    /// and the optional deadline has not passed.
    fn catch_keys(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> impl Future<Output = PlatformResult<EventStream<CaughtKey>>> + Send;

    /// Call `on_arm` before the adapter can intercept any key. Until then,
    /// Core can safely replace a pending focus check with a new request.
    fn catch_keys_with_notice(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
        on_arm: impl FnOnce() + Send,
    ) -> impl Future<Output = PlatformResult<EventStream<CaughtKey>>> + Send {
        async move {
            on_arm();
            self.catch_keys(field, keys, deadline).await
        }
    }

    // App identity

    /// Identify the focused app without inspecting its fields.
    fn focused_app(&self) -> impl Future<Output = PlatformResult<Option<AppIdentity>>> + Send;
    /// Look up setup help for a focused app that has no accessibility tree.
    /// On-request flows call this only after a trigger cannot find a field.
    fn text_access_app(&self) -> impl Future<Output = Option<TextAccessApp>> + Send {
        async { None }
    }
    /// Identify the focused app and field together. Linux may sample text
    /// to locate the active block, so never use discovery to verify a known ID.
    fn focus(&self) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send;
    /// Find a field after the caller has checked this app against the Blocklist.
    /// Backends that enable app accessibility must match this identity before doing so.
    fn focus_for_app(
        &self,
        _app: &AppIdentity,
    ) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send {
        self.focus()
    }

    /// Identify the field for a Fix pressed while another Fix owns `previous`.
    /// Keep its guarded target until a different readable field is found.
    /// Cancelling a lookup must leave the target intact.
    fn focus_for_repeat(
        &self,
        app: &AppIdentity,
        _previous: &FieldId,
    ) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send {
        self.focus_for_app(app)
    }

    /// Verify a known field in an app already checked against the Blocklist.
    /// Native adapters must leave the target for a caught Undo intact, even
    /// if this metadata check is cancelled or finishes late.
    fn verify_field(
        &self,
        app: &AppIdentity,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        async {
            let focus = self
                .focus_for_app(app)
                .await?
                .ok_or(PlatformError::Changed)?;
            let target = focus.field.ok_or(PlatformError::Changed)?;
            if focus.app != *app || target.id != *field || target.is_password {
                return Err(PlatformError::Changed);
            }
            Ok(())
        }
    }

    /// Prepare a new Fix after the previous run has retired. Refresh only
    /// the saved field. Discovering a successor can itself sample its text.
    fn refresh_fix_field(
        &self,
        app: &AppIdentity,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        self.verify_field(app, field)
    }

    /// The apps with an open window, each once, for the user to pick one for the Blocklist.
    /// Reads window metadata only, never text. Called only when the user asks to pick.
    fn open_apps(&self) -> impl Future<Output = PlatformResult<Vec<AppIdentity>>> + Send;

    // Secrets

    fn keyring_status(&self) -> impl Future<Output = PlatformResult<KeyringStatus>> + Send;
    fn store_secret(
        &self,
        store: SecretStore,
        id: &str,
        value: &str,
    ) -> impl Future<Output = PlatformResult<()>> + Send;
    fn read_secret(
        &self,
        store: SecretStore,
        id: &str,
    ) -> impl Future<Output = PlatformResult<Option<String>>> + Send;

    // Autostart

    fn autostart_enabled(&self) -> impl Future<Output = PlatformResult<bool>> + Send;
    fn set_autostart(&self, enabled: bool) -> impl Future<Output = PlatformResult<()>> + Send;

    // Updates

    fn install_and_restart(
        &self,
        build: &VerifiedBuild,
    ) -> impl Future<Output = PlatformResult<()>> + Send;
}

/// A shared adapter is an adapter. The daemon hands one handle to the core and keeps another
/// for jobs the user starts, such as listing open apps for the Blocklist picker.
impl<P: PlatformAdapter> PlatformAdapter for std::sync::Arc<P> {
    fn is_setup_practice(
        &self,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<bool>> + Send {
        (**self).is_setup_practice(field)
    }
    fn read(&self, field: &FieldId) -> impl Future<Output = PlatformResult<TextSnapshot>> + Send {
        (**self).read(field)
    }
    fn review_undo_per_step(&self, field: &FieldId) -> impl Future<Output = bool> + Send {
        (**self).review_undo_per_step(field)
    }
    fn rewrite_blank_lines(
        &self,
        field: &FieldId,
        text: &str,
        range: Range<usize>,
    ) -> impl Future<Output = PlatformResult<Vec<usize>>> + Send {
        (**self).rewrite_blank_lines(field, text, range)
    }
    fn written_selection(
        &self,
        field: &FieldId,
        expected: &TextSnapshot,
    ) -> impl Future<Output = PlatformResult<Option<Range<usize>>>> + Send {
        (**self).written_selection(field, expected)
    }
    fn spelling_context(
        &self,
        field: &FieldId,
    ) -> impl Future<Output = Option<(String, usize)>> + Send {
        (**self).spelling_context(field)
    }
    fn field_identity(
        &self,
        field: &FieldId,
    ) -> impl Future<Output = Option<FieldIdentity>> + Send {
        (**self).field_identity(field)
    }

    fn locate(
        &self,
        field: &FieldId,
        target: LocateTarget,
    ) -> impl Future<Output = PlatformResult<FieldGeometry>> + Send {
        (**self).locate(field, target)
    }
    fn locate_surface(
        &self,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<(FieldGeometry, Option<SurfacePlacement>)>> + Send
    {
        (**self).locate_surface(field)
    }
    fn notice_anchor(
        &self,
    ) -> impl Future<Output = PlatformResult<(ScreenRect, ScreenRect)>> + Send {
        (**self).notice_anchor()
    }
    fn replace(
        &self,
        request: GuardedReplace<'_>,
    ) -> impl Future<Output = PlatformResult<ReplaceOutcome>> + Send {
        (**self).replace(request)
    }
    fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        flow: crate::logline::Flow,
    ) -> impl Future<Output = Result<ReplaceOutcome, WriteFailure>> + Send {
        (**self).replace_for_flow(request, flow)
    }
    fn watch(&self) -> impl Future<Output = PlatformResult<EventStream<Invalidation>>> + Send {
        (**self).watch()
    }
    fn setup_steps(&self) -> impl Future<Output = PlatformResult<Vec<SetupStep>>> + Send {
        (**self).setup_steps()
    }
    fn check_setup(&self, id: &str) -> impl Future<Output = PlatformResult<SetupStatus>> + Send {
        (**self).check_setup(id)
    }
    fn fix_setup(&self, id: &str) -> impl Future<Output = Result<(), SetupError>> + Send {
        (**self).fix_setup(id)
    }
    fn reset_setup(&self, id: &str) -> impl Future<Output = Result<(), SetupError>> + Send {
        (**self).reset_setup(id)
    }
    fn hotkey_policy(&self) -> HotkeyPolicy {
        (**self).hotkey_policy()
    }
    fn bind_label(&self, trigger: Trigger) -> impl Future<Output = PlatformResult<String>> + Send {
        (**self).bind_label(trigger)
    }
    fn undo_label(&self) -> String {
        (**self).undo_label()
    }
    fn can_catch_keys(&self, field: &FieldId) -> impl Future<Output = PlatformResult<bool>> + Send {
        (**self).can_catch_keys(field)
    }
    fn catch_keys(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> impl Future<Output = PlatformResult<EventStream<CaughtKey>>> + Send {
        (**self).catch_keys(field, keys, deadline)
    }
    fn catch_keys_with_notice(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
        on_arm: impl FnOnce() + Send,
    ) -> impl Future<Output = PlatformResult<EventStream<CaughtKey>>> + Send {
        (**self).catch_keys_with_notice(field, keys, deadline, on_arm)
    }
    fn focused_app(&self) -> impl Future<Output = PlatformResult<Option<AppIdentity>>> + Send {
        (**self).focused_app()
    }
    fn text_access_app(&self) -> impl Future<Output = Option<TextAccessApp>> + Send {
        (**self).text_access_app()
    }
    fn focus(&self) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send {
        (**self).focus()
    }
    fn focus_for_app(
        &self,
        app: &AppIdentity,
    ) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send {
        (**self).focus_for_app(app)
    }
    fn focus_for_repeat(
        &self,
        app: &AppIdentity,
        previous: &FieldId,
    ) -> impl Future<Output = PlatformResult<Option<Focus>>> + Send {
        (**self).focus_for_repeat(app, previous)
    }
    fn verify_field(
        &self,
        app: &AppIdentity,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        (**self).verify_field(app, field)
    }
    fn refresh_fix_field(
        &self,
        app: &AppIdentity,
        field: &FieldId,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        (**self).refresh_fix_field(app, field)
    }
    fn open_apps(&self) -> impl Future<Output = PlatformResult<Vec<AppIdentity>>> + Send {
        (**self).open_apps()
    }
    fn keyring_status(&self) -> impl Future<Output = PlatformResult<KeyringStatus>> + Send {
        (**self).keyring_status()
    }
    fn store_secret(
        &self,
        store: SecretStore,
        id: &str,
        value: &str,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        (**self).store_secret(store, id, value)
    }
    fn read_secret(
        &self,
        store: SecretStore,
        id: &str,
    ) -> impl Future<Output = PlatformResult<Option<String>>> + Send {
        (**self).read_secret(store, id)
    }
    fn autostart_enabled(&self) -> impl Future<Output = PlatformResult<bool>> + Send {
        (**self).autostart_enabled()
    }
    fn set_autostart(&self, enabled: bool) -> impl Future<Output = PlatformResult<()>> + Send {
        (**self).set_autostart(enabled)
    }
    fn install_and_restart(
        &self,
        build: &VerifiedBuild,
    ) -> impl Future<Output = PlatformResult<()>> + Send {
        (**self).install_and_restart(build)
    }
}
