use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    time::Duration,
};

use crate::write::{LineMode, TextOffsets};
use atspi_proxies::{
    Interface, InterfaceSet,
    accessible::AccessibleProxy,
    application::ApplicationProxy,
    bus::BusProxy,
    collection::CollectionProxy,
    common::{
        CoordType, MatchType, ObjectMatchRule, Role, SortOrder, State, StateSet,
        object_ref::ObjectRefOwned,
    },
    component::ComponentProxy,
    editable_text::EditableTextProxy,
    registry::RegistryProxy,
    text::TextProxy,
};
use gram_core::platform::{PlatformError, PlatformResult, ScreenRect, TextSnapshot};

use zbus::{Connection, connection::Builder, fdo::DBusProxy, proxy::CacheProperties};

mod chromium_field;
#[cfg(test)]
mod refresh_tests;
pub(crate) use chromium_field::ChromiumField;

const MAX_TREE_NODES: usize = 1024;
const MAX_DESCEND_NODES: usize = 512;
const MAX_COLLECTION_MATCHES: i32 = 16;
const CARET_ATTEMPTS: usize = 3;

pub(crate) struct Atspi {
    bus: Connection,
    address: String,
}

async fn open(address: &str) -> PlatformResult<Connection> {
    Builder::address(address)
        .map_err(unavailable)?
        .method_timeout(Duration::from_secs(1))
        .build()
        .await
        .map_err(unavailable)
}

/// What AT-SPI says about where a field is, in logical window coordinates.
pub(crate) struct FieldView {
    pub(crate) bounds: Option<ScreenRect>,
    /// Origin used by Qt 5's Screen coordinates for fields in nested widgets.
    qt_origin: Option<ScreenRect>,
    /// Bounds of Chromium's root web viewport, in logical window coordinates.
    chromium_viewport: Option<ScreenRect>,
    pub(crate) corrected_bounds: bool,
    /// False when the app says the field is not on screen, for example scrolled away.
    pub(crate) showing: bool,
    /// Scrolling ancestors whose edges cut the field off.
    pub(crate) clips: Vec<ScreenRect>,
}

#[derive(Clone)]
pub(crate) struct Field {
    pub(crate) object: ObjectRefOwned,
    /// The node that actually holds `State::Focused`. Equal to `object` for single-node
    /// fields, or the enclosing editable container when `find_field` descended into an
    /// active editable block child (such as a `<p>` inside a `contenteditable` editor).
    pub(crate) focus_owner: ObjectRefOwned,
    pub(crate) blocks: Vec<ObjectRefOwned>,
    pub(crate) root: ObjectRefOwned,
    window: ObjectRefOwned,
    pub(crate) is_password: bool,
    toolkit: Toolkit,
}

impl Field {
    pub(crate) fn is_qt(&self) -> bool {
        matches!(self.toolkit, Toolkit::Qt5 | Toolkit::Qt6)
    }
}

/// The focused field of one process, and whether that process has an accessibility root.
pub(crate) struct FocusedPid {
    pub(crate) field: Option<Field>,
    /// A non-null child under the process root. Chromium and Electron grow one after a restart.
    pub(crate) root_present: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toolkit {
    Gtk,
    Qt5,
    Qt6,
    Gecko,
    Rune,
    Chromium,
    Other,
}

// Gecko can expose the text on an unmarked child of a multiline editor.
// Keep only the breaks already present in that child.
fn child_line_mode(toolkit: Toolkit, child: StateSet, owner: Option<StateSet>) -> LineMode {
    if toolkit == Toolkit::Gecko
        && !child.contains(State::SingleLine)
        && !child.contains(State::MultiLine)
        && owner.is_some_and(|states| {
            states.contains(State::Focused)
                && states.contains(State::MultiLine)
                && !states.contains(State::SingleLine)
        })
    {
        LineMode::Preserve
    } else {
        LineMode::Single
    }
}

pub(crate) struct EditableField<'a> {
    pub(crate) proxy: EditableTextProxy<'a>,
    pub(crate) line_mode: LineMode,
    pub(crate) offsets: TextOffsets,
    pub(crate) asynchronous: bool,
    /// `SetTextContents` would reset the whole buffer, dropping formatting and
    /// the app's native undo history. GTK text views do that.
    pub(crate) in_place: bool,
}

impl Atspi {
    pub(crate) async fn connect(session: &Connection) -> PlatformResult<Self> {
        let address = BusProxy::new(session)
            .await
            .map_err(unavailable)?
            .get_address()
            .await
            .map_err(unavailable)?;
        let address = address.to_string();
        let bus = open(&address).await?;
        Ok(Self { bus, address })
    }

    /// Each watch gets its own connection. The registry holds a watch's event
    /// registrations until that connection closes, so closing it when the watch ends
    /// is what releases them.
    pub(crate) async fn watch(
        &self,
        focus: crate::events::FocusTracker,
    ) -> PlatformResult<gram_core::platform::EventStream<gram_core::Invalidation>> {
        crate::events::watch(open(&self.address).await?, focus).await
    }

    /// Until the first registry listener appears, Chromium can leave ACTIVE
    /// unset and AccessKit can withhold the entire Settings tree.
    /// No signal match or stream. Dropping this connection releases the registration
    /// even if the request is cancelled during discovery.
    pub(crate) async fn request_active_state(
        &self,
        saved_accessibility: Option<bool>,
    ) -> PlatformResult<Option<Connection>> {
        // The bus launcher can persist a registration as a desktop setting.
        // A transient IsEnabled alone is not the user's saved choice.
        if saved_accessibility != Some(true) {
            return Ok(None);
        }
        let bus = open(&self.address).await?;
        RegistryProxy::builder(&bus)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?
            .register_event("object:state-changed:active")
            .await
            .map_err(unavailable)?;
        Ok(Some(bus))
    }

    /// Rune publishes its tree asynchronously after activation. Wait only for
    /// our own window to appear. The caller bounds this by the discovery deadline.
    pub(crate) async fn wait_for_settings(&self) -> PlatformResult<()> {
        let pid = std::process::id();
        let own = [pid].into();
        while !self.applications_present(&own).await?.contains(&pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    pub(crate) async fn focused_field(&self, pid: u32) -> PlatformResult<FocusedPid> {
        let registry = AccessibleProxy::builder(&self.bus)
            .destination("org.a11y.atspi.Registry")
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?;
        let daemon = DBusProxy::new(&self.bus).await.map_err(unavailable)?;
        let mut found = None;
        let mut root_present = false;
        for root in registry.get_children().await.map_err(unavailable)? {
            let Some(name) = root.name() else { continue };
            if daemon
                .get_connection_unix_process_id(name.clone().into())
                .await
                .ok()
                != Some(pid)
            {
                continue;
            }

            // The compositor identifies the process. Its active toplevel
            // identifies the window within that process.
            for window in self
                .accessible(&root)
                .await?
                .get_children()
                .await
                .map_err(unavailable)?
            {
                if !window.is_null() {
                    root_present = true;
                }
                if window.name() != root.name() || window.is_null() {
                    continue;
                }
                let states = self
                    .accessible(&window)
                    .await?
                    .get_state()
                    .await
                    .map_err(unavailable)?;
                if states.contains(State::Active)
                    && let Some(field) = self.find_field(&root, window).await?
                {
                    if found.is_some() {
                        return Err(PlatformError::NoField);
                    }
                    found = Some(field);
                }
            }
        }
        Ok(FocusedPid {
            field: found,
            root_present,
        })
    }

    /// Which of these processes have an accessibility tree. Read the registry once,
    /// since several windows can share a process and several processes can share a class.
    pub(crate) async fn applications_present(
        &self,
        pids: &HashSet<u32>,
    ) -> PlatformResult<HashSet<u32>> {
        let registry = AccessibleProxy::builder(&self.bus)
            .destination("org.a11y.atspi.Registry")
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?;
        let daemon = DBusProxy::new(&self.bus).await.map_err(unavailable)?;
        let roots = registry.get_children().await.map_err(unavailable)?;
        let mut present = HashSet::new();
        for root in roots {
            let Some(name) = root.name() else { continue };
            let Ok(pid) = daemon
                .get_connection_unix_process_id(name.clone().into())
                .await
            else {
                continue;
            };
            if !pids.contains(&pid) || present.contains(&pid) {
                continue;
            }
            let Ok(node) = self.accessible(&root).await else {
                continue;
            };
            let Ok(children) = node.get_children().await else {
                continue;
            };
            if children.iter().any(|child| !child.is_null()) {
                present.insert(pid);
            }
        }
        Ok(present)
    }

    async fn find_field(
        &self,
        root: &ObjectRefOwned,
        window: ObjectRefOwned,
    ) -> PlatformResult<Option<Field>> {
        if let Some(found) = self.find_field_via_collection(root, &window).await? {
            return Ok(found);
        }
        let mut queue = vec![(window.clone(), false)];
        let mut visited = 0;
        while let Some((object, password_ancestor)) = queue.pop() {
            visited += 1;
            if visited > MAX_TREE_NODES {
                return Err(PlatformError::Unavailable);
            }
            if object.name() != root.name() || object.is_null() {
                continue;
            }
            let accessible = self.accessible(&object).await?;
            let role = accessible.get_role().await.map_err(unavailable)?;
            let is_password = password_ancestor || role == Role::PasswordText;
            let states = accessible.get_state().await.map_err(unavailable)?;
            if states.contains(State::Focused) {
                let toolkit = if is_password {
                    Some(Toolkit::Other)
                } else {
                    self.editable_toolkit(root, &accessible, role, states)
                        .await?
                };
                if let Some(toolkit) = toolkit {
                    let focus_owner = object.clone();
                    let (active, blocks) =
                        self.field_nodes(root, object, toolkit, is_password).await?;
                    return Ok(Some(Field {
                        object: active,
                        focus_owner,
                        blocks,
                        root: root.clone(),
                        window,
                        is_password,
                        toolkit,
                    }));
                }
            }
            let children = accessible.get_children().await.map_err(unavailable)?;
            queue.extend(children.into_iter().rev().map(|child| (child, is_password)));
        }
        Ok(None)
    }

    /// Ask the window's AT-SPI `Collection` interface for `State::Focused` nodes in one
    /// round trip. Chromium and Electron apps (Slack, Discord, T3 Code, Notion) routinely
    /// exceed `MAX_TREE_NODES` in chat/document views, so `Collection` finds the focused
    /// composer in ~20 ms without walking thousands of message nodes.
    ///
    /// Returns `Ok(Some(field_or_none))` when `Collection` answered with focused node(s)
    /// (so no DFS fallback is needed), or `Ok(None)` to fall back to DFS when `Collection`
    /// is unsupported, failed, or returned no matches.
    async fn find_field_via_collection(
        &self,
        root: &ObjectRefOwned,
        window: &ObjectRefOwned,
    ) -> PlatformResult<Option<Option<Field>>> {
        let Ok(win_acc) = self.accessible(window).await else {
            return Ok(None);
        };
        let Ok(ifaces) = win_acc.get_interfaces().await else {
            return Ok(None);
        };
        if !ifaces.contains(Interface::Collection) {
            return Ok(None);
        }
        let Some(dest) = window.name() else {
            return Ok(None);
        };
        let Ok(collection) = CollectionProxy::builder(&self.bus)
            .destination(dest.clone())
            .and_then(|builder| builder.path(window.path().clone()))
        else {
            return Ok(None);
        };
        let Ok(collection) = collection
            .cache_properties(CacheProperties::No)
            .build()
            .await
        else {
            return Ok(None);
        };
        let rule = ObjectMatchRule::builder()
            .states([State::Focused], MatchType::All)
            .attributes(HashMap::new(), MatchType::All)
            .roles(&[], MatchType::All)
            .interfaces(InterfaceSet::empty(), MatchType::All)
            .invert(false)
            .build();
        let Ok(matches) = collection
            .get_matches(rule, SortOrder::Canonical, MAX_COLLECTION_MATCHES, true)
            .await
        else {
            return Ok(None);
        };
        if matches.is_empty() {
            return Ok(None);
        }
        for object in matches {
            if object.is_null() || object.name() != root.name() {
                continue;
            }
            let Ok(accessible) = self.accessible(&object).await else {
                continue;
            };
            let Ok(states) = accessible.get_state().await else {
                continue;
            };
            if !states.contains(State::Focused) {
                continue;
            }
            let Some(password_ancestor) = self.window_ancestry(&object, window, root).await else {
                continue;
            };
            let Ok(role) = accessible.get_role().await else {
                continue;
            };
            let is_password = password_ancestor || role == Role::PasswordText;
            let toolkit = if is_password {
                Some(Toolkit::Other)
            } else {
                self.editable_toolkit(root, &accessible, role, states)
                    .await?
            };
            if let Some(toolkit) = toolkit {
                let focus_owner = object.clone();
                let (active, blocks) = self.field_nodes(root, object, toolkit, is_password).await?;
                return Ok(Some(Some(Field {
                    object: active,
                    focus_owner,
                    blocks,
                    root: root.clone(),
                    window: window.clone(),
                    is_password,
                    toolkit,
                })));
            }
        }
        Ok(Some(None))
    }

    /// Walk `object`'s ancestors up to `window`. Returns `Some(has_password_ancestor)` if
    /// `window` is reached within `MAX_TREE_NODES` hops, or `None` if detached.
    async fn window_ancestry(
        &self,
        object: &ObjectRefOwned,
        window: &ObjectRefOwned,
        root: &ObjectRefOwned,
    ) -> Option<bool> {
        let mut current = object.clone();
        let mut password_ancestor = false;
        for _ in 0..MAX_TREE_NODES {
            if current == *window {
                return Some(password_ancestor);
            }
            if current.is_null() || current.name() != root.name() {
                return None;
            }
            let node = self.accessible(&current).await.ok()?;
            let role = node.get_role().await.ok()?;
            if matches!(role, Role::Invalid | Role::Unknown) {
                return None;
            }
            if role == Role::PasswordText {
                password_ancestor = true;
            }
            let parent = node.parent().await.ok()?;
            if parent == current {
                return None;
            }
            current = parent;
        }
        None
    }

    async fn editable_toolkit(
        &self,
        root: &ObjectRefOwned,
        accessible: &AccessibleProxy<'_>,
        role: Role,
        states: atspi_proxies::common::StateSet,
    ) -> PlatformResult<Option<Toolkit>> {
        let editable = states.contains(State::Editable);
        if states.contains(State::ReadOnly) || (!editable && role != Role::Text) {
            return Ok(None);
        }
        let interfaces = accessible.get_interfaces().await.map_err(unavailable)?;
        if !interfaces.contains(Interface::Text)
            || !(editable || interfaces.contains(Interface::EditableText))
        {
            return Ok(None);
        }
        let toolkit = self.toolkit(root).await.unwrap_or(Toolkit::Other);
        // Qt Quick can expose EditableText without the Editable state.
        Ok((editable || toolkit == Toolkit::Qt6).then_some(toolkit))
    }

    async fn field_nodes(
        &self,
        root: &ObjectRefOwned,
        object: ObjectRefOwned,
        toolkit: Toolkit,
        is_password: bool,
    ) -> PlatformResult<(ObjectRefOwned, Vec<ObjectRefOwned>)> {
        if is_password {
            return Ok((object, Vec::new()));
        }
        if toolkit == Toolkit::Chromium {
            let blocks = self.chromium_blocks(root, &object).await?;
            if !blocks.is_empty() {
                return Ok((object, blocks));
            }
        }
        Ok((
            self.descend_active_block(root, object, None).await?,
            Vec::new(),
        ))
    }

    /// Rich `contenteditable` editors (ProseMirror, Lexical, TipTap, Slate) put `State::Focused`
    /// on the outer `entry` whose AT-SPI text is only `U+FFFC` placeholders (one per `<p>` or
    /// `<div>` block), while the actual text and caret live in an editable child node.
    /// Descend to that active child with its own bounded `MAX_DESCEND_NODES` budget.
    async fn descend_active_block(
        &self,
        root: &ObjectRefOwned,
        mut current: ObjectRefOwned,
        expected: Option<&ObjectRefOwned>,
    ) -> PlatformResult<ObjectRefOwned> {
        let mut visited = 0;
        while visited < MAX_DESCEND_NODES {
            let Ok(text) = self.text_for(&current).await else {
                break;
            };
            let Ok(count) = text.character_count().await else {
                break;
            };
            if count <= 0 {
                break;
            }
            let caret = text.caret_offset().await.unwrap_or(-1);
            let (sample, sample_start) = if count <= 4096 {
                (text.get_text(0, count).await.ok(), 0)
            } else {
                let center = caret.clamp(0, count);
                let start = (center - 32).max(0);
                let end = (center + 32).min(count);
                (text.get_text(start, end).await.ok(), start)
            };
            let Some(sample) = sample.as_deref() else {
                break;
            };
            if !is_embedded_container_text(sample) {
                break;
            }
            let selection = text_selection(&text).await.ok().flatten();
            if let Some((start, end)) = selection
                && (end - start).abs() > 1
            {
                // Selection spans multiple embedded block children; do not pick just one.
                break;
            }
            let children = self
                .accessible(&current)
                .await?
                .get_children()
                .await
                .map_err(unavailable)?;
            if children.is_empty() {
                break;
            }
            let hint = selection
                .map(|(start, end)| start.min(end))
                .unwrap_or(caret);
            let child_hint = embedded_object_index(sample, sample_start, hint);
            let mut next = None;
            for candidate in hinted_child_indices(child_hint, children.len()) {
                if visited >= MAX_DESCEND_NODES {
                    break;
                }
                visited += 1;
                if let Ok(Some(_)) = self.child_active_state(root, &children[candidate]).await {
                    next = Some(children[candidate].clone());
                    break;
                }
            }
            if next.is_none() {
                let mut selected = Vec::new();
                let mut careted = Vec::new();
                let mut truncated = false;
                for child in &children {
                    if visited >= MAX_DESCEND_NODES {
                        truncated = true;
                        break;
                    }
                    visited += 1;
                    let Ok(state) = self.child_active_state(root, child).await else {
                        continue;
                    };
                    match state {
                        Some(ActiveChild::Selected) => {
                            selected.push(child.clone());
                            if selected.len() > 1 {
                                break;
                            }
                        }
                        Some(ActiveChild::Careted) => careted.push(child.clone()),
                        None => {}
                    }
                }
                if !truncated {
                    if selected.len() == 1 {
                        next = selected.pop();
                    } else if selected.is_empty() && careted.len() == 1 {
                        next = careted.pop();
                    }
                }
            }
            let Some(child) = next else { break };
            // The next iteration samples text. During validation only follow
            // the path to the saved block, even if a sibling has the caret.
            if let Some(expected) = expected
                && child != *expected
                && self.window_ancestry(expected, &child, root).await != Some(false)
            {
                return Err(PlatformError::Changed);
            }
            current = child;
        }
        Ok(current)
    }

    async fn child_active_state(
        &self,
        root: &ObjectRefOwned,
        child: &ObjectRefOwned,
    ) -> PlatformResult<Option<ActiveChild>> {
        if child.is_null() || child.name() != root.name() {
            return Ok(None);
        }
        let accessible = self.accessible(child).await?;
        let role = accessible.get_role().await.map_err(unavailable)?;
        if matches!(role, Role::PasswordText | Role::Invalid | Role::Unknown) {
            return Ok(None);
        }
        let states = accessible.get_state().await.map_err(unavailable)?;
        if !states.contains(State::Editable) || states.contains(State::ReadOnly) {
            return Ok(None);
        }
        let interfaces = accessible.get_interfaces().await.map_err(unavailable)?;
        if !interfaces.contains(Interface::Text) {
            return Ok(None);
        }
        let text = self.text_for(child).await?;
        if text_selection(&text).await.ok().flatten().is_some() {
            return Ok(Some(ActiveChild::Selected));
        }
        if text.caret_offset().await.is_ok_and(|caret| caret >= 0) {
            return Ok(Some(ActiveChild::Careted));
        }
        Ok(None)
    }

    pub(crate) async fn is_setup_shortcut_practice(&self, field: &Field) -> bool {
        if field.is_password || field.object != field.focus_owner {
            return false;
        }
        let Ok(accessible) = self.accessible(&field.object).await else {
            return false;
        };
        accessible
            .accessible_id()
            .await
            .is_ok_and(|id| id == gram_core::SETUP_SHORTCUT_PRACTICE_FIELD)
    }

    /// Only a new Fix may update the saved editor's paragraph list.
    pub(crate) async fn refresh_blocks(
        &self,
        field: &Field,
    ) -> PlatformResult<Vec<ObjectRefOwned>> {
        self.validate_metadata(field).await?;
        if field.toolkit != Toolkit::Chromium || field.object != field.focus_owner {
            return Ok(Vec::new());
        }
        let blocks = self.chromium_blocks(&field.root, &field.object).await?;
        if blocks.is_empty() && !field.blocks.is_empty() {
            // Removing paragraphs can leave a plain editor. Reject a switch
            // to a child editor before reading any of that child's text.
            self.descend_active_block(&field.root, field.object.clone(), Some(&field.object))
                .await?;
        }
        Ok(blocks)
    }

    pub(crate) async fn validate(&self, field: &Field) -> PlatformResult<()> {
        self.validate_metadata(field).await?;
        if field.object != field.focus_owner {
            let text = self.text(field).await?;
            let has_selection = text_selection(&text).await?.is_some();
            let has_caret = text.caret_offset().await.is_ok_and(|caret| caret >= 0);
            if !has_selection && !has_caret {
                return Err(PlatformError::Changed);
            }
            // Confirm the focused container still resolves to this exact active block.
            let active = self
                .descend_active_block(&field.root, field.focus_owner.clone(), Some(&field.object))
                .await?;
            if active != field.object {
                return Err(PlatformError::Changed);
            }
        }
        Ok(())
    }

    /// Validate the stored editor and its ancestry without reading text or
    /// selection. The guarded read still checks the exact active block.
    pub(crate) async fn validate_metadata(&self, field: &Field) -> PlatformResult<()> {
        if field.is_password {
            return Err(PlatformError::AccessDenied);
        }
        let accessible = self.accessible(&field.object).await?;
        let states = accessible.get_state().await.map_err(unavailable)?;
        let descended = field.object != field.focus_owner;
        if (!descended && !states.contains(State::Focused)) || states.contains(State::ReadOnly) {
            return Err(PlatformError::Changed);
        }
        if !(states.contains(State::Editable)
            || field.toolkit == Toolkit::Qt6
                && accessible.get_role().await.map_err(unavailable)? == Role::Text
                && accessible
                    .get_interfaces()
                    .await
                    .map_err(unavailable)?
                    .contains(Interface::EditableText))
        {
            return Err(PlatformError::Changed);
        }
        if descended {
            let owner_states = self
                .accessible(&field.focus_owner)
                .await?
                .get_state()
                .await
                .map_err(unavailable)?;
            if !owner_states.contains(State::Focused) || owner_states.contains(State::ReadOnly) {
                return Err(PlatformError::Changed);
            }
        }

        // Prove the current path to the application root before a guarded read.
        let mut object = field.object.clone();
        let mut reached_window = false;
        let mut reached_focus_owner = !descended;
        for _ in 0..MAX_TREE_NODES {
            if object.is_null() || object.name() != field.root.name() {
                return Err(PlatformError::AccessDenied);
            }
            let node = self.accessible(&object).await?;
            let role = node.get_role().await.map_err(unavailable)?;
            if matches!(role, Role::PasswordText | Role::Invalid | Role::Unknown) {
                return Err(PlatformError::AccessDenied);
            }
            if object == field.focus_owner {
                reached_focus_owner = true;
            }
            if object == field.window {
                let active = node
                    .get_state()
                    .await
                    .map_err(unavailable)?
                    .contains(State::Active);
                if !active {
                    return Err(PlatformError::Changed);
                }
                reached_window = true;
            }
            if object == field.root {
                return if reached_window && reached_focus_owner && role == Role::Application {
                    Ok(())
                } else {
                    Err(PlatformError::AccessDenied)
                };
            }
            let parent = node.parent().await.map_err(unavailable)?;
            if parent == object {
                break;
            }
            object = parent;
        }
        Err(PlatformError::AccessDenied)
    }

    /// Where the field is in its window, in logical pixels.
    ///
    /// `scale` is the window's output scale. Chromium measures web content in
    /// device pixels and Gecko measures character extents the same way, while
    /// everything else in a window is logical, so those are divided by it.
    pub(crate) async fn view(&self, field: &Field, scale: f64) -> PlatformResult<FieldView> {
        let states = self
            .accessible(&field.object)
            .await?
            .get_state()
            .await
            .map_err(unavailable)?;
        let chromium = field.toolkit == Toolkit::Chromium;

        // Qt 5's Window coordinates can start at a dock widget and inflate its
        // child's height. Use one origin for the field, its clips and the caret.
        let qt_origin = if field.toolkit == Toolkit::Qt5 {
            self.extents_at(&field.window, CoordType::Screen)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let extents = |rect: ScreenRect| relative_to(rect, qt_origin);

        // The chain from the field's parent up to its window.
        let mut chain = Vec::new();
        let mut object = field.object.clone();
        for _ in 0..MAX_TREE_NODES {
            let parent = self
                .accessible(&object)
                .await?
                .parent()
                .await
                .map_err(unavailable)?;
            if parent == object || parent.is_null() || parent == field.root {
                break;
            }
            object = parent;
            let role = self
                .accessible(&object)
                .await?
                .get_role()
                .await
                .map_err(unavailable)?;
            let coordinates = if qt_origin.is_some() {
                CoordType::Screen
            } else {
                CoordType::Window
            };
            chain.push((
                role,
                self.extents_at(&object, coordinates).await?.map(extents),
            ));
            if object == field.window {
                break;
            }
        }
        // Web content, from the page document down, is in device pixels.
        let document = chromium
            .then(|| {
                chain
                    .iter()
                    .position(|(role, _)| *role == Role::DocumentWeb)
            })
            .flatten();
        let logical = |rect: ScreenRect, device: bool| {
            if device {
                ScreenRect {
                    x: rect.x / scale,
                    y: rect.y / scale,
                    width: rect.width / scale,
                    height: rect.height / scale,
                }
            } else {
                rect
            }
        };
        // Character extents are relative to the root web frame, even when the
        // field is in an iframe. Use the outermost document's window extents.
        let chromium_viewport = document
            .and_then(|index| {
                chain[index..]
                    .iter()
                    .rfind(|(role, _)| *role == Role::DocumentWeb)
            })
            .and_then(|(_, rect)| *rect)
            .map(|rect| logical(rect, true));

        let window_bounds = self.extents_at(&field.object, CoordType::Window).await;
        let screen_bounds = if qt_origin.is_some() {
            self.extents_at(&field.object, CoordType::Screen)
                .await
                .ok()
                .flatten()
                .map(extents)
        } else {
            None
        };
        let corrected_bounds = screen_bounds.is_some()
            && window_bounds.as_ref().ok().copied().flatten() != screen_bounds;
        let bounds = match screen_bounds {
            Some(rect) => Some(rect),
            None => window_bounds?,
        }
        .map(|rect| logical(rect, document.is_some()));
        let mut clips = Vec::new();
        for (index, (role, rect)) in chain.iter().enumerate() {
            let Some(rect) = *rect else { continue };
            let device = document.is_some_and(|document| index <= document);
            let rect = logical(rect, device);
            // Chromium shows a scrolling box as a plain section, so inside the
            // page any ancestor that overlaps the field may clip it.
            let inside_page = document.is_some_and(|document| index < document);
            if matches!(role, Role::ScrollPane | Role::Viewport)
                || inside_page && bounds.is_some_and(|bounds| bounds.intersection(rect).is_some())
            {
                clips.push(rect);
            }
        }
        Ok(FieldView {
            bounds,
            qt_origin: qt_origin.filter(|_| screen_bounds.is_some()),
            chromium_viewport,
            corrected_bounds,
            showing: states.contains(State::Showing),
            clips,
        })
    }

    async fn extents_at(
        &self,
        object: &ObjectRefOwned,
        coordinates: CoordType,
    ) -> PlatformResult<Option<ScreenRect>> {
        let component = ComponentProxy::builder(&self.bus)
            .destination(object.name().ok_or(PlatformError::Unavailable)?.clone())
            .map_err(unavailable)?
            .path(object.path().clone())
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?;
        let (x, y, width, height) = component
            .get_extents(coordinates)
            .await
            .map_err(unavailable)?;
        Ok((width > 0 && height > 0).then_some(ScreenRect {
            x: x.into(),
            y: y.into(),
            width: width.into(),
            height: height.into(),
        }))
    }

    /// A thin rectangle at the caret in logical window coordinates. Apps
    /// without character extents (GTK4 entries) and empty fields report none.
    pub(crate) async fn caret_rect(
        &self,
        field: &Field,
        scale: f64,
        view: &FieldView,
    ) -> PlatformResult<Option<ScreenRect>> {
        let chromium = field.toolkit == Toolkit::Chromium;
        if chromium && view.chromium_viewport.is_none() {
            return Ok(None);
        }
        let text = if field.blocks.is_empty() {
            self.text(field).await?
        } else {
            // The outer editor's offsets refer to whole paragraph placeholders.
            let block = self
                .descend_active_block(&field.root, field.object.clone(), None)
                .await?;
            if block == field.object {
                return Ok(None);
            }
            self.text_for(&block).await?
        };
        let (Ok(offset), Ok(count)) = (text.caret_offset().await, text.character_count().await)
        else {
            return Ok(None);
        };
        if chromium && !(0..=count).contains(&offset) {
            return Ok(None);
        }
        // The caret sits on the left edge of the next character, or on the
        // right edge of the last one at the end of the text.
        let (character, at_right) = if offset < count {
            (offset, false)
        } else {
            (offset - 1, true)
        };
        if character < 0 {
            return Ok(None);
        }
        if chromium
            && !text
                .get_text(character, character + 1)
                .await
                .is_ok_and(|text| !text.is_empty() && text != "\u{fffc}")
        {
            // An unresolved embedded object has bounds for the whole object.
            return Ok(None);
        }
        let coordinates = if view.qt_origin.is_some() {
            CoordType::Screen
        } else {
            CoordType::Window
        };
        // Gecko answers its first query for a freshly focused field with an
        // empty rectangle. Ask again before giving up.
        for attempt in 0..CARET_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let Ok((x, y, width, height)) =
                text.get_character_extents(character, coordinates).await
            else {
                return Ok(None);
            };
            if height > 0
                && width >= 0
                && (chromium || view.qt_origin.is_some() || x >= 0 && y >= 0)
            {
                // Chromium web frames and Gecko report these in device pixels.
                let divisor = if chromium || field.toolkit == Toolkit::Gecko {
                    scale
                } else {
                    1.0
                };
                let mut caret = relative_to(
                    ScreenRect {
                        x: (f64::from(x) + if at_right { f64::from(width) } else { 0.0 }) / divisor,
                        y: f64::from(y) / divisor,
                        width: 1.0,
                        height: f64::from(height) / divisor,
                    },
                    view.qt_origin,
                );
                if let Some(viewport) = view.chromium_viewport {
                    caret.x += viewport.x;
                    caret.y += viewport.y;
                    let Some(caret) = caret.intersection(viewport) else {
                        return Ok(None);
                    };
                    // Character extents can refer to a line hidden by a scroller.
                    return Ok(view
                        .clips
                        .iter()
                        .try_fold(caret, |caret, &clip| caret.intersection(clip)));
                }
                return Ok(Some(caret));
            }
        }
        Ok(None)
    }

    pub(crate) async fn snapshot(
        &self,
        field: &Field,
        record_caret: bool,
        max_units: Option<usize>,
    ) -> PlatformResult<TextSnapshot> {
        let proxy = self.text(field).await?;
        let first_caret = if record_caret {
            proxy.caret_offset().await.ok()
        } else {
            None
        };
        let selection = text_selection(&proxy).await?;
        let (text, offsets) = read_text_with_offsets(&proxy, field.toolkit, max_units).await?;
        let selection = selection
            .map(|(start, end)| {
                Ok(offsets.byte(&text, start.min(end))?..offsets.byte(&text, start.max(end))?)
            })
            .transpose()?
            .filter(|range| !range.is_empty());
        let caret = if let Some(first) = first_caret
            && offsets.byte(&text, first).is_ok()
            && proxy.caret_offset().await.ok() == Some(first)
        {
            usize::try_from(first).ok()
        } else {
            None
        };
        Ok(TextSnapshot {
            text,
            start: 0,
            selection,
            caret,
            truncated: false,
        })
    }

    /// The toolkit the field's application reports on its AT-SPI root, such as `gtk` or
    /// `Chromium`.
    pub(crate) async fn toolkit_name(&self, field: &Field) -> PlatformResult<String> {
        ApplicationProxy::builder(&self.bus)
            .destination(field.root.name().ok_or(PlatformError::Unavailable)?.clone())
            .map_err(unavailable)?
            .path(field.root.path().clone())
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?
            .toolkit_name()
            .await
            .map_err(unavailable)
    }

    pub(crate) async fn editable_field(&self, field: &Field) -> PlatformResult<EditableField<'_>> {
        let accessible = self.accessible(&field.object).await?;
        let states = accessible.get_state().await.map_err(unavailable)?;
        if states.contains(State::ReadOnly) {
            return Err(PlatformError::Unsupported);
        }
        let qt = field.toolkit == Toolkit::Qt6;
        let offsets = match field.toolkit {
            Toolkit::Qt5 | Toolkit::Qt6 | Toolkit::Gecko => TextOffsets::Utf16,
            Toolkit::Gtk | Toolkit::Rune => TextOffsets::Characters,
            Toolkit::Chromium | Toolkit::Other => return Err(PlatformError::Unsupported),
        };
        let interfaces = accessible.get_interfaces().await.map_err(unavailable)?;
        // Qt 6 can dispatch EditableText methods for some editable controls
        // that omit the interface from GetInterfaces.
        if !qt && !interfaces.contains(Interface::EditableText) {
            return Err(PlatformError::Unsupported);
        }
        // Qt Quick omits MultiLine on TextArea and SingleLine on TextField.
        // For those Qt text controls, defer to the widget's own constraints.
        let multiline = states.contains(State::MultiLine)
            || qt
                && !states.contains(State::SingleLine)
                && interfaces.contains(Interface::EditableText)
                && accessible.get_role().await.map_err(unavailable)? == Role::Text;
        let line_mode = if multiline {
            LineMode::Multi
        } else {
            let owner = if field.toolkit == Toolkit::Gecko && field.object != field.focus_owner {
                Some(
                    self.accessible(&field.focus_owner)
                        .await?
                        .get_state()
                        .await
                        .map_err(unavailable)?,
                )
            } else {
                None
            };
            child_line_mode(field.toolkit, states, owner)
        };
        let proxy = EditableTextProxy::builder(&self.bus)
            .destination(
                field
                    .object
                    .name()
                    .ok_or(PlatformError::Unavailable)?
                    .clone(),
            )
            .map_err(unavailable)?
            .path(field.object.path().clone())
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?;
        Ok(EditableField {
            proxy,
            line_mode,
            offsets,
            asynchronous: matches!(field.toolkit, Toolkit::Gecko | Toolkit::Rune),
            in_place: field.toolkit == Toolkit::Gtk && multiline,
        })
    }

    pub(crate) async fn text(&self, field: &Field) -> PlatformResult<TextProxy<'_>> {
        self.text_for(&field.object).await
    }

    async fn text_for(&self, object: &ObjectRefOwned) -> PlatformResult<TextProxy<'_>> {
        TextProxy::builder(&self.bus)
            .destination(object.name().ok_or(PlatformError::Unavailable)?.clone())
            .map_err(unavailable)?
            .path(object.path().clone())
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)
    }

    async fn toolkit(&self, root: &ObjectRefOwned) -> PlatformResult<Toolkit> {
        let app = ApplicationProxy::builder(&self.bus)
            .destination(root.name().ok_or(PlatformError::Unavailable)?.clone())
            .map_err(unavailable)?
            .path(root.path().clone())
            .map_err(unavailable)?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)?;
        let name = app.toolkit_name().await.map_err(unavailable)?;
        let version = if name.eq_ignore_ascii_case("qt") {
            app.version().await.map_err(unavailable)?
        } else {
            String::new()
        };
        Ok(classify_toolkit(&name, &version))
    }

    async fn accessible(&self, object: &ObjectRefOwned) -> PlatformResult<AccessibleProxy<'_>> {
        AccessibleProxy::builder(&self.bus)
            .destination(object.name().ok_or(PlatformError::Unavailable)?.clone())
            .map_err(unavailable)?
            .path(object.path().clone())
            .map_err(unavailable)?
            // GetAll can return a field's value through its accessible name.
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(unavailable)
    }
}

fn relative_to(mut rect: ScreenRect, origin: Option<ScreenRect>) -> ScreenRect {
    if let Some(origin) = origin {
        rect.x -= origin.x;
        rect.y -= origin.y;
    }
    rect
}

/// Chromium accepts a collapsed selection for a caret. SetCaretOffset can
/// move focus out of the editor when the paragraph contains a focusable object.
async fn select(proxy: &TextProxy<'_>, range: Range<usize>) -> PlatformResult<()> {
    let offset = |value: usize| i32::try_from(value).map_err(|_| PlatformError::InvalidRange);
    let (start, end) = (offset(range.start)?, offset(range.end)?);
    let done = proxy
        .set_selection(0, start, end)
        .await
        .map_err(unavailable)?;
    done.then_some(()).ok_or(PlatformError::Unsupported)
}

async fn read_range(proxy: &TextProxy<'_>, range: Range<usize>) -> PlatformResult<String> {
    let start = i32::try_from(range.start).map_err(|_| PlatformError::InvalidRange)?;
    let end = i32::try_from(range.end).map_err(|_| PlatformError::InvalidRange)?;
    proxy.get_text(start, end).await.map_err(unavailable)
}

pub(crate) async fn read_text(proxy: &TextProxy<'_>, field: &Field) -> PlatformResult<String> {
    read_text_with_offsets(proxy, field.toolkit, None)
        .await
        .map(|(text, _)| text)
}

async fn read_text_with_offsets(
    proxy: &TextProxy<'_>,
    toolkit: Toolkit,
    max_units: Option<usize>,
) -> PlatformResult<(String, TextOffsets)> {
    let count = proxy.character_count().await.map_err(unavailable)?;
    if count < 0 {
        return Err(PlatformError::InvalidRange);
    }
    // A typing hint must not fetch a large document on every text change.
    if max_units.is_some_and(|limit| count as usize > limit) {
        return Err(PlatformError::Unsupported);
    }
    let mut text = proxy.get_text(0, count).await.map_err(unavailable)?;
    // Qt text documents can return QTextCursor's paragraph separators in place of
    // newlines. Both count as one UTF-16 unit.
    if matches!(toolkit, Toolkit::Qt5 | Toolkit::Qt6) && text.contains('\u{2029}') {
        text = text.replace('\u{2029}', "\n");
    }
    // GTK counts Unicode characters. Firefox and Qt count UTF-16 units.
    for offsets in [TextOffsets::Characters, TextOffsets::Utf16] {
        if offsets.count(&text)? == count {
            return Ok((text, offsets));
        }
    }
    Err(PlatformError::Changed)
}

pub(crate) async fn text_selection(proxy: &TextProxy<'_>) -> PlatformResult<Option<(i32, i32)>> {
    if !has_text_selection(proxy).await? {
        return Ok(None);
    }
    proxy.get_selection(0).await.map(Some).map_err(unavailable)
}

async fn has_text_selection(proxy: &TextProxy<'_>) -> PlatformResult<bool> {
    // The generated proxy spells this member GetNselections. The
    // AT-SPI interface (and GTK) use a capital S.
    match proxy
        .inner()
        .call::<_, _, i32>("GetNSelections", &())
        .await
        .map_err(unavailable)?
    {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(PlatformError::Unsupported),
    }
}

fn classify_toolkit(name: &str, version: &str) -> Toolkit {
    match name.to_ascii_lowercase().as_str() {
        "gtk" => Toolkit::Gtk,
        "qt" if version.starts_with("6.") => Toolkit::Qt6,
        "qt" if version.starts_with("5.") => Toolkit::Qt5,
        "gecko" => Toolkit::Gecko,
        "rune" => Toolkit::Rune,
        "chromium" => Toolkit::Chromium,
        _ => Toolkit::Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveChild {
    Selected,
    Careted,
}

fn is_embedded_container_text(text: &str) -> bool {
    text.contains('\u{fffc}')
        && text.chars().all(|ch| {
            matches!(
                ch,
                '\u{fffc}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'
            ) || ch.is_whitespace()
        })
}

/// Convert a character offset in a container's text into an embedded-child index by
/// counting only `U+FFFC` placeholders before `offset` (ignoring intervening whitespace).
/// Falls back to `offset` when `sample` does not start at character 0.
fn embedded_object_index(sample: &str, sample_start: i32, offset: i32) -> i32 {
    if offset < 0 {
        return -1;
    }
    if sample_start != 0 {
        return offset;
    }
    let count = sample
        .chars()
        .take(offset as usize)
        .filter(|&ch| ch == '\u{fffc}')
        .count();
    i32::try_from(count).unwrap_or(i32::MAX)
}

fn hinted_child_indices(hint: i32, child_count: usize) -> Vec<usize> {
    let mut indices = Vec::with_capacity(2);
    if let Ok(index) = usize::try_from(hint) {
        if index < child_count {
            indices.push(index);
        }
        if index > 0 && index <= child_count {
            let prev = index - 1;
            if !indices.contains(&prev) {
                indices.push(prev);
            }
        }
    }
    indices
}

pub(crate) fn unavailable<E>(_: E) -> PlatformError {
    PlatformError::Unavailable
}

#[cfg(test)]
mod tests {
    use super::{
        LineMode, State, StateSet, Toolkit, child_line_mode, classify_toolkit,
        embedded_object_index, hinted_child_indices, is_embedded_container_text,
    };

    #[test]
    fn only_a_gecko_child_of_a_multiline_owner_can_preserve_breaks() {
        let child = State::Editable.into();
        let multi = Some(StateSet::new(State::Focused | State::MultiLine));
        assert_eq!(
            child_line_mode(Toolkit::Gecko, child, multi),
            LineMode::Preserve
        );
        assert_eq!(
            child_line_mode(Toolkit::Gecko, State::SingleLine.into(), multi),
            LineMode::Single
        );
        assert_eq!(
            child_line_mode(Toolkit::Qt5, child, multi),
            LineMode::Single
        );
        for owner in [
            None,
            Some(State::Focused.into()),
            Some(StateSet::new(State::Focused | State::SingleLine)),
            Some(State::MultiLine.into()),
        ] {
            assert_eq!(
                child_line_mode(Toolkit::Gecko, child, owner),
                LineMode::Single
            );
        }
    }

    #[test]
    fn classify_toolkit_recognizes_qt5_and_qt6() {
        assert_eq!(classify_toolkit("Qt", "5.15.19"), Toolkit::Qt5);
        assert_eq!(classify_toolkit("qt", "6.8.1"), Toolkit::Qt6);
        assert_eq!(classify_toolkit("Qt", "4.8.7"), Toolkit::Other);
        assert_eq!(classify_toolkit("gtk", ""), Toolkit::Gtk);
        assert_eq!(classify_toolkit("Gecko", ""), Toolkit::Gecko);
        assert_eq!(classify_toolkit("Chromium", ""), Toolkit::Chromium);
        assert_eq!(classify_toolkit("Rune", ""), Toolkit::Rune);
    }

    #[test]
    fn embedded_container_text_distinguishes_block_wrappers_from_inline_rich_text() {
        assert!(is_embedded_container_text("\u{fffc}"));
        assert!(is_embedded_container_text("\u{fffc}\u{fffc}"));
        assert!(is_embedded_container_text("\u{fffc}\n\u{fffc}"));
        assert!(is_embedded_container_text("\u{fffc}\u{200b}\u{feff}"));
        assert!(!is_embedded_container_text(""));
        assert!(!is_embedded_container_text("   "));
        assert!(!is_embedded_container_text("teh \u{fffc} and recieve it"));
        assert!(!is_embedded_container_text("We was waiting here."));
    }

    #[test]
    fn embedded_object_index_ignores_whitespace_between_placeholders() {
        assert_eq!(embedded_object_index("\u{fffc}\n\u{fffc}", 0, 0), 0);
        assert_eq!(embedded_object_index("\u{fffc}\n\u{fffc}", 0, 2), 1);
        assert_eq!(embedded_object_index("\u{fffc}\n\u{fffc}", 0, 3), 2);
        assert_eq!(embedded_object_index("\u{fffc}\u{fffc}", 0, -1), -1);
    }

    #[test]
    fn hinted_child_indices_covers_direct_and_end_of_container_offsets() {
        assert_eq!(hinted_child_indices(0, 2), vec![0]);
        assert_eq!(hinted_child_indices(1, 2), vec![1, 0]);
        assert_eq!(hinted_child_indices(2, 2), vec![1]);
        assert_eq!(hinted_child_indices(-1, 2), Vec::<usize>::new());
        assert_eq!(hinted_child_indices(5, 2), Vec::<usize>::new());
    }
}
