//! Cross-platform end-to-end integration tests driving `gram-core::Core` over
//! `MacAdapter`: Apply-and-undo, partial apply, changed-text refusal, undo refusal,
//! undo partial/unverified notices, Review step-by-step, and `AXValue` fallback.

#[path = "fixture/review.rs"]
mod review;

use std::{
    collections::HashMap,
    ops::Range,
    pin::pin,
    sync::{Arc, Mutex},
    time::Instant,
};

use futures::{FutureExt, StreamExt, channel::mpsc, stream};
use gram_core::{
    Command, Config, Core, Correction, CorrectionPipeline, HotkeyPolicy, Invalidation, Notice,
    PlatformAdapter, RewriteAction, RewriteStream, Rewriter, SurfaceState, Tone, Trigger,
    platform::{
        AppIdentity, CaughtKey, EventStream, FieldGeometry, FieldId, FieldIdentity, Focus,
        GuardedReplace, KeyringStatus, LINE_BREAKS, LocateTarget, PlatformError, PlatformResult,
        ReplaceOutcome, ScreenRect, SecretStore, SetupError, SetupStatus, SetupStep, TextSnapshot,
        VerifiedBuild,
    },
    testing::{FakeClock, FakeCorrector},
};
use gram_macos::{
    adapter::{AttrResult, AxBackend, EditorKey, MacAdapter, RunningApp, Utf16Range},
    geometry::{AppKitScreen, Displays, Measured},
    hotkey_policy, offsets,
    pasteboard::{Item, Pasteboard},
};
use unicode_segmentation::UnicodeSegmentation;

type Hook = Box<dyn FnOnce(&mut State) + Send>;

struct Node {
    pid: i32,
    role: &'static str,
    parent: Option<u64>,
    value: String,
    selection: Option<(isize, isize)>,
    selected_text_settable: bool,
}

struct State {
    frontmost: RunningApp,
    focused: Option<u64>,
    nodes: HashMap<u64, Node>,
    editor: Option<Measured>,
    previous: AttrResult<ScreenRect>,
    report_bounds: bool,
    block_gap: bool,
    selected_text_calls: usize,
    fail_selected_text_at: Option<(usize, AttrResult<()>, bool)>,
    on_after_set_range: Option<(usize, Hook)>,
    set_range_calls: usize,
    on_after_value_read: Option<(usize, Hook)>,
    value_reads: usize,
    key_tx: Option<mpsc::UnboundedSender<CaughtKey>>,
    keys: Vec<CaughtKey>,
    undo_only: bool,
    posted: Vec<String>,
    owner: isize,
    board: Vec<Item>,
    pastes: usize,
    after_key: Option<(usize, Hook)>,
}

#[derive(Clone)]
struct HarnessBackend(Arc<Mutex<State>>);

impl HarnessBackend {
    fn new(role: &'static str, text: &str, selection: Option<(isize, isize)>) -> Self {
        let app = RunningApp {
            pid: 500,
            bundle_id: Some("com.apple.TextEdit".into()),
            localized_name: Some("TextEdit".into()),
            executable_name: Some("TextEdit".into()),
            regular: true,
        };
        let mut nodes = HashMap::new();
        nodes.insert(
            1,
            Node {
                pid: 500,
                role: "AXApplication",
                parent: None,
                value: String::new(),
                selection: None,
                selected_text_settable: false,
            },
        );
        nodes.insert(
            2,
            Node {
                pid: 500,
                role: "AXWindow",
                parent: Some(1),
                value: String::new(),
                selection: None,
                selected_text_settable: false,
            },
        );
        nodes.insert(
            3,
            Node {
                pid: 500,
                role,
                parent: Some(2),
                value: text.to_owned(),
                selection,
                selected_text_settable: true,
            },
        );
        Self(Arc::new(Mutex::new(State {
            frontmost: app,
            focused: Some(3),
            nodes,
            editor: None,
            previous: AttrResult::Missing,
            report_bounds: false,
            block_gap: false,
            selected_text_calls: 0,
            fail_selected_text_at: None,
            on_after_set_range: None,
            set_range_calls: 0,
            on_after_value_read: None,
            value_reads: 0,
            key_tx: None,
            keys: vec![],
            undo_only: false,
            posted: Vec::new(),
            owner: 0,
            board: Vec::new(),
            pastes: 0,
            after_key: None,
        })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn text(&self) -> String {
        self.state().nodes.get(&3).unwrap().value.clone()
    }

    fn send_key(&self, key: CaughtKey) {
        assert!(self.state().keys.contains(&key));
        let tx = self.state().key_tx.clone().expect("catch_keys not armed");
        tx.unbounded_send(key).unwrap();
    }
}

impl Pasteboard for HarnessBackend {
    fn change_count(&self) -> isize {
        self.state().owner
    }
    fn items(&self) -> PlatformResult<Vec<Item>> {
        Ok(self.state().board.clone())
    }
    fn clear(&self) -> isize {
        let mut state = self.state();
        state.owner += 1;
        state.board.clear();
        state.owner
    }
    fn write(&self, owner: isize, items: &[Item]) -> PlatformResult<()> {
        let mut state = self.state();
        assert_eq!(owner, state.owner);
        state.board = items.to_vec();
        Ok(())
    }
}

impl AxBackend for HarnessBackend {
    type Element = u64;

    fn is_trusted(&self) -> bool {
        true
    }

    fn is_secure_input_enabled(&self) -> bool {
        false
    }

    fn frontmost_app(&self) -> Option<RunningApp> {
        Some(self.state().frontmost.clone())
    }

    fn running_apps(&self) -> Vec<RunningApp> {
        vec![self.state().frontmost.clone()]
    }

    fn focused_element(&self, _: i32) -> AttrResult<u64> {
        match self.state().focused {
            Some(id) => AttrResult::Value(id),
            None => AttrResult::Missing,
        }
    }

    fn element_pid(&self, element: &u64) -> AttrResult<i32> {
        self.state()
            .nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.pid))
    }

    fn elements_equal(&self, a: &u64, b: &u64) -> bool {
        a == b
    }

    fn role(&self, element: &u64) -> AttrResult<String> {
        self.state()
            .nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.role.into()))
    }

    fn subrole(&self, _: &u64) -> AttrResult<String> {
        AttrResult::Missing
    }

    fn parent(&self, element: &u64) -> AttrResult<u64> {
        match self.state().nodes.get(element) {
            Some(n) => match n.parent {
                Some(p) => AttrResult::Value(p),
                None => AttrResult::Missing,
            },
            None => AttrResult::Error,
        }
    }

    fn enabled(&self, _: &u64) -> AttrResult<bool> {
        AttrResult::Value(true)
    }

    fn is_value_settable(&self, element: &u64) -> AttrResult<bool> {
        self.state()
            .nodes
            .get(element)
            .map_or(AttrResult::Error, |n| {
                AttrResult::Value(n.role == "AXTextField" || n.role == "AXTextArea")
            })
    }

    fn is_selected_text_range_settable(&self, element: &u64) -> AttrResult<bool> {
        self.is_value_settable(element)
    }

    fn is_selected_text_settable(&self, element: &u64) -> AttrResult<bool> {
        self.state()
            .nodes
            .get(element)
            .map_or(AttrResult::Error, |n| {
                AttrResult::Value(n.selected_text_settable)
            })
    }

    fn value_string(&self, element: &u64) -> AttrResult<String> {
        let mut s = self.state();
        let idx = s.value_reads;
        s.value_reads += 1;
        let res = s
            .nodes
            .get(element)
            .map_or(AttrResult::Error, |n| AttrResult::Value(n.value.clone()));
        if let Some((target_idx, _)) = &s.on_after_value_read
            && *target_idx == idx
        {
            let (_, hook) = s.on_after_value_read.take().unwrap();
            hook(&mut s);
        }
        res
    }

    fn selected_text_range(&self, element: &u64) -> AttrResult<Utf16Range> {
        match self.state().nodes.get(element) {
            Some(n) => match n.selection {
                Some((location, length)) => AttrResult::Value(Utf16Range { location, length }),
                None => AttrResult::Missing,
            },
            None => AttrResult::Error,
        }
    }

    fn selected_text(&self, element: &u64) -> AttrResult<String> {
        let state = self.state();
        let node = &state.nodes[element];
        let Some((loc, len)) = node.selection else {
            return AttrResult::Missing;
        };
        let bytes = offsets::cf_range_to_bytes(&node.value, loc, len).unwrap();
        AttrResult::Value(node.value[bytes].into())
    }

    fn string_for_range(&self, element: &u64, range: Utf16Range) -> AttrResult<String> {
        let state = self.state();
        let value = &state.nodes[element].value;
        let bytes = offsets::cf_range_to_bytes(value, range.location, range.length).unwrap();
        AttrResult::Value(value[bytes].into())
    }

    fn frame(&self, element: &u64) -> AttrResult<ScreenRect> {
        let Some(editor) = self.state().editor else {
            return AttrResult::Missing;
        };
        match element {
            2 => AttrResult::Value(editor.window),
            3 => editor.bounds.map_or(AttrResult::Missing, AttrResult::Value),
            _ => AttrResult::Missing,
        }
    }

    fn window(&self, _: &u64) -> AttrResult<u64> {
        AttrResult::Value(2)
    }

    fn displays(&self) -> Option<Displays> {
        Displays::from_appkit(
            &[AppKitScreen {
                frame: [0., 0., 1440., 900.],
                visible_frame: [0., 60., 1440., 810.],
            }],
            Some(0),
        )
    }

    fn bounds_for_range(&self, element: &u64, range: Utf16Range) -> AttrResult<ScreenRect> {
        let state = self.state();
        if let Some(editor) = state.editor {
            let Some((start, len)) = state.nodes[element].selection else {
                return AttrResult::Missing;
            };
            let at = start + len;
            return match (range.location, range.length) {
                (pos, 0) if pos == at => {
                    editor.caret.map_or(AttrResult::Missing, AttrResult::Value)
                }
                (pos, 1) if pos + 1 == at => state.previous.clone(),
                _ => AttrResult::Missing,
            };
        }
        if !state.report_bounds {
            return AttrResult::Missing;
        }
        let text = &state.nodes[element].value;
        let byte = offsets::utf16_to_byte(text, range.location as usize).unwrap();
        let lines = text[..byte].matches(LINE_BREAKS).count();
        let gap = usize::from(state.block_gap && lines > 0);
        AttrResult::Value(ScreenRect {
            x: 0.,
            y: (lines + gap) as f64 * 20.,
            width: 10.,
            height: 20.,
        })
    }

    fn pasteboard(&self) -> PlatformResult<&dyn Pasteboard> {
        Ok(self)
    }

    fn post_editor_key(&self, _: i32, element: &u64, key: EditorKey<'_>) -> PlatformResult<()> {
        let text = match key {
            EditorKey::Text(units) => String::from_utf16(units).unwrap(),
            EditorKey::Paste(owner) => {
                let mut state = self.state();
                assert_eq!(owner, state.owner);
                state.pastes += 1;
                String::from_utf8(state.board[0][0].1.clone()).unwrap()
            }
            EditorKey::Backspace => String::new(),
            EditorKey::ShiftRight => {
                let mut state = self.state();
                let node = state.nodes.get_mut(element).unwrap();
                let (loc, len) = node.selection.unwrap();
                let end = offsets::utf16_to_byte(&node.value, (loc + len) as usize).unwrap();
                let next = node.value[end..].graphemes(true).next().unwrap();
                node.selection = Some((loc, len + offsets::utf16_len(next) as isize));
                return Ok(());
            }
            EditorKey::ShiftLeft | EditorKey::ShiftOptionUp => {
                let mut state = self.state();
                let node = state.nodes.get_mut(element).unwrap();
                let (loc, len) = node.selection.unwrap();
                let byte = offsets::utf16_to_byte(&node.value, loc as usize).unwrap();
                let before = &node.value[..byte];
                let units = if key == EditorKey::ShiftLeft {
                    offsets::utf16_len(before.graphemes(true).next_back().unwrap())
                } else {
                    offsets::utf16_len(before.rsplit(LINE_BREAKS).next().unwrap())
                } as isize;
                node.selection = Some((loc - units, len + units));
                return Ok(());
            }
        };
        // The editor stores a blank paragraph as a single AXValue break.
        let mut stored = text.clone();
        if self.state().block_gap {
            self.state().block_gap = text.contains("\n\n");
            stored = text.replacen("\n\n", "\n", 1);
        }
        assert_eq!(
            self.set_selected_text(element, &stored),
            AttrResult::Value(())
        );
        let mut state = self.state();
        state.posted.push(text);
        if state
            .after_key
            .as_ref()
            .is_some_and(|(key, _)| *key == state.posted.len())
        {
            let (_, hook) = state.after_key.take().unwrap();
            hook(&mut state);
        }
        Ok(())
    }

    fn set_selected_text_range(&self, element: &u64, range: Utf16Range) -> AttrResult<()> {
        let mut s = self.state();
        let idx = s.set_range_calls;
        s.set_range_calls += 1;
        if let Some(n) = s.nodes.get_mut(element) {
            n.selection = Some((range.location, range.length));
        } else {
            return AttrResult::Error;
        }
        if let Some((target_idx, _)) = &s.on_after_set_range
            && *target_idx == idx
        {
            let (_, hook) = s.on_after_set_range.take().unwrap();
            hook(&mut s);
        }
        AttrResult::Value(())
    }

    fn set_selected_text(&self, element: &u64, text: &str) -> AttrResult<()> {
        let mut s = self.state();
        let idx = s.selected_text_calls;
        s.selected_text_calls += 1;
        let mut ret = AttrResult::Value(());
        let mut mutate = true;
        if let Some((fail_idx, ref res, mutate_anyway)) = s.fail_selected_text_at
            && fail_idx == idx
        {
            ret = res.clone();
            mutate = mutate_anyway;
        }
        if mutate {
            let Some(n) = s.nodes.get_mut(element) else {
                return AttrResult::Error;
            };
            let Some((loc, len)) = n.selection else {
                return AttrResult::Error;
            };
            let Ok(bytes) = offsets::cf_range_to_bytes(&n.value, loc, len) else {
                return AttrResult::Error;
            };
            n.value.replace_range(bytes, text);
            n.selection = Some((loc + offsets::utf16_len(text) as isize, 0));
        }
        ret
    }

    fn set_value_string(&self, element: &u64, text: &str) -> AttrResult<()> {
        let mut s = self.state();
        if let Some(n) = s.nodes.get_mut(element) {
            n.value = text.to_owned();
            n.selection = Some((0, 0));
            AttrResult::Value(())
        } else {
            AttrResult::Error
        }
    }
}

struct CoreHarness {
    adapter: MacAdapter<HarnessBackend>,
    backend: HarnessBackend,
}

impl PlatformAdapter for CoreHarness {
    async fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        self.adapter.read(field)
    }

    async fn rewrite_blank_lines(
        &self,
        field: &FieldId,
        text: &str,
        range: Range<usize>,
    ) -> PlatformResult<Vec<usize>> {
        self.adapter.rewrite_blank_lines(field, text, range)
    }

    async fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        self.adapter.field_identity(field)
    }

    async fn locate(&self, field: &FieldId, target: LocateTarget) -> PlatformResult<FieldGeometry> {
        if self.backend.state().editor.is_some() {
            return self.adapter.locate(field, target);
        }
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

    async fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        flow: gram_core::logline::Flow,
    ) -> Result<ReplaceOutcome, gram_core::platform::WriteFailure> {
        self.adapter.replace_for_flow(request, flow)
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
        Ok(!self.backend.state().undo_only)
    }

    async fn catch_keys(
        &self,
        _: &FieldId,
        keys: &[CaughtKey],
        _: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        let mut state = self.backend.state();
        if state.undo_only
            && !matches!(
                keys,
                [CaughtKey::Undo] | [CaughtKey::Undo, CaughtKey::Escape]
            )
        {
            return Err(PlatformError::Unsupported);
        }
        let (tx, rx) = mpsc::unbounded();
        state.keys = keys.to_vec();
        state.key_tx = Some(tx);
        Ok(rx.boxed())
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

fn word(text: &str, needle: &str) -> Range<usize> {
    let start = text.find(needle).unwrap();
    start..start + needle.len()
}

#[test]
fn core_rewrite_button_replaces_the_mac_selection_and_arms_only_post_edit_undo() {
    let backend = HarnessBackend::new("AXTextArea", "😀 truly really long!", Some((9, 11)));
    check_rewrite_undo(
        backend,
        "really long",
        "short",
        Some("😀 truly short!"),
        false,
    );
}

#[test]
fn core_web_rewrite_captures_one_undo_for_the_entire_passage_and_refuses_changed_text() {
    let original = "Paragraph 1\n\nParagraph 2";
    for changed in [false, true] {
        check_rewrite_undo(slack(original), original, "short", Some("short"), changed);
    }
}

fn slack(original: &str) -> HarnessBackend {
    let backend = HarnessBackend::new(
        "AXTextArea",
        original,
        Some((0, offsets::utf16_len(original) as isize)),
    );
    {
        let mut state = backend.state();
        state.frontmost.bundle_id = Some("com.tinyspeck.slackmacgap".into());
        state.nodes.get_mut(&2).unwrap().role = "AXWebArea";
        state.nodes.get_mut(&3).unwrap().selected_text_settable = false;
    }
    backend
}

fn slack_smart_quote(original: &'static str, answer: &'static str) {
    let backend = slack(original);
    backend.state().after_key = Some((
        1,
        Box::new(|s| {
            // The first AXValue read sees straight quotes. Slack curls them a frame later.
            s.on_after_value_read = Some((
                s.value_reads,
                Box::new(|s| {
                    std::thread::sleep(std::time::Duration::from_millis(17));
                    let node = s.nodes.get_mut(&3).unwrap();
                    node.value = node.value.replace('\'', "’");
                }),
            ));
        }),
    ));
    check_rewrite_undo(
        backend.clone(),
        original,
        answer,
        Some(&answer.replace('\'', "’")),
        false,
    );
    assert_eq!(backend.state().posted, [answer, original]);
    assert_eq!(backend.state().pastes, 2);
    assert!(backend.state().board.is_empty());
}

#[test]
fn short_rewrite_and_undo_both_paste_and_confirm_a_delayed_apostrophe() {
    slack_smart_quote("Original draft", "y are staying. I'");
}

#[test]
fn slack_formal_pastes_once_and_undo_restores_both_paragraphs() {
    let answer = "The team will have more time to talk at their planning meeting. I've been thinking about Christmas as well.";
    assert_eq!(answer.len(), 107);
    slack_smart_quote("We can talk later.\n\nI have plans", answer);
}

#[test]
fn confluence_undo_uses_exact_normalized_paragraphs() {
    let original = "One. Two.";
    let backend = slack(original);
    backend.state().after_key = Some((
        1,
        Box::new(|s| {
            let node = s.nodes.get_mut(&3).unwrap();
            node.value = node.value.replace("\n\n", "\n");
            node.selection = Some((node.value.len() as isize, 0));
        }),
    ));
    check_rewrite_undo(
        backend.clone(),
        original,
        "First.\n\nSecond.",
        Some("First.\nSecond."),
        false,
    );
    assert_eq!(backend.state().posted, ["First.\n\nSecond.", original]);
    assert_eq!(backend.state().pastes, 2);
}

#[test]
fn slack_rewrite_tracks_normalized_quotes_across_preserved_paragraphs() {
    let original = "Before\n\nOld ending";
    let backend = slack(original);
    backend.state().after_key = Some((
        1,
        Box::new(|s| {
            let node = s.nodes.get_mut(&3).unwrap();
            node.value = node.value.replace("\"Hello\"", "“Hello”");
        }),
    ));
    check_rewrite_undo(
        backend,
        original,
        "\"Hello\"\n\nNew ending",
        Some("“Hello”\n\nNew ending"),
        false,
    );
}

#[test]
fn slack_concurrent_typing_stops_rewrite_without_inviting_a_retry() {
    let original = "Original draft";
    let backend = slack(original);
    backend.state().after_key = Some((
        1,
        Box::new(|s| s.nodes.get_mut(&3).unwrap().value.push('x')),
    ));
    check_rewrite_undo(
        backend.clone(),
        original,
        "I've been thinking about our next meeting.",
        None,
        false,
    );
    assert_eq!(
        backend.state().posted,
        ["I've been thinking about our next meeting."]
    );
    assert_eq!(
        backend.text(),
        "I've been thinking about our next meeting.x"
    );
}

#[test]
fn confluence_and_slack_rewrite_keep_a_visual_blank_line_in_every_tone() {
    for bundle in ["com.google.Chrome", "com.tinyspeck.slackmacgap"] {
        check_paragraphs(bundle, "One 😀\n  Two\nEnd", true, "First 😀\n\n  Two\nEnd");
    }
}

#[test]
fn firefox_rewrite_keeps_one_explicit_blank_line_in_every_tone() {
    check_paragraphs(
        "org.mozilla.firefox",
        "One 😀\n\n  Two\nEnd",
        false,
        "First 😀\n\n  Two\nEnd",
    );
}

#[test]
fn ordinary_lines_stay_single_in_every_tone() {
    check_paragraphs(
        "com.tinyspeck.slackmacgap",
        "One 😀\n  Two\nEnd",
        false,
        "First 😀\n  Two\nEnd",
    );
}

fn check_paragraphs(bundle: &str, original: &str, block_gap: bool, preview: &str) {
    struct ByLine;
    impl Rewriter for ByLine {
        fn rewrite(&self, passage: String, _: Tone) -> RewriteStream<'_> {
            // Like Local Rewrite, copy the separators from the input.
            stream::iter([Ok(passage.replace("One", "First"))]).boxed()
        }
    }
    for tone in Tone::ALL {
        let backend = slack(original);
        {
            let mut state = backend.state();
            state.frontmost.bundle_id = Some(bundle.into());
            state.report_bounds = true;
            state.block_gap = block_gap;
        }
        run_rewrite_undo(
            backend.clone(),
            ByLine,
            tone,
            Some(preview),
            Some(&original.replace("One", "First")),
            false,
        );
        let state = backend.state();
        assert_eq!(state.pastes, 2);
        assert_eq!(state.posted, [preview, &preview.replace("First", "One")]);
        assert_eq!(state.block_gap, block_gap);
    }
}

fn check_rewrite_undo(
    backend: HarnessBackend,
    passage: &'static str,
    answer: &'static str,
    expected: Option<&str>,
    changed: bool,
) {
    struct Rewrite(&'static str, &'static str);
    impl Rewriter for Rewrite {
        fn rewrite(&self, passage: String, _: Tone) -> RewriteStream<'_> {
            assert_eq!(passage, self.0);
            stream::iter([Ok(self.1.into())]).boxed()
        }
    }

    run_rewrite_undo(
        backend,
        Rewrite(passage, answer),
        Tone::Concise,
        None,
        expected,
        changed,
    );
}

fn run_rewrite_undo(
    backend: HarnessBackend,
    rewriter: impl Rewriter + 'static,
    tone: Tone,
    preview: Option<&str>,
    expected: Option<&str>,
    changed: bool,
) {
    let original = backend.text();
    // Simulate unavailable card capture and a working Undo after the write.
    backend.state().undo_only = true;
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let mut core = Core::new(harness, FakeCorrector::new([]), FakeClock::default())
        .with_tone_preference(tone, |_| {})
        .with_rewriter(rewriter);
    let (commands, inbox) = mpsc::unbounded();
    let last = Mutex::new(SurfaceState::Idle);
    let mut run = pin!(core.run(inbox, |state| *last.lock().unwrap() = state));
    commands
        .unbounded_send(Command::Trigger(Trigger::Rewrite))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let frame = match &*last.lock().unwrap() {
        SurfaceState::Rewrite {
            card,
            streaming: false,
            ..
        } => {
            assert!(!card.catches_keys);
            assert_eq!(card.tone, tone);
            if let Some(preview) = preview {
                assert_eq!(card.text, preview);
            }
            card.frame
        }
        other => panic!("expected a completed Rewrite preview, got {other:?}"),
    };
    commands
        .unbounded_send(Command::SurfaceDrawn(frame))
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    assert!(backend.state().key_tx.is_none());
    assert_eq!(backend.text(), original);

    commands
        .unbounded_send(Command::RewriteAction {
            frame,
            action: RewriteAction::Accept,
        })
        .unwrap();
    assert!(run.as_mut().now_or_never().is_none());
    let Some(expected) = expected else {
        assert_eq!(
            last.lock().unwrap().capsule_label().as_deref(),
            Some("Rewrite stopped. Use the editor’s Undo.")
        );
        assert!(backend.state().key_tx.is_none());
        return;
    };
    assert_eq!(backend.text(), expected);
    assert_eq!(backend.state().focused, Some(3));
    assert_eq!(
        last.lock().unwrap().capsule_label().as_deref(),
        Some("Rewritten · Cmd+Z undo")
    );

    assert_eq!(backend.state().keys, [CaughtKey::Undo]);
    if changed {
        backend.state().nodes.get_mut(&3).unwrap().value.push('!');
    }
    backend.send_key(CaughtKey::Undo);
    assert!(run.as_mut().now_or_never().is_none());
    assert!(backend.state().key_tx.as_ref().unwrap().is_closed());
    if changed {
        assert_eq!(backend.text(), format!("{expected}!"));
        assert!(matches!(
            *last.lock().unwrap(),
            SurfaceState::Notice {
                notice: Notice::UndoSkipped,
                ..
            }
        ));
    } else {
        assert_eq!(backend.text(), original);
    }
}

#[test]
fn core_apply_and_undo_restores_exact_text_across_emoji_combining_and_crlf() {
    let original = "cafe\u{0301} 😀 teh\r\nqwick foxx";
    let backend = HarnessBackend::new("AXTextArea", original, Some((0, 0)));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let corrections = [
        Correction::new(word(original, "teh"), "the"),
        Correction::new(word(original, "qwick"), "quick"),
        Correction::new(word(original, "foxx"), "fox"),
    ];
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
        FakeClock::default(),
    );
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

        assert_eq!(backend.text(), "cafe\u{0301} 😀 the\r\nquick fox");

        // Move caret/selection after Apply; Undo uses ReplaceGuard::TextOnly and still reverts.
        backend.state().nodes.get_mut(&3).unwrap().selection = Some((2, 3));
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), original);
    }
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Applied {
            changes,
            interrupted: false,
            ..
        } if changes.len() == 3
    )));
}

#[test]
fn core_partial_apply_builds_undo_only_for_confirmed_prefix_and_reverts_cleanly() {
    let original = "teh qwick foxx";
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    // Edit 0 succeeds; edit 1 is definitely refused (Missing) without modifying text.
    backend.state().fail_selected_text_at = Some((1, AttrResult::Missing, false));

    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let corrections = [
        Correction::new(word(original, "teh"), "the"),
        Correction::new(word(original, "qwick"), "quick"),
        Correction::new(word(original, "foxx"), "fox"),
    ];
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
        FakeClock::default(),
    );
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

        // Only edit 0 landed; Core reports interrupted=true with 1 applied change.
        assert_eq!(backend.text(), "the qwick foxx");

        // Allow Undo write to succeed and verify ONLY edit 0 is reverted back to original.
        backend.state().fail_selected_text_at = None;
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), original);
    }
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Applied {
            changes,
            interrupted: true,
            ..
        } if changes.len() == 1 && changes[0].before == "teh" && changes[0].after == "the"
    )));
}

#[test]
fn core_refuses_fix_and_undo_when_text_changed_under_us() {
    // 1. Text changes right after Core's initial read(), before replace() -> refuses Fix.
    let original = "teh fox";
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    backend.state().on_after_value_read = Some((
        0,
        Box::new(|s| {
            s.nodes.get_mut(&3).unwrap().value = "teh fox!".into();
        }),
    ));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..3, "the")])),
        FakeClock::default(),
    );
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
    assert_eq!(backend.text(), "teh fox!");
    assert_eq!(backend.state().selected_text_calls, 0);
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Notice {
            notice: Notice::TextChanged,
            ..
        }
    )));

    // 2. Fix succeeds, then user edits text -> Undo refuses with Notice::UndoSkipped.
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..3, "the")])),
        FakeClock::default(),
    );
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
        assert_eq!(backend.text(), "the fox");

        backend.state().nodes.get_mut(&3).unwrap().value = "the fox edited".into();
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert_eq!(backend.text(), "the fox edited");
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Notice {
            notice: Notice::UndoSkipped,
            ..
        }
    )));
}

#[test]
fn core_reports_undo_partly_applied_and_undo_unverified_notices() {
    // 1. Undo partly applied (1 of 2 inverse edits confirmed, 2nd stopped cleanly before write).
    let original = "teh qwick";
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let corrections = [
        Correction::new(word(original, "teh"), "the"),
        Correction::new(word(original, "qwick"), "quick"),
    ];
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
        FakeClock::default(),
    );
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
        assert_eq!(backend.text(), "the quick");

        // During Undo: edit 0 (call_idx 2) succeeds; edit 1 (call_idx 3) is definitely refused.
        backend.state().fail_selected_text_at = Some((3, AttrResult::Missing, false));
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert_eq!(backend.text(), "teh quick");
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Notice {
            notice: Notice::UndoPartlyApplied,
            ..
        }
    )));

    // 2. Undo unverified (IPC error on Undo write).
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..3, "the")])),
        FakeClock::default(),
    );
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

        // Undo call_idx is 1 -> IPC Error leaves outcome unconfirmed.
        backend.state().fail_selected_text_at = Some((1, AttrResult::Error, false));
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
    }
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Notice {
            notice: Notice::UndoUnverified,
            ..
        }
    )));
}

#[test]
fn core_apply_and_undo_work_over_ax_value_fallback() {
    let original = "😀 teh qwick";
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    backend
        .state()
        .nodes
        .get_mut(&3)
        .unwrap()
        .selected_text_settable = false;

    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let corrections = [
        Correction::new(word(original, "teh"), "the"),
        Correction::new(word(original, "qwick"), "quick"),
    ];
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
        FakeClock::default(),
    );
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
        assert_eq!(backend.text(), "😀 the quick");
        assert_eq!(backend.state().selected_text_calls, 0);

        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), original);
    }
    assert!(states.iter().any(|s| matches!(
        s,
        SurfaceState::Applied {
            changes,
            interrupted: false,
            ..
        } if changes.len() == 2
    )));
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
    ScreenRect {
        x,
        y,
        width,
        height,
    }
}

fn review_editor(title: f64, x: f64, y: f64) -> Measured {
    let window = ScreenRect::from_appkit(900., [120., 120., 680., title + 320.]);
    Measured {
        window,
        bounds: Some(rect(window.x, window.y + title, 680., 320.)),
        caret: Some(rect(window.x + x, window.y + y, 0., 14.)),
    }
}

#[test]
fn short_review_before_and_after_long_uses_current_caret_and_undo() {
    // The isolated driver measured these insertion points in AppKit.
    review_sequence(
        review_editor(32., 184.854, 32.),
        review_editor(32., 221.129, 60.),
        28.,
    );

    // macos_geometry measured these AX empty ranges one line higher.
    // Only the short caret is outside the field. The long one stays as reported.
    review_sequence(
        review_editor(28., 184.853515625, 14.),
        review_editor(28., 221.12890625, 42.),
        14.,
    );
}

fn review_sequence(control: Measured, passage: Measured, displacement: f64) {
    use review::{LONG, SHORT};
    struct Steps;
    impl gram_core::Corrector for Steps {
        fn correct<'a>(&'a self, text: &'a str) -> gram_core::CorrectionStream<'a> {
            let steps = match text {
                SHORT => [("was", "were"), ("teh", "the")],
                LONG => [("Teh", "The"), ("allday", "all day.")],
                _ => panic!("unexpected Review input"),
            };
            stream::iter(steps.map(|(from, to)| Ok(Correction::new(word(text, from), to)))).boxed()
        }
    }
    let backend = HarnessBackend::new("AXTextArea", SHORT, None);
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let mut core = Core::new(harness, Steps, FakeClock::default());
    let (commands, inbox) = mpsc::unbounded();
    let drawn = Mutex::new(None);
    let mut run = pin!(core.run(inbox, |state| {
        if let SurfaceState::Review { card, .. } = state {
            commands
                .unbounded_send(Command::SurfaceDrawn(card.frame))
                .unwrap();
            *drawn.lock().unwrap() = Some((card.index, card.rect));
        }
    }));
    let mut positions = Vec::new();
    for text in [SHORT, LONG, SHORT] {
        let short = text == SHORT;
        let editor = if short { control } else { passage };
        {
            let mut state = backend.state();
            state.editor = Some(editor);
            let field = editor.bounds.unwrap();
            state.previous = AttrResult::Value(if short {
                rect(field.x + 181.51953125, field.y, 3.333984375, 14.)
            } else {
                rect(field.x + 215.12890625, field.y + 28., 6., 14.)
            });
            let field = state.nodes.get_mut(&3).unwrap();
            field.value = text.into();
            field.selection = Some((offsets::utf16_len(text) as isize, 0));
        }
        commands
            .unbounded_send(Command::Trigger(Trigger::Review))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        let (index, rect) = drawn.lock().unwrap().take().expect("first Review card");
        assert_eq!(index, 0);
        assert!(rect.y >= editor.caret.unwrap().bottom());
        positions.push(rect.y);
        assert_eq!(rect.intersection(editor.window), Some(rect));
        assert_eq!(backend.text(), text);
        let expected = if short {
            "We were waiting. Fix teh quick fox.".into()
        } else {
            LONG.replace("allday", "all day.")
        };
        let (first, second) = if short {
            (CaughtKey::Enter, CaughtKey::ShiftEnter)
        } else {
            (CaughtKey::ShiftEnter, CaughtKey::Enter)
        };
        backend.send_key(first);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(drawn.lock().unwrap().take(), Some((1, rect)));
        assert_eq!(backend.text(), if short { &expected } else { text });

        backend.send_key(second);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), expected);
        assert_eq!(backend.state().keys, [CaughtKey::Undo, CaughtKey::Escape]);
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), text);
    }
    assert_eq!(positions[1] - positions[0], displacement);
    assert_eq!(positions[2], positions[0]);
}

#[test]
fn recover_only_a_caret_corroborated_by_the_previous_character() {
    let editor = review_editor(28., 185., 14.);
    let caret = editor.caret.unwrap();
    let raw = ScreenRect { width: 1., ..caret };
    let previous = rect(caret.x - 4., caret.bottom(), 4., 14.);
    let recovered = rect(caret.x, previous.y, 1., 14.);
    let locate = |editor: Measured, glyph, selection| {
        let backend = HarnessBackend::new("AXTextArea", "abc", Some(selection));
        backend.state().editor = Some(editor);
        backend.state().previous = glyph;
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let result = adapter.locate(&field.id, LocateTarget::Field);
        assert_eq!(backend.state().value_reads, 0);
        result.map(|geometry| geometry.caret.unwrap())
    };
    let at_end = (3, 0);
    assert_eq!(
        locate(editor, AttrResult::Value(previous), at_end),
        Ok(recovered)
    );
    assert_eq!(
        locate(editor, AttrResult::Denied, at_end),
        Err(PlatformError::AccessDenied)
    );
    assert_eq!(locate(editor, AttrResult::Denied, (2, 1)), Ok(raw));
    assert_eq!(locate(editor, AttrResult::Denied, (0, 0)), Ok(raw));
    let (x, y) = (previous.x, previous.y);
    for glyph in [
        AttrResult::Missing,
        AttrResult::Value(rect(x - 1., y, 4., 14.)),
        AttrResult::Value(rect(x, y + 1., 4., 14.)),
        AttrResult::Value(rect(x, y, 4., 7.)),
    ] {
        assert_eq!(locate(editor, glyph, at_end), Ok(raw));
    }
    // A valid in-field position or a scrolled-off line needs no extra AX query.
    for y in [previous.y, caret.y - caret.height] {
        let measured = Measured {
            caret: Some(ScreenRect { y, ..caret }),
            ..editor
        };
        assert_eq!(
            locate(measured, AttrResult::Denied, at_end),
            Ok(ScreenRect { y, ..raw })
        );
    }
}

#[test]
fn review_refuses_without_a_visible_anchor_or_enough_space() {
    let editor = review_editor(32., 184.854, 32.);
    let mut hidden = editor;
    hidden.bounds.as_mut().unwrap().y = editor.window.bottom();
    let mut cramped = editor;
    cramped.window.height = 120.;
    let mut missing = editor;
    missing.caret = None;
    for measured in [review_editor(32., 184.854, 0.), missing, hidden, cramped] {
        let backend = HarnessBackend::new(
            "AXTextArea",
            review::SHORT,
            Some((offsets::utf16_len(review::SHORT) as isize, 0)),
        );
        backend.state().editor = Some(measured);
        let harness = CoreHarness {
            adapter: MacAdapter::new(backend.clone()),
            backend: backend.clone(),
        };
        let mut core = Core::new(harness, FakeCorrector::new([]), FakeClock::default());
        let (commands, inbox) = mpsc::unbounded();
        let mut states = Vec::new();
        {
            let mut run = pin!(core.run(inbox, |state| states.push(state)));
            commands
                .unbounded_send(Command::Trigger(Trigger::Review))
                .unwrap();
            assert!(run.as_mut().now_or_never().is_none());
        }
        assert!(matches!(
            states.last(),
            Some(SurfaceState::Notice {
                notice: Notice::NoReviewCard,
                ..
            })
        ));
        assert!(backend.state().keys.is_empty());
        assert_eq!(backend.state().value_reads, 0);
        assert_eq!(backend.state().selected_text_calls, 0);
        assert_eq!(backend.text(), review::SHORT);
    }
}

#[test]
fn core_review_accepts_and_skips_steps_individually_over_mac_adapter() {
    let original = "😀 teh qwick foxx";
    let backend = HarnessBackend::new("AXTextField", original, Some((0, 0)));
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let corrections = [
        Correction::new(word(original, "teh"), "the"),
        Correction::new(word(original, "qwick"), "quick"),
        Correction::new(word(original, "foxx"), "fox"),
    ];
    let mut core = Core::new(
        harness,
        CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
        FakeClock::default(),
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut states = Vec::new();
    {
        let draw_tx = commands.clone();
        let mut run = pin!(core.run(inbox, |state| {
            if let SurfaceState::Review { card, .. } = &state {
                let _ = draw_tx.unbounded_send(Command::SurfaceDrawn(card.frame));
            }
            states.push(state);
        }));
        commands
            .unbounded_send(Command::ConfigChanged(Config::default()))
            .unwrap();
        commands
            .unbounded_send(Command::Trigger(Trigger::Review))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());

        assert_eq!(
            backend.state().keys,
            [CaughtKey::Enter, CaughtKey::ShiftEnter, CaughtKey::Escape]
        );
        // Accept step 1 ("teh" -> "the"), skip step 2 ("qwick"), accept step 3 ("foxx" -> "fox").
        backend.send_key(CaughtKey::Enter);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), "😀 the qwick foxx");

        backend.send_key(CaughtKey::ShiftEnter);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), "😀 the qwick foxx");

        backend.send_key(CaughtKey::Enter);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), "😀 the qwick fox");
    }
    assert!(
        states
            .iter()
            .any(|s| matches!(s, SurfaceState::Review { .. }))
    );
}

#[test]
fn core_rewrite_uses_card_keys_then_switches_to_undo_or_clicks_on_tap_failure() {
    struct ByTone;
    impl Rewriter for ByTone {
        fn rewrite(&self, passage: String, tone: Tone) -> RewriteStream<'_> {
            assert_eq!(passage, "really long");
            stream::iter([Ok(tone.label().to_owned())]).boxed()
        }
    }
    for denied in [false, true] {
        let original = "😀 truly really long!";
        let backend = HarnessBackend::new("AXTextArea", original, Some((9, 11)));
        let harness = CoreHarness {
            adapter: MacAdapter::new(backend.clone()),
            backend: backend.clone(),
        };
        let mut core =
            Core::new(harness, FakeCorrector::new([]), FakeClock::default()).with_rewriter(ByTone);
        let (commands, inbox) = mpsc::unbounded();
        let last = Mutex::new(SurfaceState::Idle);
        let mut run = pin!(core.run(inbox, |state| *last.lock().unwrap() = state));
        let mut step = |command| {
            if let Some(command) = command {
                commands.unbounded_send(command).unwrap();
            }
            assert!(run.as_mut().now_or_never().is_none());
        };
        let preview = |tone, captured| match &*last.lock().unwrap() {
            SurfaceState::Rewrite {
                card,
                streaming: false,
                ..
            } => {
                assert_eq!(card.tone, tone);
                assert_eq!(card.catches_keys, captured);
                card.frame
            }
            other => panic!("expected preview, got {other:?}"),
        };
        step(Some(Command::Trigger(Trigger::Rewrite)));
        // Wait for the tap before advertising Return.
        let frame = preview(Tone::Concise, false);
        // Permission can change after the capability probe.
        backend.state().undo_only = denied;
        step(Some(Command::SurfaceDrawn(frame)));
        let frame = preview(Tone::Concise, !denied);
        if denied {
            step(Some(Command::SurfaceDrawn(frame)));
            step(Some(Command::RewriteAction {
                frame,
                action: RewriteAction::SelectTone(Tone::Friendly),
            }));
        } else {
            assert_eq!(
                backend.state().keys,
                [CaughtKey::Enter, CaughtKey::Tab, CaughtKey::Escape]
            );
            for tone in [Tone::Friendly, Tone::Formal, Tone::Concise, Tone::Friendly] {
                backend.send_key(CaughtKey::Tab);
                step(None);
                preview(tone, true);
                assert!(backend.state().keys.contains(&CaughtKey::Enter));
                backend.send_key(CaughtKey::Enter);
                step(None);
                assert_eq!(backend.text(), original, "the preview has not been drawn");
            }
        }
        let frame = preview(Tone::Friendly, !denied);
        assert_eq!(backend.text(), original);
        step(Some(Command::SurfaceDrawn(frame)));
        if denied {
            step(Some(Command::RewriteAction {
                frame,
                action: RewriteAction::Accept,
            }));
        } else {
            backend.send_key(CaughtKey::Enter);
            step(None);
        }
        assert_eq!(backend.text(), "😀 truly Friendly!");
        assert_eq!(backend.state().keys, [CaughtKey::Undo]);
        backend.send_key(CaughtKey::Undo);
        step(None);
        assert_eq!(backend.text(), original);
    }
}

#[test]
fn web_fix_and_review_use_the_actual_quote_for_the_next_edit_and_undo() {
    let original = "dont be lat";
    for trigger in [Trigger::Fix, Trigger::Review] {
        let backend = slack(original);
        backend.state().after_key = Some((
            1,
            Box::new(|s| {
                let node = s.nodes.get_mut(&3).unwrap();
                node.value = node.value.replace('\'', "’");
            }),
        ));
        let harness = CoreHarness {
            adapter: MacAdapter::new(backend.clone()),
            backend: backend.clone(),
        };
        let corrections = [
            Correction::new(word(original, "dont"), "don't"),
            Correction::new(word(original, "lat"), "late"),
        ];
        let mut core = Core::new(
            harness,
            CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
            FakeClock::default(),
        );
        let (commands, inbox) = mpsc::unbounded();
        let mut run = pin!(core.run(inbox, |state| {
            if let SurfaceState::Review { card, .. } = state {
                commands
                    .unbounded_send(Command::SurfaceDrawn(card.frame))
                    .unwrap();
            }
        }));
        commands.unbounded_send(Command::Trigger(trigger)).unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        if trigger == Trigger::Review {
            for _ in 0..2 {
                backend.send_key(CaughtKey::Enter);
                assert!(run.as_mut().now_or_never().is_none());
            }
        }
        assert_eq!(backend.text(), "don’t be late");
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), original);
    }
}

#[test]
fn gmail_signature_fix_applies_both_batches_and_one_undo_restores_the_draft() {
    // AX reports success but collapses every range ending at the last word,
    // including the inverse range on Undo. Keyboard selections still work.
    fn collapse_at_break(state: &mut State) {
        let node = state.nodes.get_mut(&3).unwrap();
        let (start, length) = node.selection.unwrap();
        let end = start + length;
        let byte = offsets::utf16_to_byte(&node.value, end as usize).unwrap();
        if node.value[byte..].starts_with("\n\n-- ") {
            node.selection = Some((end, 0));
        }
        state.on_after_set_range = Some((state.set_range_calls, Box::new(collapse_at_break)));
    }

    let original = "Teh people jumps evertime I am workin.\n\ni’ve been thinging about christmas allday\n\n-- \nTeam";
    let fixed = "The people jump every time I am working.\n\nI’ve been thinking about Christmas all day.\n\n-- \nTeam";
    let caret = offsets::utf16_len(original.split_once("\n-- ").unwrap().0) as isize;
    let backend = HarnessBackend::new("AXTextArea", original, Some((caret, 0)));
    {
        let mut state = backend.state();
        state.report_bounds = true;
        state.frontmost.bundle_id = Some("com.google.Chrome".into());
        state.nodes.get_mut(&2).unwrap().role = "AXWebArea";
        state.nodes.get_mut(&3).unwrap().selected_text_settable = false;
        state.on_after_set_range = Some((0, Box::new(collapse_at_break)));
    }
    let harness = CoreHarness {
        adapter: MacAdapter::new(backend.clone()),
        backend: backend.clone(),
    };
    let clock = FakeClock::default();
    let parts = [
        [
            ("Teh", "The"),
            ("jumps", "jump"),
            ("evertime", "every time"),
            ("workin", "working"),
        ],
        [
            ("i’ve", "I’ve"),
            ("thinging", "thinking"),
            ("christmas", "Christmas"),
            ("allday", "all day."),
        ],
    ]
    .map(|pairs| {
        let edits = pairs.map(|(from, to)| Correction::new(word(original, from), to));
        (std::time::Duration::ZERO, Ok(edits.to_vec()))
    });
    let mut core = Core::new(
        harness,
        FakeCorrector::in_parts(clock.clone(), parts),
        clock,
    );
    let (commands, inbox) = mpsc::unbounded();
    let mut run = pin!(core.run(inbox, |_| {}));
    for _ in 0..2 {
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), fixed);
        backend.send_key(CaughtKey::Undo);
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(backend.text(), original);
        assert_eq!(backend.state().nodes[&3].selection, Some((caret, 0)));
    }
    assert_eq!(backend.state().pastes, 0);
}

#[test]
fn web_timeouts_log_only_the_confirmed_edit_count_and_fixed_reason() {
    use gram_core::logline::{
        DiagnosticLog, EventCode, Level, LogEvent, accepted_line, format_line,
    };

    fn ignore_selection(s: &mut State) {
        s.nodes.get_mut(&3).unwrap().selection = Some((1, 0));
        s.on_after_set_range = Some((s.set_range_calls, Box::new(ignore_selection)));
    }

    let original = "i’ve been thinging";
    for (ignore_range, expected) in [
        (true, "count=1 result=partial reason=selection_timeout"),
        (false, "count=0 result=unconfirmed reason=key_timeout"),
    ] {
        let backend = slack(original);
        if ignore_range {
            backend.state().on_after_set_range = Some((1, Box::new(ignore_selection)));
        } else {
            backend.state().after_key = Some((
                1,
                Box::new(move |s| {
                    let node = s.nodes.get_mut(&3).unwrap();
                    node.value = original.into();
                    node.selection = Some((0, 1));
                }),
            ));
        }
        let harness = CoreHarness {
            adapter: MacAdapter::new(backend.clone()),
            backend: backend.clone(),
        };
        let corrections = [
            Correction::new(word(original, "i’ve"), "I’ve"),
            Correction::new(word(original, "thinging"), "thinking"),
        ];
        let lines = Arc::new(Mutex::new(Vec::new()));
        let captured = lines.clone();
        let time = "2026-12-02T18:04:00Z";
        let log = DiagnosticLog::filtered(Level::Info, move |level, code, fields| {
            if code == EventCode::Replace {
                let line = format_line(&LogEvent {
                    time,
                    level,
                    code,
                    fields,
                })
                .unwrap();
                assert_eq!(accepted_line(&line).as_deref(), Some(line.as_str()));
                captured.lock().unwrap().push(line);
            }
        });
        let mut core = Core::new(
            harness,
            CorrectionPipeline::spelling_only(FakeCorrector::new(corrections)),
            FakeClock::default(),
        )
        .with_log(log);
        let (commands, inbox) = mpsc::unbounded();
        let mut run = pin!(core.run(inbox, |_| {}));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        let start = Instant::now();
        assert!(run.as_mut().now_or_never().is_none());
        assert!(start.elapsed() >= std::time::Duration::from_millis(500));
        assert_eq!(
            *lines.lock().unwrap(),
            [format!("{time} INFO replace flow=fix {expected}")]
        );
        assert_eq!(backend.state().posted, ["I"]);
        assert_eq!(
            backend.state().set_range_calls,
            if ignore_range { 4 } else { 1 }
        );
    }
}

#[test]
fn web_fix_preflight_logs_a_single_fixed_refusal_reason() {
    use gram_core::logline::{
        DiagnosticLog, EventCode, Level, LogEvent, accepted_line, format_line,
    };
    for reason in ["selection_mismatch", "text_mismatch", "focus_lost"] {
        let backend = slack("teh fox");
        backend.state().on_after_value_read = Some((
            1,
            Box::new(move |s| match reason {
                "selection_mismatch" => s.nodes.get_mut(&3).unwrap().selection = Some((0, 0)),
                "text_mismatch" => s.nodes.get_mut(&3).unwrap().value.push('!'),
                _ => s.focused = None,
            }),
        ));
        let harness = CoreHarness {
            adapter: MacAdapter::new(backend.clone()),
            backend: backend.clone(),
        };
        let lines = Arc::new(Mutex::new(Vec::new()));
        let captured = lines.clone();
        let log = DiagnosticLog::filtered(Level::Warn, move |level, code, fields| {
            if code == EventCode::Refused {
                let line = format_line(&LogEvent {
                    time: "2026-12-02T18:04:00Z",
                    level,
                    code,
                    fields,
                })
                .unwrap();
                assert_eq!(accepted_line(&line).as_deref(), Some(line.as_str()));
                captured.lock().unwrap().push(line);
            }
        });
        let mut core = Core::new(
            harness,
            CorrectionPipeline::spelling_only(FakeCorrector::new([Correction::new(0..3, "the")])),
            FakeClock::default(),
        )
        .with_log(log);
        let (commands, inbox) = mpsc::unbounded();
        let mut run = pin!(core.run(inbox, |_| {}));
        commands
            .unbounded_send(Command::Trigger(Trigger::Fix))
            .unwrap();
        assert!(run.as_mut().now_or_never().is_none());
        assert_eq!(
            *lines.lock().unwrap(),
            [format!(
                "2026-12-02T18:04:00Z WARN refused flow=fix kind=text_changed reason={reason}"
            )]
        );
        assert!(backend.state().posted.is_empty());
    }
}
