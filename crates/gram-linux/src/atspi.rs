use std::{collections::HashSet, ops::Range, time::Duration};

use crate::write::TextOffsets;
use atspi_proxies::{
    Interface,
    accessible::AccessibleProxy,
    application::ApplicationProxy,
    bus::BusProxy,
    common::{CoordType, Role, State, object_ref::ObjectRefOwned},
    component::ComponentProxy,
    editable_text::EditableTextProxy,
    text::TextProxy,
};
use gram_core::platform::{PlatformError, PlatformResult, ScreenRect, TextSnapshot};

use crate::chromium::{self, FieldPosition};
use zbus::{Connection, connection::Builder, fdo::DBusProxy, proxy::CacheProperties};

const MAX_TREE_NODES: usize = 1024;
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
    /// False when the app says the field is not on screen, for example scrolled away.
    pub(crate) showing: bool,
    /// Scrolling ancestors whose edges cut the field off.
    pub(crate) clips: Vec<ScreenRect>,
}

pub(crate) struct Field {
    pub(crate) object: ObjectRefOwned,
    pub(crate) root: ObjectRefOwned,
    window: ObjectRefOwned,
    pub(crate) is_password: bool,
    toolkit: Toolkit,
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

pub(crate) struct EditableField<'a> {
    pub(crate) proxy: EditableTextProxy<'a>,
    pub(crate) multiline: bool,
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
    ) -> PlatformResult<gram_core::platform::EventStream<gram_core::Invalidation>> {
        crate::events::watch(open(&self.address).await?).await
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
                    return Ok(Some(Field {
                        object,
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

    pub(crate) async fn validate(&self, field: &Field) -> PlatformResult<()> {
        if field.is_password {
            return Err(PlatformError::AccessDenied);
        }
        let accessible = self.accessible(&field.object).await?;
        let states = accessible.get_state().await.map_err(unavailable)?;
        if !states.contains(State::Focused) || states.contains(State::ReadOnly) {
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

        // Focus discovery is metadata only. Prove the current path to the
        // application root before asking the widget for its text.
        let mut object = field.object.clone();
        let mut reached_window = false;
        for _ in 0..MAX_TREE_NODES {
            if object.is_null() || object.name() != field.root.name() {
                return Err(PlatformError::AccessDenied);
            }
            let node = self.accessible(&object).await?;
            let role = node.get_role().await.map_err(unavailable)?;
            if matches!(role, Role::PasswordText | Role::Invalid | Role::Unknown) {
                return Err(PlatformError::AccessDenied);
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
                return if reached_window && role == Role::Application {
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
            chain.push((role, self.extents(&object).await?));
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

        let bounds = self
            .extents(&field.object)
            .await?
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
            showing: states.contains(State::Showing),
            clips,
        })
    }

    async fn extents(&self, object: &ObjectRefOwned) -> PlatformResult<Option<ScreenRect>> {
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
            .get_extents(CoordType::Window)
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
    ) -> PlatformResult<Option<ScreenRect>> {
        let text = self.text(field).await?;
        let (Ok(offset), Ok(count)) = (text.caret_offset().await, text.character_count().await)
        else {
            return Ok(None);
        };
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
        // Gecko answers its first query for a freshly focused field with an
        // empty rectangle. Ask again before giving up.
        for attempt in 0..CARET_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let Ok((x, y, width, height)) = text
                .get_character_extents(character, CoordType::Window)
                .await
            else {
                return Ok(None);
            };
            if height > 0 && width >= 0 && x >= 0 && y >= 0 {
                // Gecko reports these in device pixels.
                let divisor = if field.toolkit == Toolkit::Gecko {
                    scale
                } else {
                    1.0
                };
                return Ok(Some(ScreenRect {
                    x: f64::from(if at_right { x + width } else { x }) / divisor,
                    y: f64::from(y) / divisor,
                    width: 1.0,
                    height: f64::from(height) / divisor,
                }));
            }
        }
        Ok(None)
    }

    pub(crate) async fn snapshot(&self, field: &Field) -> PlatformResult<TextSnapshot> {
        let proxy = self.text(field).await?;
        let selection = text_selection(&proxy).await?;
        let (text, offsets) = read_text_with_offsets(&proxy, field.toolkit).await?;
        let selection = selection
            .map(|(start, end)| {
                Ok(offsets.byte(&text, start.min(end))?..offsets.byte(&text, start.max(end))?)
            })
            .transpose()?
            .filter(|range| !range.is_empty());
        Ok(TextSnapshot {
            text,
            start: 0,
            selection,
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

    pub(crate) async fn chromium_snapshot(&self, field: &Field) -> PlatformResult<TextSnapshot> {
        let proxy = self.text(field).await?;
        chromium::snapshot(field_position(&proxy).await?, |range| {
            read_range(&proxy, range)
        })
        .await
    }

    pub(crate) async fn field_position(&self, field: &Field) -> PlatformResult<FieldPosition> {
        field_position(&self.text(field).await?).await
    }

    pub(crate) async fn field_range(
        &self,
        field: &Field,
        range: Range<usize>,
    ) -> PlatformResult<String> {
        read_range(&self.text(field).await?, range).await
    }

    /// Select a range of characters, or put the caret there when the range is empty.
    pub(crate) async fn select(&self, field: &Field, range: Range<usize>) -> PlatformResult<()> {
        let proxy = self.text(field).await?;
        let offset = |value: usize| i32::try_from(value).map_err(|_| PlatformError::InvalidRange);
        let (start, end) = (offset(range.start)?, offset(range.end)?);
        let done = if range.is_empty() {
            proxy.set_caret_offset(start).await
        } else {
            proxy.set_selection(0, start, end).await
        }
        .map_err(unavailable)?;
        done.then_some(()).ok_or(PlatformError::Unsupported)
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
            multiline,
            offsets,
            asynchronous: matches!(field.toolkit, Toolkit::Gecko | Toolkit::Rune),
            in_place: field.toolkit == Toolkit::Gtk && multiline,
        })
    }

    pub(crate) async fn text(&self, field: &Field) -> PlatformResult<TextProxy<'_>> {
        TextProxy::builder(&self.bus)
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

async fn field_position(proxy: &TextProxy<'_>) -> PlatformResult<FieldPosition> {
    let selection = if let Some((start, end)) = text_selection(proxy).await? {
        let start = usize::try_from(start).map_err(|_| PlatformError::InvalidRange)?;
        let end = usize::try_from(end).map_err(|_| PlatformError::InvalidRange)?;
        (start != end).then(|| start.min(end)..start.max(end))
    } else {
        None
    };
    let caret = proxy.caret_offset().await.map_err(unavailable)?;
    let count = proxy.character_count().await.map_err(unavailable)?;
    Ok(FieldPosition {
        count: usize::try_from(count).map_err(|_| PlatformError::InvalidRange)?,
        caret: usize::try_from(caret).map_err(|_| PlatformError::InvalidRange)?,
        selection,
    })
}

async fn read_range(proxy: &TextProxy<'_>, range: Range<usize>) -> PlatformResult<String> {
    let start = i32::try_from(range.start).map_err(|_| PlatformError::InvalidRange)?;
    let end = i32::try_from(range.end).map_err(|_| PlatformError::InvalidRange)?;
    proxy.get_text(start, end).await.map_err(unavailable)
}

pub(crate) async fn read_text(proxy: &TextProxy<'_>, field: &Field) -> PlatformResult<String> {
    read_text_with_offsets(proxy, field.toolkit)
        .await
        .map(|(text, _)| text)
}

async fn read_text_with_offsets(
    proxy: &TextProxy<'_>,
    toolkit: Toolkit,
) -> PlatformResult<(String, TextOffsets)> {
    let count = proxy.character_count().await.map_err(unavailable)?;
    if count < 0 {
        return Err(PlatformError::InvalidRange);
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
    // The generated proxy spells this member GetNselections. The
    // AT-SPI interface (and GTK) use a capital S.
    match proxy
        .inner()
        .call::<_, _, i32>("GetNSelections", &())
        .await
        .map_err(unavailable)?
    {
        0 => Ok(None),
        1 => proxy.get_selection(0).await.map(Some).map_err(unavailable),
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

pub(crate) fn unavailable<E>(_: E) -> PlatformError {
    PlatformError::Unavailable
}

#[cfg(test)]
mod tests {
    use super::{Toolkit, classify_toolkit};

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
}
