//! Cross-platform integration tests proving `gram-core` privacy invariants (Blocklist,
//! password fields, Secure Event Input, and Protected text) together with `MacAdapter`.

use std::{
    collections::HashMap,
    pin::pin,
    sync::{Arc, Mutex},
    time::Instant,
};

use futures::{FutureExt, channel::mpsc};
use gram_core::{
    Command, Config, Core, Correction, CorrectionPipeline, HotkeyPolicy, Invalidation, Notice,
    PlatformAdapter, SurfaceState, Trigger,
    platform::{
        AppIdentity, CaughtKey, EventStream, FieldGeometry, FieldId, FieldIdentity, Focus,
        GuardedReplace, KeyringStatus, LocateTarget, PlatformError, PlatformResult, ReplaceOutcome,
        ScreenRect, SecretStore, SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
    testing::{FakeClock, FakeCorrector},
};
use gram_macos::{
    adapter::{AttrResult, AxBackend, EditorKey, MacAdapter, RunningApp, Utf16Range},
    hotkey_policy,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    FocusedElement,
    ElementPid,
    Role,
    Subrole,
    Parent,
    Enabled,
    IsValueSettable,
    IsSelectedTextRangeSettable,
    IsSelectedTextSettable,
    ValueString,
    SelectedTextRange,
    SelectedText,
    StringForRange,
    SetSelectedTextRange,
    SetSelectedText,
    SetValueString,
    PostEditorKey,
}

#[derive(Clone)]
struct Node {
    pid: i32,
    role: &'static str,
    subrole: Option<&'static str>,
    parent: Option<u64>,
    enabled: bool,
    settable: bool,
    value: String,
    selection: Option<(isize, isize)>,
}

struct State {
    trusted: bool,
    secure_input: bool,
    frontmost: Option<RunningApp>,
    focused: Option<u64>,
    nodes: HashMap<u64, Node>,
    calls: Vec<Call>,
    pasteboard_touches: usize,
}

#[derive(Clone)]
struct RecordingBackend(Arc<Mutex<State>>);

impl RecordingBackend {
    fn new(app: RunningApp) -> Self {
        let pid = app.pid;
        let mut nodes = HashMap::new();
        nodes.insert(
            1,
            Node {
                pid,
                role: "AXApplication",
                subrole: None,
                parent: None,
                enabled: true,
                settable: false,
                value: String::new(),
                selection: None,
            },
        );
        nodes.insert(
            2,
            Node {
                pid,
                role: "AXWindow",
                subrole: Some("AXStandardWindow"),
                parent: Some(1),
                enabled: true,
                settable: false,
                value: String::new(),
                selection: None,
            },
        );
        Self(Arc::new(Mutex::new(State {
            trusted: true,
            secure_input: false,
            frontmost: Some(app),
            focused: None,
            nodes,
            calls: Vec::new(),
            pasteboard_touches: 0,
        })))
    }

    fn calls(&self) -> Vec<Call> {
        self.0.lock().unwrap().calls.clone()
    }

    fn content_reads(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::ValueString
                        | Call::SelectedTextRange
                        | Call::SelectedText
                        | Call::StringForRange
                )
            })
            .count()
    }

    fn writes(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::SetSelectedTextRange
                        | Call::SetSelectedText
                        | Call::SetValueString
                        | Call::PostEditorKey
                )
            })
            .count()
    }
}

impl AxBackend for RecordingBackend {
    type Element = u64;

    fn pasteboard(&self) -> PlatformResult<&dyn gram_macos::pasteboard::Pasteboard> {
        self.0.lock().unwrap().pasteboard_touches += 1;
        Err(PlatformError::Unsupported)
    }

    fn post_editor_key(&self, _: i32, _: &u64, _: EditorKey<'_>) -> PlatformResult<()> {
        self.0.lock().unwrap().calls.push(Call::PostEditorKey);
        Err(PlatformError::Unsupported)
    }

    fn is_trusted(&self) -> bool {
        self.0.lock().unwrap().trusted
    }

    fn is_secure_input_enabled(&self) -> bool {
        self.0.lock().unwrap().secure_input
    }

    fn frontmost_app(&self) -> Option<RunningApp> {
        self.0.lock().unwrap().frontmost.clone()
    }

    fn running_apps(&self) -> Vec<RunningApp> {
        self.0.lock().unwrap().frontmost.iter().cloned().collect()
    }

    fn focused_element(&self, _: i32) -> AttrResult<u64> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::FocusedElement);
        match s.focused {
            Some(id) => AttrResult::Value(id),
            None => AttrResult::Missing,
        }
    }

    fn element_pid(&self, element: &u64) -> AttrResult<i32> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::ElementPid);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.pid))
    }

    fn elements_equal(&self, a: &u64, b: &u64) -> bool {
        a == b
    }

    fn role(&self, element: &u64) -> AttrResult<String> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::Role);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.role.into()))
    }

    fn subrole(&self, element: &u64) -> AttrResult<String> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::Subrole);
        match s.nodes.get(element) {
            Some(n) => match n.subrole {
                Some(sr) => AttrResult::Value(sr.into()),
                None => AttrResult::Missing,
            },
            None => AttrResult::Error,
        }
    }

    fn parent(&self, element: &u64) -> AttrResult<u64> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::Parent);
        match s.nodes.get(element) {
            Some(n) => match n.parent {
                Some(p) => AttrResult::Value(p),
                None => AttrResult::Missing,
            },
            None => AttrResult::Error,
        }
    }

    fn enabled(&self, element: &u64) -> AttrResult<bool> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::Enabled);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.enabled))
    }

    fn is_value_settable(&self, element: &u64) -> AttrResult<bool> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::IsValueSettable);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.settable))
    }

    fn is_selected_text_range_settable(&self, element: &u64) -> AttrResult<bool> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::IsSelectedTextRangeSettable);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.settable))
    }

    fn is_selected_text_settable(&self, element: &u64) -> AttrResult<bool> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::IsSelectedTextSettable);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.settable))
    }

    fn value_string(&self, element: &u64) -> AttrResult<String> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::ValueString);
        s.nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.value.clone()))
    }

    fn selected_text_range(&self, element: &u64) -> AttrResult<Utf16Range> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::SelectedTextRange);
        match s.nodes.get(element) {
            Some(n) => match n.selection {
                Some((location, length)) => AttrResult::Value(Utf16Range { location, length }),
                None => AttrResult::Missing,
            },
            None => AttrResult::Error,
        }
    }

    fn selected_text(&self, _: &u64) -> AttrResult<String> {
        self.0.lock().unwrap().calls.push(Call::SelectedText);
        AttrResult::Missing
    }

    fn string_for_range(&self, _: &u64, _: Utf16Range) -> AttrResult<String> {
        self.0.lock().unwrap().calls.push(Call::StringForRange);
        AttrResult::Missing
    }

    fn set_selected_text_range(&self, element: &u64, range: Utf16Range) -> AttrResult<()> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::SetSelectedTextRange);
        match s.nodes.get_mut(element) {
            Some(n) => {
                n.selection = Some((range.location, range.length));
                AttrResult::Value(())
            }
            None => AttrResult::Error,
        }
    }

    fn set_selected_text(&self, element: &u64, text: &str) -> AttrResult<()> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::SetSelectedText);
        let Some(n) = s.nodes.get_mut(element) else {
            return AttrResult::Error;
        };
        let Some((loc, len)) = n.selection else {
            return AttrResult::Error;
        };
        let Ok(bytes) = gram_macos::offsets::cf_range_to_bytes(&n.value, loc, len) else {
            return AttrResult::Error;
        };
        n.value.replace_range(bytes, text);
        n.selection = Some((loc + gram_macos::offsets::utf16_len(text) as isize, 0));
        AttrResult::Value(())
    }

    fn set_value_string(&self, element: &u64, text: &str) -> AttrResult<()> {
        let mut s = self.0.lock().unwrap();
        s.calls.push(Call::SetValueString);
        match s.nodes.get_mut(element) {
            Some(n) => {
                n.value = text.to_owned();
                n.selection = Some((0, 0));
                AttrResult::Value(())
            }
            None => AttrResult::Error,
        }
    }
}

/// Test harness wrapping `MacAdapter<RecordingBackend>` as a full `PlatformAdapter` so
/// `gram-core::Core` exercises the exact focus -> guard -> read flow.
struct Harness {
    adapter: MacAdapter<RecordingBackend>,
}

impl PlatformAdapter for Harness {
    async fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        self.adapter.read(field)
    }

    async fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        self.adapter.field_identity(field)
    }

    async fn locate(&self, _: &FieldId, _: LocateTarget) -> PlatformResult<FieldGeometry> {
        let rect = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        Ok(FieldGeometry {
            bounds: Some(ScreenRect {
                x: 40.0,
                y: 40.0,
                width: 240.0,
                height: 30.0,
            }),
            visible_bounds: Some(ScreenRect {
                x: 40.0,
                y: 40.0,
                width: 240.0,
                height: 30.0,
            }),
            caret: None,
            window: rect,
            work_area: rect,
        })
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        let rect = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        Ok((rect, rect))
    }

    async fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        self.adapter.replace(request)
    }

    async fn watch(&self) -> PlatformResult<EventStream<Invalidation>> {
        Err(PlatformError::Unsupported)
    }

    async fn setup_steps(&self) -> PlatformResult<Vec<SetupStep>> {
        Err(PlatformError::Unsupported)
    }

    async fn check_setup(&self, _: &str) -> PlatformResult<SetupStatus> {
        Err(PlatformError::Unsupported)
    }

    async fn fix_setup(&self, _: &str) -> Result<(), SetupError> {
        Err(PlatformError::Unsupported.into())
    }

    async fn reset_setup(&self, _: &str) -> Result<(), SetupError> {
        Err(PlatformError::Unsupported.into())
    }

    fn hotkey_policy(&self) -> HotkeyPolicy {
        hotkey_policy()
    }

    async fn bind_label(&self, _: Trigger) -> PlatformResult<String> {
        Err(PlatformError::Unsupported)
    }

    fn undo_label(&self) -> String {
        "Cmd+Z".into()
    }

    async fn can_catch_keys(&self, _: &FieldId) -> PlatformResult<bool> {
        Ok(false)
    }

    async fn catch_keys(
        &self,
        _: &FieldId,
        _: &[CaughtKey],
        _: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        Err(PlatformError::Unsupported)
    }

    async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        self.adapter.focused_app()
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        self.adapter.focus()
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        self.adapter.open_apps()
    }

    async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
        Err(PlatformError::Unsupported)
    }

    async fn store_secret(&self, _: SecretStore, _: &str, _: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }

    async fn read_secret(&self, _: SecretStore, _: &str) -> PlatformResult<Option<String>> {
        Err(PlatformError::Unsupported)
    }

    async fn autostart_enabled(&self) -> PlatformResult<bool> {
        Err(PlatformError::Unsupported)
    }

    async fn set_autostart(&self, _: bool) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }

    async fn install_and_restart(&self, _: &VerifiedBuild) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }
}

fn run_fix(backend: RecordingBackend) -> Vec<SurfaceState> {
    run_fix_with_corrections(backend, [])
}

fn run_fix_with_corrections(
    backend: RecordingBackend,
    corrections: impl IntoIterator<Item = Correction>,
) -> Vec<SurfaceState> {
    let harness = Harness {
        adapter: MacAdapter::new(backend),
    };
    let corrector = CorrectionPipeline::spelling_only(FakeCorrector::new(corrections));
    let clock = FakeClock::default();
    let mut core = Core::new(harness, corrector, clock);
    let (commands, inbox) = mpsc::unbounded();
    let mut states = Vec::new();
    {
        let mut run = pin!(core.run(inbox, |state| states.push(state)));
        commands
            .unbounded_send(Command::ConfigChanged(Config::default()))
            .unwrap();
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
    }
    states
}

#[test]
fn blocklisted_macos_app_stops_before_any_accessibility_call() {
    let backend = RecordingBackend::new(RunningApp {
        pid: 700,
        bundle_id: Some("com.bitwarden.desktop".into()),
        localized_name: Some("Bitwarden".into()),
        executable_name: Some("Bitwarden".into()),
        regular: true,
    });
    {
        let mut s = backend.0.lock().unwrap();
        s.nodes.insert(
            3,
            Node {
                pid: 700,
                role: "AXTextField",
                subrole: None,
                parent: Some(2),
                enabled: true,
                settable: true,
                value: "vault-entry".into(),
                selection: None,
            },
        );
        s.focused = Some(3);
    }

    let states = run_fix(backend.clone());
    assert_eq!(backend.0.lock().unwrap().pasteboard_touches, 0);
    assert!(
        states.iter().any(|state| matches!(
            state,
            SurfaceState::Notice {
                notice: Notice::OffIn(name),
                ..
            } if name == "Bitwarden"
        )),
        "expected OffIn(Bitwarden), got {states:?}"
    );
    assert!(
        backend.calls().is_empty(),
        "Blocklisted app must trigger ZERO AX calls, saw {:?}",
        backend.calls()
    );
}

#[test]
fn secure_text_field_stops_at_core_password_guard_with_zero_content_reads() {
    let backend = RecordingBackend::new(RunningApp {
        pid: 800,
        bundle_id: Some("com.apple.TextEdit".into()),
        localized_name: Some("TextEdit".into()),
        executable_name: Some("TextEdit".into()),
        regular: true,
    });
    {
        let mut s = backend.0.lock().unwrap();
        s.nodes.insert(
            3,
            Node {
                pid: 800,
                role: "AXTextField",
                subrole: Some("AXSecureTextField"),
                parent: Some(2),
                enabled: true,
                settable: true,
                value: "hunter2".into(),
                selection: Some((0, 0)),
            },
        );
        s.focused = Some(3);
    }

    let states = run_fix(backend.clone());
    assert_eq!(backend.0.lock().unwrap().pasteboard_touches, 0);
    assert!(
        !states.iter().any(|s| matches!(
            s,
            SurfaceState::Applied { .. } | SurfaceState::Review { .. }
        )),
        "expected no fix surfaces for secure text field, got {states:?}"
    );
    assert_eq!(backend.content_reads(), 0);
    assert_eq!(backend.writes(), 0);
}

#[test]
fn secure_event_input_stops_at_core_password_guard_with_zero_ax_calls() {
    let backend = RecordingBackend::new(RunningApp {
        pid: 801,
        bundle_id: Some("com.apple.Terminal".into()),
        localized_name: Some("Terminal".into()),
        executable_name: Some("Terminal".into()),
        regular: true,
    });
    {
        let mut s = backend.0.lock().unwrap();
        s.secure_input = true;
        s.nodes.insert(
            3,
            Node {
                pid: 801,
                role: "AXTextArea",
                subrole: None,
                parent: Some(2),
                enabled: true,
                settable: true,
                value: "sudo secret".into(),
                selection: Some((0, 0)),
            },
        );
        s.focused = Some(3);
    }

    let states = run_fix(backend.clone());
    assert_eq!(backend.0.lock().unwrap().pasteboard_touches, 0);
    assert!(
        !states.iter().any(|s| matches!(
            s,
            SurfaceState::Applied { .. } | SurfaceState::Review { .. }
        )),
        "expected no fix surfaces for secure input, got {states:?}"
    );
    assert!(
        backend.calls().is_empty(),
        "Secure Event Input must make ZERO AX calls, saw {:?}",
        backend.calls()
    );
}

#[test]
fn web_editor_reads_utf16_selection_and_core_drops_protected_url_correction() {
    let backend = RecordingBackend::new(RunningApp {
        pid: 802,
        bundle_id: Some("com.google.Chrome".into()),
        localized_name: Some("Google Chrome".into()),
        executable_name: Some("Google Chrome".into()),
        regular: true,
    });
    let text = "😀 visit https://exmaple.com today";
    let url_start = text.find("https://").unwrap();
    let url_end = url_start + "https://exmaple.com".len();
    {
        let mut s = backend.0.lock().unwrap();
        let mut web_area = s.nodes[&2].clone();
        web_area.role = "AXWebArea";
        web_area.subrole = None;
        web_area.parent = Some(2);
        s.nodes.insert(4, web_area);
        s.nodes.insert(
            3,
            Node {
                pid: 802,
                role: "AXTextArea",
                subrole: None,
                parent: Some(4),
                enabled: true,
                settable: true,
                value: text.into(),
                selection: Some((0, 0)),
            },
        );
        s.focused = Some(3);
    }

    // Propose an edit inside the Protected URL; gram-core must drop it and report NothingToFix.
    let states = run_fix_with_corrections(
        backend.clone(),
        [Correction {
            range: url_start..url_end,
            replacement: "https://example.com".into(),
        }],
    );
    assert!(
        states.iter().any(|s| matches!(
            s,
            SurfaceState::Notice {
                notice: Notice::NothingToFix,
                ..
            }
        )),
        "Protected text URL edit should be dropped, got {states:?}"
    );
    assert_eq!(backend.content_reads(), 2); // AXValue + AXSelectedTextRange
    assert_eq!(backend.writes(), 0);
}
