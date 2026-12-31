use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

use futures::{
    StreamExt,
    channel::{
        mpsc::{self, UnboundedSender},
        oneshot,
    },
};

use crate::HotkeyPolicy;
use crate::platform::{
    AppIdentity, CaughtKey, EventStream, FieldGeometry, FieldId, FieldIdentity, FixContinuation,
    Focus, FocusedField, GuardedReplace, Invalidation, KeyringStatus, LocateTarget,
    PlatformAdapter, PlatformError, PlatformResult, ReplaceGuard, ReplaceOutcome, ScreenRect,
    SecretStore, SetupError, SetupStatus, SetupStep, TextAccessApp, TextSnapshot, Trigger,
    VerifiedBuild,
};

#[derive(Clone)]
pub struct FakeField {
    pub text: String,
    pub selection: Option<Range<usize>>,
    /// When present, simulate an editor that confirms a collapsed caret at the end after edits.
    pub caret: Option<usize>,
    pub geometry: Option<FieldGeometry>,
    /// Bounds for individual byte ranges. Keys are relative to the field start.
    pub range_geometry: HashMap<Range<usize>, FieldGeometry>,
    pub app: AppIdentity,
    pub is_password: bool,
    pub is_setup_practice: bool,
    pub can_catch_keys: bool,
    /// The editor refuses edits through a paragraph break or an embedded object.
    pub block_editor: bool,
    /// The most bytes `read` returns, as in Chromium (about 4000). A longer field gives
    /// its first bytes (never half a character) with `truncated` set.
    pub read_limit: Option<usize>,
    /// The field is focused, but the app has no accessibility tree until the user
    /// restarts it. `focus` reports [`PlatformError::NeedsRestart`].
    pub unreachable: bool,
    pub launcher_ready: Option<bool>,
    /// `read` fails with this. A real refusal, such as a sensitive context, stays
    /// [`PlatformError::AccessDenied`] and is not a restart.
    pub read_error: Option<PlatformError>,
}

impl FakeField {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            selection: None,
            caret: None,
            geometry: None,
            range_geometry: HashMap::new(),
            app: AppIdentity {
                id: "fake-editor".into(),
                name: "Fake Editor".into(),
            },
            is_password: false,
            is_setup_practice: false,
            can_catch_keys: true,
            block_editor: false,
            read_limit: None,
            unreachable: false,
            launcher_ready: None,
            read_error: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScriptedSetupStep {
    pub step: SetupStep,
    pub status: PlatformResult<SetupStatus>,
    pub fix: Result<SetupStatus, SetupError>,
    pub reset: Result<SetupStatus, SetupError>,
}

/// A clone shares the same environment, so tests can type or move focus while gram works.
#[derive(Clone, Default)]
pub struct FakePlatformAdapter {
    inner: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    field: Option<ActiveField>,
    next_id: u64,
    focus_count: usize,
    read_count: usize,
    replace_count: usize,
    next_locate: Option<oneshot::Receiver<()>>,
    next_focus_reply: Option<oneshot::Receiver<()>>,
    next_read: Option<oneshot::Receiver<()>>,
    next_can_catch_keys: Option<oneshot::Receiver<()>>,
    next_catch_keys: Option<oneshot::Receiver<()>>,
    next_catch_reply: Option<oneshot::Receiver<()>>,
    next_replace_reply: Option<oneshot::Receiver<()>>,
    next_replace_limit: Option<usize>,
    selection_during_restore: Option<Range<usize>>,
    next_replace_failure: Option<(usize, PlatformError)>,
    notice_anchor: Option<(ScreenRect, ScreenRect)>,
    focused_app_error: Option<PlatformError>,
    open_apps: Vec<AppIdentity>,
    open_apps_error: Option<PlatformError>,
    watchers: Vec<UnboundedSender<Invalidation>>,
    key_catch: Option<KeyCatch>,
    binds: HashMap<Trigger, String>,
    /// The undo key label; `None` falls back to the platform default "Ctrl+Z".
    undo_label: Option<String>,
    setup: Vec<ScriptedSetupStep>,
    keyring: bool,
    keyring_locked: bool,
    secret_read_error: Option<PlatformError>,
    on_secret_read: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Set only when a test knows the keyring has no password. `None` means gram cannot tell.
    keyring_no_password: Option<bool>,
    secrets: HashMap<(SecretStore, String), String>,
    autostart: bool,
    autostart_writes: u32,
    installed_update: Option<VerifiedBuild>,
    install_error: Option<PlatformError>,
    pending_replace: Option<oneshot::Receiver<()>>,
}

struct ActiveField {
    id: FieldId,
    fixture: FakeField,
    undo: Vec<(String, Option<Range<usize>>)>,
}

struct KeyCatch {
    keys: Vec<CaughtKey>,
    deadline: Option<Instant>,
    sender: UnboundedSender<CaughtKey>,
}

impl FakePlatformAdapter {
    pub fn new(field: FakeField) -> Self {
        let adapter = Self::default();
        adapter.set_focused_field(Some(field));
        adapter
    }

    /// Take focus away from the previous field and optionally focus a new one.
    pub fn set_focused_field(&self, fixture: Option<FakeField>) {
        let mut state = self.state();
        state.next_id += 1;
        state.field = fixture.map(|fixture| ActiveField {
            id: FieldId(state.next_id.to_string()),
            fixture,
            undo: Vec::new(),
        });
        state.key_catch = None;
        state.invalidate(Invalidation::Focus);
    }

    /// Drop the focused field without emitting `Invalidation::Focus`, as when a
    /// platform or accessibility tree drops a focus-change signal.
    pub fn lose_focus_without_event(&self) {
        let mut state = self.state();
        state.field = None;
        state.key_catch = None;
    }

    /// Set the read error on the currently focused field without changing focus.
    pub fn set_field_read_error(&self, error: Option<PlatformError>) {
        if let Some(field) = self.state().field.as_mut() {
            field.fixture.read_error = error;
        }
    }

    /// Report a focus change that leaves the same field focused, as an unrelated
    /// accessibility object can.
    pub fn signal_focus_change(&self) {
        self.state().invalidate(Invalidation::Focus);
    }

    pub fn field_text(&self) -> Option<String> {
        self.state()
            .field
            .as_ref()
            .map(|field| field.fixture.text.clone())
    }

    /// Count lookups that can discover a new field.
    pub fn focus_count(&self) -> usize {
        self.state().focus_count
    }

    /// Count all attempts to read field text, including failed attempts.
    pub fn read_count(&self) -> usize {
        self.state().read_count
    }

    /// Count all replace attempts, including those refused by the guard.
    pub fn replace_count(&self) -> usize {
        self.state().replace_count
    }

    /// How many times the launch-at-login setting was written.
    pub fn autostart_writes(&self) -> u32 {
        self.state().autostart_writes
    }

    /// Pause the next successful replace after the toolkit applied the edit.
    pub fn pause_next_replace_reply(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_replace_reply = Some(paused);
        resume
    }

    /// Apply only this many edits from the next guarded batch.
    pub fn limit_next_replace(&self, edits: usize) {
        self.state().next_replace_limit = Some(edits);
    }

    /// On the next replace, report `applied` edits and then one that was sent and not
    /// confirmed, with `error`.
    pub fn fail_next_replace_after(&self, applied: usize, error: PlatformError) {
        self.state().next_replace_failure = Some((applied, error));
    }

    /// Pause the next field read until the sender fires or is dropped.
    pub fn pause_next_read(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_read = Some(paused);
        resume
    }

    /// Delay delivery of the field that was focused when lookup started.
    pub fn pause_next_focus_reply(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_focus_reply = Some(paused);
        resume
    }

    /// Pause the next field bounds lookup until the sender fires or is dropped.
    pub fn pause_next_locate(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_locate = Some(paused);
        resume
    }

    /// Pause the next key-capability check until the sender fires or is dropped. The check
    /// answers for whatever field has focus when it resumes.
    pub fn pause_next_can_catch_keys(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_can_catch_keys = Some(paused);
        resume
    }

    /// Pause the next key capture until the sender fires or is dropped, as when the add-on
    /// answers slowly.
    pub fn pause_next_catch_keys(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_catch_keys = Some(paused);
        resume
    }

    /// Hold back the reply of the next key capture after it has started to intercept, so
    /// [`Self::press_key`] catches keys the caller cannot see yet.
    pub fn pause_next_catch_reply(&self) -> oneshot::Sender<()> {
        let (resume, paused) = oneshot::channel();
        self.state().next_catch_reply = Some(paused);
        resume
    }

    /// Move the focused field, as when its window is dragged.
    pub fn set_field_geometry(&self, geometry: FieldGeometry) {
        let mut state = self.state();
        let field = state.field.as_mut().expect("expected a focused test field");
        field.fixture.geometry = Some(geometry);
    }

    /// Make bounds lookups fail, as when the app closes the field.
    pub fn set_field_geometry_missing(&self) {
        let mut state = self.state();
        let field = state.field.as_mut().expect("expected a focused test field");
        field.fixture.geometry = None;
    }

    pub fn set_notice_anchor(&self, window: ScreenRect, work_area: ScreenRect) {
        self.state().notice_anchor = Some((window, work_area));
    }

    pub fn fail_focused_app(&self, error: PlatformError) {
        self.state().focused_app_error = Some(error);
    }

    /// The apps that have an open window, as the picker lists them.
    pub fn set_open_apps(&self, apps: impl IntoIterator<Item = AppIdentity>) {
        self.state().open_apps = apps.into_iter().collect();
    }

    pub fn fail_open_apps(&self, error: PlatformError) {
        self.state().open_apps_error = Some(error);
    }

    /// Simulate typing in the focused field.
    pub fn set_field_text(&self, text: impl Into<String>) {
        let mut state = self.state();
        let field = state.field.as_mut().expect("expected a focused test field");
        field.fixture.text = text.into();
        field.fixture.selection = None;
        field.undo.clear();
        state.invalidate(Invalidation::Text);
    }

    /// Simulate moving the selection without changing the text or the focused field.
    pub fn set_field_selection(&self, selection: Option<Range<usize>>) {
        let mut state = self.state();
        let field = state.field.as_mut().expect("expected a focused test field");
        field.fixture.selection = selection;
    }

    pub fn set_field_caret(&self, caret: usize) {
        let mut state = self.state();
        let field = state.field.as_mut().expect("expected a focused test field");
        field.fixture.caret = Some(caret);
        field.fixture.selection = None;
    }

    /// The writer selects text while the editor restores the caret after the next batch.
    pub fn select_during_restore(&self, selection: Range<usize>) {
        self.state().selection_during_restore = Some(selection);
    }

    pub fn field_selection(&self) -> Option<Range<usize>> {
        self.state().field.as_ref()?.fixture.selection.clone()
    }

    pub fn hold_next_replace(&self) -> oneshot::Sender<()> {
        let (release, pending) = oneshot::channel();
        self.state().pending_replace = Some(pending);
        release
    }

    /// Simulate one app undo of a write from gram.
    pub fn undo_last_replace(&self) {
        let mut state = self.state();
        if let Some(field) = &mut state.field
            && let Some((text, selection)) = field.undo.pop()
        {
            field.fixture.text = text;
            field.fixture.selection = selection;
            state.invalidate(Invalidation::Text);
        }
    }

    pub fn set_bind_label(&self, trigger: Trigger, label: impl Into<String>) {
        self.state().binds.insert(trigger, label.into());
    }

    /// Set the label [`PlatformAdapter::undo_label`] reports, e.g. "Cmd+Z" for macOS.
    pub fn set_undo_label(&self, label: impl Into<String>) {
        self.state().undo_label = Some(label.into());
    }

    /// Return whether gram caught this key.
    /// The keys and lease deadline of the active key catch, if any.
    pub fn key_lease(&self) -> Option<(Vec<CaughtKey>, Option<Instant>)> {
        self.state()
            .key_catch
            .as_ref()
            .filter(|catch| !catch.sender.is_closed())
            .map(|catch| (catch.keys.clone(), catch.deadline))
    }

    pub fn press_key(&self, key: CaughtKey) -> bool {
        self.state().key_catch.as_ref().is_some_and(|capture| {
            capture.keys.contains(&key) && capture.sender.unbounded_send(key).is_ok()
        })
    }

    /// Drop the active key capture without changing field focus, simulating an add-on
    /// exit or restart while a surface is open.
    pub fn drop_key_capture(&self) {
        self.state().key_catch = None;
    }

    /// Change whether keys can be caught in the focused field.
    pub fn set_can_catch_keys(&self, can_catch: bool) {
        if let Some(field) = self.state().field.as_mut() {
            field.fixture.can_catch_keys = can_catch;
        }
    }

    pub fn set_setup_steps(&self, steps: impl IntoIterator<Item = ScriptedSetupStep>) {
        self.state().setup = steps.into_iter().collect();
    }

    pub fn set_keyring_available(&self, available: bool) {
        self.state().keyring = available;
    }

    pub fn set_keyring_locked(&self, locked: bool) {
        self.state().keyring_locked = locked;
    }

    /// Make every key read fail with `error`, from the keyring and from the file.
    pub fn set_secret_read_error(&self, error: Option<PlatformError>) {
        self.state().secret_read_error = error;
    }

    /// Call `hook` as each key read starts, to change something while gram waits for it.
    pub fn on_secret_read(&self, hook: impl Fn() + Send + Sync + 'static) {
        self.state().on_secret_read = Some(Arc::new(hook));
    }

    /// `Some(true)` when the fake keyring has no password. `None` when that is not known.
    pub fn set_keyring_no_password(&self, no_password: Option<bool>) {
        self.state().keyring_no_password = no_password;
    }

    /// The value last stored for `id` in `store`, for a test to see where a key landed.
    pub fn stored_secret(&self, store: SecretStore, id: &str) -> Option<String> {
        self.state().secrets.get(&(store, id.to_owned())).cloned()
    }

    pub fn installed_update(&self) -> Option<VerifiedBuild> {
        self.state().installed_update.clone()
    }

    /// The next installs fail with `error` until it is cleared with `None`.
    pub fn fail_install(&self, error: Option<PlatformError>) {
        self.state().install_error = error;
    }

    fn apply_replace(
        &self,
        mut request: GuardedReplace<'_>,
    ) -> PlatformResult<(ReplaceOutcome, Option<oneshot::Receiver<()>>)> {
        let mut state = self.state();
        state.replace_count += 1;
        if let Some((applied, error)) = state.next_replace_failure.take() {
            return Ok((
                ReplaceOutcome::unconfirmed(applied, error),
                state.next_replace_reply.take(),
            ));
        }
        let requested = request.edits.len();
        let mut stopped = None;
        if let Some(limit) = state.next_replace_limit.take()
            && limit < requested
        {
            request.edits = &request.edits[..limit];
            stopped = Some(PlatformError::Changed);
        }
        let selection = state.selection_during_restore.take();
        let field = state
            .field
            .as_mut()
            .filter(|field| &field.id == request.field && !field.fixture.is_password)
            .ok_or(PlatformError::Changed)?;
        let expected = request.expected;
        let snapshot_end = expected
            .start
            .checked_add(expected.text.len())
            .ok_or(PlatformError::InvalidRange)?;
        let matches = if expected.truncated {
            field.fixture.text.get(expected.start..snapshot_end) == Some(&expected.text)
        } else {
            expected.start == 0 && field.fixture.text == expected.text
        };
        if !matches
            || request.guard == ReplaceGuard::Snapshot
                && (field.fixture.selection != expected.selection
                    || field.fixture.caret.is_some() && field.fixture.caret != expected.caret)
        {
            return Err(PlatformError::Changed);
        }
        let replaced = request.updated_text()?;
        if field.fixture.block_editor
            && request
                .edits
                .iter()
                .any(|edit| expected.text[edit.range.clone()].contains(['\n', '\u{fffc}']))
        {
            return Err(PlatformError::Unsupported);
        }
        field
            .undo
            .push((field.fixture.text.clone(), field.fixture.selection.take()));
        field
            .fixture
            .text
            .replace_range(expected.start..snapshot_end, &replaced);
        let continuation = if selection.is_some() {
            FixContinuation::Interrupted
        } else if field.fixture.caret.is_some() {
            let caret = field.fixture.text.len();
            field.fixture.caret = Some(caret);
            FixContinuation::Caret(caret)
        } else {
            FixContinuation::TextOnly
        };
        field.fixture.selection = selection;
        state.invalidate(Invalidation::Text);
        Ok((
            ReplaceOutcome {
                applied: request.edits.len(),
                error: stopped,
                unconfirmed: false,
                reason: None,
                normalized: None,
                continuation,
            },
            state.next_replace_reply.take(),
        ))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap()
    }
}

impl State {
    fn field(&self, id: &FieldId) -> PlatformResult<&FakeField> {
        let field = self
            .field
            .as_ref()
            .filter(|field| &field.id == id)
            .ok_or(PlatformError::NoField)?;
        Ok(&field.fixture)
    }

    fn invalidate(&mut self, event: Invalidation) {
        self.watchers
            .retain(|sender| sender.unbounded_send(event).is_ok());
    }

    fn setup_step(&mut self, id: &str) -> PlatformResult<&mut ScriptedSetupStep> {
        self.setup
            .iter_mut()
            .find(|script| script.step.id == id)
            .ok_or(PlatformError::Unsupported)
    }

    fn check_store(&self, store: SecretStore) -> PlatformResult<()> {
        if store == SecretStore::Keyring {
            if !self.keyring {
                return Err(PlatformError::KeyringUnavailable);
            }
            if self.keyring_locked {
                return Err(PlatformError::KeyringLocked);
            }
        }
        Ok(())
    }
}

/// The fake desktop's shortcut rules. It reserves nothing.
pub const FAKE_HOTKEYS: HotkeyPolicy = HotkeyPolicy {
    backend: "fake",
    default_chords: ["Super+.", "Super+Shift+.", "Super+Alt+."],
    previous_default_chords: None,
    reserved: |_| None,
};

impl FakePlatformAdapter {
    async fn read_window(
        &self,
        field: &FieldId,
        written: Option<&TextSnapshot>,
    ) -> PlatformResult<TextSnapshot> {
        let paused = self.state().next_read.take();
        if let Some(paused) = paused {
            self.state().field(field)?;
            let _ = paused.await;
            // Native reads report a field switch during validation as Changed.
            if self.state().field(field).is_err() {
                return Err(PlatformError::Changed);
            }
        }
        let mut state = self.state();
        state.read_count += 1;
        let field = state.field(field)?;
        if let Some(error) = field.read_error {
            return Err(error);
        }
        if field.unreachable {
            return Err(PlatformError::NeedsRestart);
        }
        if field.is_password {
            return Err(PlatformError::AccessDenied);
        }
        let mut start = 0;
        let mut end = field.text.len();
        if let Some(expected) = written.filter(|expected| expected.truncated) {
            start = expected.start;
            end = start
                .checked_add(expected.text.len())
                .ok_or(PlatformError::InvalidRange)?;
        } else if written.is_none()
            && let Some(limit) = field.read_limit.filter(|limit| *limit < end)
        {
            end = (0..=limit)
                .rev()
                .find(|index| field.text.is_char_boundary(*index))
                .unwrap_or(0);
        }
        let selection = field.selection.clone().and_then(|range| {
            let clipped =
                range.start.clamp(start, end) - start..range.end.clamp(start, end) - start;
            (clipped.start < clipped.end).then_some(clipped)
        });
        Ok(TextSnapshot {
            text: field
                .text
                .get(start..end)
                .ok_or(PlatformError::Changed)?
                .to_owned(),
            start,
            selection,
            caret: field.caret,
            truncated: start > 0 || end < field.text.len(),
        })
    }
}

impl PlatformAdapter for FakePlatformAdapter {
    async fn is_setup_practice(&self, field: &FieldId) -> PlatformResult<bool> {
        Ok(self.state().field(field)?.is_setup_practice)
    }

    async fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        self.read_window(field, None).await
    }

    async fn written_selection(
        &self,
        field: &FieldId,
        expected: &TextSnapshot,
    ) -> PlatformResult<Option<Range<usize>>> {
        self.read_window(field, Some(expected))
            .await?
            .selection_if_unchanged(expected)
    }

    async fn spelling_context(&self, field: &FieldId) -> Option<(String, usize)> {
        let snapshot = self.read(field).await.ok()?;
        let caret = snapshot.text.len();
        (!snapshot.truncated && snapshot.selection.is_none()).then_some((snapshot.text, caret))
    }

    async fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        Some(FieldIdentity {
            app: self.state().field(field).ok()?.app.clone(),
            toolkit: Some("fake-toolkit".into()),
        })
    }

    async fn locate(&self, field: &FieldId, target: LocateTarget) -> PlatformResult<FieldGeometry> {
        let paused = self.state().next_locate.take();
        if let Some(paused) = paused {
            let _ = paused.await;
        }
        let state = self.state();
        let fixture = state.field(field)?;
        match target {
            LocateTarget::Field => fixture.geometry,
            LocateTarget::Range(range) => fixture.range_geometry.get(&range).copied(),
        }
        .ok_or(PlatformError::Unsupported)
    }

    async fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        // GRAM-30: a held write is awaited here, in the command loop, before the
        // toolkit is asked to change the field.
        let pending = self.state().pending_replace.take();
        if let Some(pending) = pending {
            pending.await.map_err(|_| PlatformError::Unavailable)?;
        }
        let (outcome, paused) = self.apply_replace(request)?;
        // A started write finishes, including the toolkit's confirmation, before
        // the command loop accepts another command.
        if let Some(paused) = paused {
            let _ = paused.await;
        }
        Ok(outcome)
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        self.state().notice_anchor.ok_or(PlatformError::Unavailable)
    }

    async fn watch(&self) -> PlatformResult<EventStream<Invalidation>> {
        let (sender, receiver) = mpsc::unbounded();
        let mut state = self.state();
        state.watchers.retain(|sender| !sender.is_closed());
        state.watchers.push(sender);
        Ok(receiver.boxed())
    }
    async fn setup_steps(&self) -> PlatformResult<Vec<SetupStep>> {
        Ok(self
            .state()
            .setup
            .iter()
            .map(|script| script.step.clone())
            .collect())
    }

    async fn check_setup(&self, id: &str) -> PlatformResult<SetupStatus> {
        self.state().setup_step(id)?.status.clone()
    }

    async fn fix_setup(&self, id: &str) -> Result<(), SetupError> {
        let mut state = self.state();
        let script = state.setup_step(id).map_err(SetupError::from)?;
        script.status = Ok(script.fix.clone()?);
        Ok(())
    }

    async fn reset_setup(&self, id: &str) -> Result<(), SetupError> {
        let mut state = self.state();
        let script = state.setup_step(id).map_err(SetupError::from)?;
        script.status = Ok(script.reset.clone()?);
        Ok(())
    }

    fn hotkey_policy(&self) -> HotkeyPolicy {
        FAKE_HOTKEYS
    }

    async fn bind_label(&self, trigger: Trigger) -> PlatformResult<String> {
        self.state()
            .binds
            .get(&trigger)
            .cloned()
            .ok_or(PlatformError::Unavailable)
    }

    async fn review_undo_per_step(&self, field: &FieldId) -> bool {
        self.state()
            .field(field)
            .is_ok_and(|fixture| fixture.block_editor)
    }

    fn undo_label(&self) -> String {
        self.state()
            .undo_label
            .clone()
            .unwrap_or_else(|| "Ctrl+Z".to_owned())
    }

    async fn can_catch_keys(&self, field: &FieldId) -> PlatformResult<bool> {
        let paused = self.state().next_can_catch_keys.take();
        if let Some(paused) = paused {
            let _ = paused.await;
        }
        Ok(self.state().field(field)?.can_catch_keys)
    }

    async fn catch_keys(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        self.catch_keys_with_notice(field, keys, deadline, || {})
            .await
    }

    async fn catch_keys_with_notice(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
        on_arm: impl FnOnce() + Send,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        let paused = self.state().next_catch_keys.take();
        if let Some(paused) = paused {
            let _ = paused.await;
        }
        on_arm();
        let (receiver, reply) = {
            let mut state = self.state();
            if !state.field(field)?.can_catch_keys {
                return Err(PlatformError::Unsupported);
            }
            let (sender, receiver) = mpsc::unbounded();
            state.key_catch = Some(KeyCatch {
                keys: keys.to_vec(),
                deadline,
                sender,
            });
            (receiver, state.next_catch_reply.take())
        };
        if let Some(reply) = reply {
            let _ = reply.await;
        }
        Ok(receiver.boxed())
    }

    async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        let state = self.state();
        if let Some(error) = state.focused_app_error {
            return Err(error);
        }
        Ok(state.field.as_ref().map(|field| field.fixture.app.clone()))
    }

    async fn text_access_app(&self) -> Option<TextAccessApp> {
        let state = self.state();
        let field = &state.field.as_ref()?.fixture;
        Some(TextAccessApp {
            app: field.app.clone(),
            launcher_ready: field.launcher_ready?,
        })
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        let (focus, paused) = {
            let mut state = self.state();
            state.focus_count += 1;
            let Some(field) = state.field.as_ref() else {
                return Ok(None);
            };
            if field.fixture.unreachable {
                return Err(PlatformError::NeedsRestart);
            }
            let focus = Focus {
                app: field.fixture.app.clone(),
                field: Some(FocusedField {
                    id: field.id.clone(),
                    is_password: field.fixture.is_password,
                }),
            };
            (focus, state.next_focus_reply.take())
        };
        if let Some(paused) = paused {
            let _ = paused.await;
        }
        Ok(Some(focus))
    }

    async fn refresh_fix_field(&self, app: &AppIdentity, field: &FieldId) -> PlatformResult<()> {
        let state = self.state();
        let current = state.field(field).map_err(|_| PlatformError::Changed)?;
        if current.app != *app || current.is_password {
            return Err(PlatformError::Changed);
        }
        Ok(())
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        let state = self.state();
        if let Some(error) = state.open_apps_error {
            return Err(error);
        }
        Ok(state.open_apps.clone())
    }

    async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
        let state = self.state();
        Ok(KeyringStatus {
            available: state.keyring,
            no_password: state.keyring.then_some(state.keyring_no_password).flatten(),
        })
    }

    async fn store_secret(&self, store: SecretStore, id: &str, value: &str) -> PlatformResult<()> {
        let mut state = self.state();
        state.check_store(store)?;
        state
            .secrets
            .insert((store, id.to_owned()), value.to_owned());
        Ok(())
    }

    async fn read_secret(&self, store: SecretStore, id: &str) -> PlatformResult<Option<String>> {
        let hook = self.state().on_secret_read.clone();
        if let Some(hook) = hook {
            hook();
        }
        let state = self.state();
        if let Some(error) = state.secret_read_error {
            return Err(error);
        }
        state.check_store(store)?;
        Ok(state.secrets.get(&(store, id.to_owned())).cloned())
    }

    async fn autostart_enabled(&self) -> PlatformResult<bool> {
        Ok(self.state().autostart)
    }

    async fn set_autostart(&self, enabled: bool) -> PlatformResult<()> {
        let mut state = self.state();
        state.autostart = enabled;
        state.autostart_writes += 1;
        Ok(())
    }

    async fn install_and_restart(&self, build: &VerifiedBuild) -> PlatformResult<()> {
        let mut state = self.state();
        if let Some(error) = state.install_error {
            return Err(error);
        }
        state.installed_update = Some(build.clone());
        Ok(())
    }
}
