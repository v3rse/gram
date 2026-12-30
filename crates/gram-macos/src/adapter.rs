//! Platform-independent macOS Accessibility focus, identity, secure-field, text-read,
//! and guarded-replace logic behind the [`AxBackend`] seam.
//!
//! Keeping this logic independent of Apple's frameworks lets every privacy invariant,
//! role/subrole classification rule, ancestry check, UTF-16 selection projection, and
//! guarded write / partial-apply / undo rule run in unit tests on both Linux and macOS CI
//! without requiring an Accessibility grant.

use std::ops::Range;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use gram_core::{
    app_ids_match,
    platform::{
        AppIdentity, FieldGeometry, FieldId, FieldIdentity, Focus, FocusedField, GuardedReplace,
        LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect, TextSnapshot,
    },
};

use crate::{
    editor_access::{self, Activation},
    geometry::{self, Displays},
    offsets,
    watch::WatchHub,
    write,
};

pub use crate::editor_access::EditorAccess;

/// Maximum `AXParent` hops before failing closed on malformed or cyclic trees.
pub const MAX_ANCESTRY_DEPTH: usize = 128;

/// Result of querying a single macOS Accessibility attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttrResult<T> {
    /// Attribute exists and matched the expected CoreFoundation / AX type.
    Value(T),
    /// Attribute is absent or unsupported on this element (`kAXErrorNoValue`,
    /// `kAXErrorAttributeUnsupported`, `kAXErrorNotImplemented`).
    Missing,
    /// Accessibility permission is denied (`kAXErrorAPIDisabled`).
    Denied,
    /// IPC failure, invalid element, timeout, or unexpected value type.
    Error,
}

/// Signed UTF-16 range matching CoreFoundation's `CFRange`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Utf16Range {
    pub location: isize,
    pub length: isize,
}

/// One web-editor key pair. Paste carries the required ownership count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorKey<'a> {
    Text(&'a [u16]),
    Backspace,
    Paste(isize),
    ShiftLeft,
    ShiftRight,
    ShiftOptionUp,
}

/// Process and bundle metadata read from `NSRunningApplication` (no Accessibility calls).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunningApp {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub localized_name: Option<String>,
    pub executable_name: Option<String>,
    /// True for `NSApplicationActivationPolicyRegular` apps (normal windowed GUI apps).
    pub regular: bool,
}

/// Classification of a focused Accessibility element using metadata only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementClass {
    /// Editable, enabled, non-secure text field.
    Editable,
    /// Password or secure field — content attributes must NEVER be read.
    Secure,
    /// Non-text, disabled, or read-only element.
    NotEditable,
}

/// Narrow OS boundary implemented by `sys::SysBackend` on macOS and fakes in tests.
pub trait AxBackend: Send + Sync {
    type Element: Clone + Send + Sync;

    /// Whether Accessibility permission is granted (`AXIsProcessTrusted`).
    fn is_trusted(&self) -> bool;

    /// Whether macOS Secure Event Input is active (`IsSecureEventInputEnabled`).
    fn is_secure_input_enabled(&self) -> bool;

    /// Frontmost application from `NSWorkspace` (must make zero Accessibility calls).
    fn frontmost_app(&self) -> Option<RunningApp>;

    /// Running applications from `NSWorkspace` (must make zero Accessibility calls).
    fn running_apps(&self) -> Vec<RunningApp>;

    /// Query `AXFocusedUIElement` scoped to one application PID.
    fn focused_element(&self, pid: i32) -> AttrResult<Self::Element>;

    /// Query the owning process ID of an element (`AXUIElementGetPid`).
    fn element_pid(&self, element: &Self::Element) -> AttrResult<i32>;

    /// Identity equality for two elements (`CFEqual`).
    fn elements_equal(&self, a: &Self::Element, b: &Self::Element) -> bool;

    /// Metadata-only attribute reads (safe during focus/ancestry checks).
    fn role(&self, element: &Self::Element) -> AttrResult<String>;
    fn subrole(&self, element: &Self::Element) -> AttrResult<String>;
    fn parent(&self, element: &Self::Element) -> AttrResult<Self::Element>;
    fn enabled(&self, element: &Self::Element) -> AttrResult<bool>;
    fn is_value_settable(&self, element: &Self::Element) -> AttrResult<bool>;
    fn is_selected_text_range_settable(&self, element: &Self::Element) -> AttrResult<bool>;
    fn is_selected_text_settable(&self, element: &Self::Element) -> AttrResult<bool>;

    /// Content attribute reads — must ONLY be called after proving focus, non-secure
    /// ancestry, and editability.
    fn value_string(&self, element: &Self::Element) -> AttrResult<String>;
    fn selected_text_range(&self, element: &Self::Element) -> AttrResult<Utf16Range>;

    fn selected_text(&self, _element: &Self::Element) -> AttrResult<String> {
        AttrResult::Missing
    }
    fn string_for_range(&self, _element: &Self::Element, _range: Utf16Range) -> AttrResult<String> {
        AttrResult::Missing
    }

    /// Content and selection writes — must ONLY be called after proving focus, non-secure
    /// ancestry, editability, and snapshot/guard match.
    fn set_selected_text_range(&self, element: &Self::Element, range: Utf16Range)
    -> AttrResult<()>;
    fn set_selected_text(&self, element: &Self::Element, text: &str) -> AttrResult<()>;
    fn set_value_string(&self, element: &Self::Element, text: &str) -> AttrResult<()>;

    fn application_element(&self, _pid: i32) -> Option<Self::Element> {
        None
    }
    fn editor_access(&self, _app: &Self::Element, _attribute: EditorAccess) -> AttrResult<bool> {
        AttrResult::Missing
    }
    fn set_editor_access(
        &self,
        _app: &Self::Element,
        _attribute: EditorAccess,
        _enabled: bool,
    ) -> AttrResult<()> {
        AttrResult::Missing
    }
    fn pasteboard(&self) -> PlatformResult<&dyn crate::pasteboard::Pasteboard> {
        Err(PlatformError::Unsupported)
    }

    /// Send one key to the verified process. Text carries up to 20 UTF-16 units.
    /// Backspace requires a verified nonempty selection. Errors mean no event was posted.
    fn post_editor_key(
        &self,
        _pid: i32,
        _element: &Self::Element,
        _key: EditorKey<'_>,
    ) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }

    // Geometry, in gram's top-down global points (see `geometry`). No text crosses these.
    // The defaults measure nothing, so a backend without geometry fails closed.

    /// `AXPosition` and `AXSize` of an element.
    fn frame(&self, _element: &Self::Element) -> AttrResult<ScreenRect> {
        AttrResult::Missing
    }
    /// The window holding an element (`AXWindow`).
    fn window(&self, _element: &Self::Element) -> AttrResult<Self::Element> {
        AttrResult::Missing
    }
    /// `AXBoundsForRange` for a UTF-16 range of an element. Call only after proving focus,
    /// non-secure ancestry and editability.
    fn bounds_for_range(
        &self,
        _element: &Self::Element,
        _range: Utf16Range,
    ) -> AttrResult<ScreenRect> {
        AttrResult::Missing
    }
    /// Bounds of the app's frontmost normal on-screen window, from the window server
    /// (`CGWindowListCopyWindowInfo`). Must make zero Accessibility calls.
    fn front_window_bounds(&self, _pid: i32) -> Option<ScreenRect> {
        None
    }
    /// The display layout and work areas. Must make zero Accessibility calls.
    fn displays(&self) -> Option<Displays> {
        None
    }
}

/// True when `role` or `subrole` identifies a password or secure input field.
pub fn is_secure_role_or_subrole(role: &str, subrole: Option<&str>) -> bool {
    is_secure_token(role) || subrole.is_some_and(is_secure_token)
}

fn is_secure_token(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.eq_ignore_ascii_case("AXSecureTextField")
        || trimmed.eq_ignore_ascii_case("AXPasswordField")
}

/// True when `role` is a standard macOS editable text input role.
pub fn is_text_input_role(role: &str) -> bool {
    let trimmed = role.trim();
    trimmed.eq_ignore_ascii_case("AXTextField")
        || trimmed.eq_ignore_ascii_case("AXTextArea")
        || trimmed.eq_ignore_ascii_case("AXComboBox")
        || trimmed.eq_ignore_ascii_case("AXSearchField")
}

/// True when `role` is a multiline macOS text area (`AXTextArea`).
pub fn is_multiline_role(role: &str) -> bool {
    role.trim().eq_ignore_ascii_case("AXTextArea")
}

/// Build an [`AppIdentity`] from macOS `NSRunningApplication` metadata.
///
/// Fails closed with [`PlatformError::AccessDenied`] when neither a bundle ID nor an
/// executable name is available, because Blocklist matching requires a stable app ID.
pub fn app_identity(app: &RunningApp) -> PlatformResult<AppIdentity> {
    if app.pid <= 0 {
        return Err(PlatformError::AccessDenied);
    }
    let bundle = app
        .bundle_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let exec = app
        .executable_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_id = bundle.or(exec).ok_or(PlatformError::AccessDenied)?;
    let name = app
        .localized_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(raw_id)
        .to_owned();
    Ok(AppIdentity {
        id: raw_id.to_lowercase(),
        name,
    })
}

/// Deduplicated regular windowed applications for the Blocklist picker.
pub fn open_apps_from(apps: &[RunningApp]) -> Vec<AppIdentity> {
    let mut listed: Vec<AppIdentity> = Vec::new();
    for app in apps.iter().filter(|app| app.regular) {
        let Ok(identity) = app_identity(app) else {
            continue;
        };
        if listed
            .iter()
            .any(|known| app_ids_match(&known.id, &identity.id))
        {
            continue;
        }
        listed.push(identity);
    }
    listed
}

/// Classify `element` using metadata and `AXParent` ancestry only.
///
/// Never reads `AXValue`, `AXSelectedTextRange`, or any other content attribute.
/// Any error that prevents proving the element and its ancestors are non-secure fails
/// closed with [`PlatformError::AccessDenied`].
pub fn classify_element<B: AxBackend>(
    backend: &B,
    element: &B::Element,
    expected_pid: i32,
) -> PlatformResult<ElementClass> {
    classify_element_detail(backend, element, expected_pid).map(|(class, _, _)| class)
}

fn classify_element_detail<B: AxBackend>(
    backend: &B,
    element: &B::Element,
    expected_pid: i32,
) -> PlatformResult<(ElementClass, bool, bool)> {
    if backend.is_secure_input_enabled() {
        return Ok((ElementClass::Secure, false, false));
    }
    match backend.element_pid(element) {
        AttrResult::Value(pid) if pid == expected_pid => {}
        AttrResult::Value(_) | AttrResult::Denied => return Err(PlatformError::AccessDenied),
        AttrResult::Missing | AttrResult::Error => return Err(PlatformError::Unavailable),
    }

    let role = match backend.role(element) {
        AttrResult::Value(role) if !role.trim().is_empty() => role,
        AttrResult::Value(_) | AttrResult::Denied | AttrResult::Missing | AttrResult::Error => {
            return Err(PlatformError::AccessDenied);
        }
    };
    let subrole = match backend.subrole(element) {
        AttrResult::Value(subrole) => Some(subrole),
        AttrResult::Missing => None,
        AttrResult::Denied | AttrResult::Error => return Err(PlatformError::AccessDenied),
    };
    if is_secure_role_or_subrole(&role, subrole.as_deref()) {
        return Ok((ElementClass::Secure, false, false));
    }
    if role.trim().eq_ignore_ascii_case("AXApplication") {
        return Ok((ElementClass::NotEditable, false, false));
    }

    // Walk AXParent up to AXApplication to detect secure ancestors (for example, AppKit's
    // field editor nested inside an NSSecureTextField).
    let mut seen = vec![element.clone()];
    let mut current = element.clone();
    let mut reached_top = false;
    let mut in_web_area = false;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        let parent = match backend.parent(&current) {
            AttrResult::Value(parent) => parent,
            AttrResult::Missing => {
                reached_top = true;
                break;
            }
            AttrResult::Denied | AttrResult::Error => return Err(PlatformError::AccessDenied),
        };
        if seen
            .iter()
            .any(|prev| backend.elements_equal(prev, &parent))
        {
            return Err(PlatformError::AccessDenied);
        }
        match backend.element_pid(&parent) {
            AttrResult::Value(pid) if pid == expected_pid => {}
            AttrResult::Value(_) | AttrResult::Denied | AttrResult::Missing | AttrResult::Error => {
                return Err(PlatformError::AccessDenied);
            }
        }
        let parent_role = match backend.role(&parent) {
            AttrResult::Value(r) if !r.trim().is_empty() => r,
            AttrResult::Value(_) | AttrResult::Denied | AttrResult::Missing | AttrResult::Error => {
                return Err(PlatformError::AccessDenied);
            }
        };
        let parent_subrole = match backend.subrole(&parent) {
            AttrResult::Value(s) => Some(s),
            AttrResult::Missing => None,
            AttrResult::Denied | AttrResult::Error => return Err(PlatformError::AccessDenied),
        };
        if is_secure_role_or_subrole(&parent_role, parent_subrole.as_deref()) {
            return Ok((ElementClass::Secure, false, false));
        }
        in_web_area |= parent_role.eq_ignore_ascii_case("AXWebArea");
        if parent_role.trim().eq_ignore_ascii_case("AXApplication") {
            reached_top = true;
            break;
        }
        seen.push(parent.clone());
        current = parent;
    }
    if !reached_top {
        return Err(PlatformError::AccessDenied);
    }

    if !is_text_input_role(&role) {
        return Ok((ElementClass::NotEditable, false, false));
    }
    match backend.enabled(element) {
        AttrResult::Value(false) => return Ok((ElementClass::NotEditable, false, false)),
        AttrResult::Value(true) | AttrResult::Missing => {}
        AttrResult::Denied | AttrResult::Error => return Err(PlatformError::AccessDenied),
    }
    let settable = match backend.is_value_settable(element) {
        AttrResult::Value(false) | AttrResult::Missing if in_web_area => {
            // Chromium exposes selection writes on editable web nodes even when
            // it cannot replace their entire value (for example contenteditable).
            backend.is_selected_text_range_settable(element)
        }
        result => result,
    };
    match settable {
        AttrResult::Value(true) => Ok((
            ElementClass::Editable,
            is_multiline_role(&role),
            in_web_area,
        )),
        AttrResult::Value(false) | AttrResult::Missing => {
            Ok((ElementClass::NotEditable, false, false))
        }
        AttrResult::Denied | AttrResult::Error => Err(PlatformError::AccessDenied),
    }
}

#[derive(Clone)]
pub(crate) struct Target<E> {
    pub(crate) id: FieldId,
    pub(crate) pid: i32,
    pub(crate) app: AppIdentity,
    /// `None` when focus was blocked by OS-level Secure Event Input before querying AX.
    pub(crate) element: Option<E>,
    pub(crate) is_password: bool,
}

pub(crate) struct VerifiedTarget<'a, E> {
    pub(crate) element: &'a E,
    pub(crate) multiline: bool,
    pub(crate) web_editor: bool,
}

struct FocusState<E> {
    lookup: u64,
    target: Option<Target<E>>,
}

/// A blocking lookup has no authority to replace the saved Undo target
/// until its caller receives the answer.
pub(crate) struct FocusLookup<E> {
    lookup: u64,
    epoch: u64,
    next: Option<Target<E>>,
    result: PlatformResult<Option<Focus>>,
}

/// Core state machine for macOS focus, app identity, and guarded text reads.
pub struct MacAdapter<B: AxBackend> {
    backend: B,
    focus: Mutex<FocusState<B::Element>>,
    write: Mutex<()>,
    next_id: AtomicU64,
    watch: WatchHub<B::Element>,
    activation: Mutex<Option<Activation<B::Element>>>,
    activation_closed: AtomicBool,
}

impl<B: AxBackend> Drop for MacAdapter<B> {
    fn drop(&mut self) {
        let activation = self.activation.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = activation.take() {
            active.restore(&self.backend);
        }
    }
}

impl<B: AxBackend> MacAdapter<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            focus: Mutex::new(FocusState {
                lookup: 0,
                target: None,
            }),
            write: Mutex::new(()),
            next_id: AtomicU64::new(1),
            watch: WatchHub::default(),
            activation: Mutex::new(None),
            activation_closed: AtomicBool::new(false),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Focus tracking shared with the watch streams.
    pub fn watch_hub(&self) -> &WatchHub<B::Element> {
        &self.watch
    }

    fn alloc_field_id(&self, pid: i32) -> FieldId {
        let generation = self.next_id.fetch_add(1, Ordering::Relaxed);
        FieldId(format!("ax:{pid}:{generation}"))
    }

    pub(crate) fn target_for(&self, field: &FieldId) -> PlatformResult<Target<B::Element>> {
        self.focus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .target
            .as_ref()
            .filter(|target| target.id == *field)
            .cloned()
            .ok_or(PlatformError::Changed)
    }

    /// Identify the focused app from `NSWorkspace` without any Accessibility calls.
    pub fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        self.backend
            .frontmost_app()
            .as_ref()
            .map(app_identity)
            .transpose()
    }

    /// List open regular applications from `NSWorkspace` without any Accessibility calls.
    pub fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        Ok(open_apps_from(&self.backend.running_apps()))
    }

    /// Return cached app identity for `field` without reading text.
    pub fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        let target = self.target_for(field).ok()?;
        Some(FieldIdentity {
            app: target.app,
            toolkit: None,
        })
    }

    /// Identify the focused app and field using metadata only (never reads field text).
    pub fn focus(&self) -> PlatformResult<Option<Focus>> {
        self.focus_at(self.begin_lookup(), None)
    }

    /// The caller already checked this identity against the Blocklist.
    pub fn focus_for_app(&self, app: &AppIdentity) -> PlatformResult<Option<Focus>> {
        self.focus_at(self.begin_lookup(), Some(app))
    }

    /// Validate the stored element without publishing a new focus target.
    pub fn verify_field(&self, app: &AppIdentity, field: &FieldId) -> PlatformResult<()> {
        let target = self.target_for(field)?;
        if !app_ids_match(&target.app.id, &app.id) {
            return Err(PlatformError::Changed);
        }
        self.verify_readable(&target).map(|_| ())
    }

    /// Also used by the native lifetime monitor when no core watch is open.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn reap_editor_access(&self) {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        if activation.is_some() {
            let front = self.backend.frontmost_app();
            self.restore_if_backgrounded(&mut activation, front.as_ref());
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn shut_down_editor_access(&self) {
        let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
        self.activation_closed.store(true, Ordering::Relaxed);
        if let Some(active) = activation.as_ref()
            && active.restore(&self.backend)
        {
            *activation = None;
        }
    }

    fn restore_if_backgrounded(
        &self,
        activation: &mut Option<Activation<B::Element>>,
        front: Option<&RunningApp>,
    ) {
        if let Some(active) = activation
            && !front.is_some_and(|app| editor_access::same_app(app, &active.app))
            && active.restore(&self.backend)
        {
            *activation = None;
        }
    }

    fn lookup_focus(&self, app: &RunningApp) -> PlatformResult<Option<(B::Element, ElementClass)>> {
        let element = match self.backend.focused_element(app.pid) {
            AttrResult::Value(element) => element,
            AttrResult::Missing => return Ok(None),
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        };
        let class = classify_element(&self.backend, &element, app.pid)?;
        Ok(Some((element, class)))
    }

    /// Reserve the lookup before scheduling it. A blocking AX worker can
    /// start or finish after the caller has moved to another field.
    pub(crate) fn begin_lookup(&self) -> u64 {
        let mut state = self.focus.lock().unwrap_or_else(|e| e.into_inner());
        state.lookup = state.lookup.wrapping_add(1);
        state.lookup
    }

    pub(crate) fn focus_at(
        &self,
        lookup: u64,
        approved: Option<&AppIdentity>,
    ) -> PlatformResult<Option<Focus>> {
        self.publish_focus(self.lookup_at(lookup, approved)?, None)
    }

    pub(crate) fn lookup_at(
        &self,
        lookup: u64,
        approved: Option<&AppIdentity>,
    ) -> PlatformResult<FocusLookup<B::Element>> {
        let previous = {
            let state = self.focus.lock().unwrap_or_else(|e| e.into_inner());
            if state.lookup != lookup {
                return Err(PlatformError::Changed);
            }
            state.target.clone()
        };
        let epoch = self.watch.epoch();
        let mut next = None;
        let result = self.find_target(approved, previous, &mut next);
        Ok(FocusLookup {
            lookup,
            epoch,
            next,
            result,
        })
    }

    pub(crate) fn publish_focus(
        &self,
        found: FocusLookup<B::Element>,
        previous_fix: Option<&FieldId>,
    ) -> PlatformResult<Option<Focus>> {
        let FocusLookup {
            lookup,
            epoch,
            next,
            result,
        } = found;
        let mut state = self.focus.lock().unwrap_or_else(|e| e.into_inner());
        if state.lookup != lookup {
            return Err(PlatformError::Changed);
        }
        if let Some(previous) = previous_fix
            && next
                .as_ref()
                .is_none_or(|target| target.id == *previous || target.is_password)
        {
            return result;
        }
        if let Some(target) = &next
            && !target.is_password
            && let Some(element) = &target.element
        {
            self.watch.sync_focused(epoch, target.pid, element.clone());
        }
        state.target = next;
        result
    }

    fn find_target(
        &self,
        approved: Option<&AppIdentity>,
        previous: Option<Target<B::Element>>,
        next: &mut Option<Target<B::Element>>,
    ) -> PlatformResult<Option<Focus>> {
        let running = {
            let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
            let running = self.backend.frontmost_app();
            self.restore_if_backgrounded(&mut activation, running.as_ref());
            running
        };
        let Some(running) = running else {
            return Ok(None);
        };
        // Keep Settings text out of the platform Correction and Rewrite paths.
        if u32::try_from(running.pid) == Ok(std::process::id()) {
            return Ok(None);
        }
        let app = app_identity(&running)?;
        if approved.is_some_and(|approved| approved.id != app.id) {
            return Err(PlatformError::Changed);
        }

        // Fail closed on OS-level Secure Event Input before issuing any Accessibility IPC.
        if self.backend.is_secure_input_enabled() {
            let id = match &previous {
                Some(prev)
                    if prev.pid == running.pid
                        && prev.is_password
                        && prev.element.is_none()
                        && app_ids_match(&prev.app.id, &app.id) =>
                {
                    prev.id.clone()
                }
                _ => self.alloc_field_id(running.pid),
            };
            *next = Some(Target {
                id: id.clone(),
                pid: running.pid,
                app: app.clone(),
                element: None,
                is_password: true,
            });
            return Ok(Some(Focus {
                app,
                field: Some(FocusedField {
                    id,
                    is_password: true,
                }),
            }));
        }

        if !self.backend.is_trusted() {
            return Err(PlatformError::AccessDenied);
        }

        let mut focused = self.lookup_focus(&running)?;
        // A placeholder can hold focus while the renderer's tree is still off.
        // Never set the switch for an already accessible field or a secure element.
        if let Some(approved) = approved
            && running.regular
            && focused
                .as_ref()
                .is_none_or(|(_, class)| *class == ElementClass::NotEditable)
        {
            let activated = {
                let mut activation = self.activation.lock().unwrap_or_else(|e| e.into_inner());
                if activation.is_none() && !self.activation_closed.load(Ordering::Relaxed) {
                    *activation = Activation::start(
                        &self.backend,
                        &running,
                        approved,
                        focused.as_ref().map(|(element, _)| element),
                    );
                    activation.is_some()
                } else {
                    false
                }
            };
            if activated {
                // Chromium and Electron can debounce the activation for two seconds.
                let deadline = Instant::now() + Duration::from_millis(2500);
                loop {
                    if self.backend.is_secure_input_enabled() {
                        return Err(PlatformError::AccessDenied);
                    }
                    if !self
                        .backend
                        .frontmost_app()
                        .is_some_and(|app| editor_access::same_app(&running, &app))
                    {
                        return Err(PlatformError::Changed);
                    }
                    focused = self.lookup_focus(&running)?;
                    if focused
                        .as_ref()
                        .is_some_and(|(_, class)| *class != ElementClass::NotEditable)
                        || Instant::now() >= deadline
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        let Some((element, class)) = focused else {
            return Ok(Some(Focus { app, field: None }));
        };

        // Confirm the frontmost app did not change while inspecting metadata.
        let Some(still_running) = self.backend.frontmost_app() else {
            return Ok(None);
        };
        let still_app = app_identity(&still_running)?;
        if still_running.pid != running.pid || !app_ids_match(&still_app.id, &app.id) {
            return Err(PlatformError::Changed);
        }

        let is_password = match class {
            ElementClass::Editable => false,
            ElementClass::Secure => true,
            ElementClass::NotEditable => {
                return Ok(Some(Focus { app, field: None }));
            }
        };

        let id = match &previous {
            Some(prev)
                if prev.pid == running.pid
                    && prev.is_password == is_password
                    && app_ids_match(&prev.app.id, &app.id)
                    && prev
                        .element
                        .as_ref()
                        .is_some_and(|prev_el| self.backend.elements_equal(prev_el, &element)) =>
            {
                prev.id.clone()
            }
            _ => self.alloc_field_id(running.pid),
        };

        *next = Some(Target {
            id: id.clone(),
            pid: running.pid,
            app: app.clone(),
            element: Some(element),
            is_password,
        });

        Ok(Some(Focus {
            app,
            field: Some(FocusedField { id, is_password }),
        }))
    }

    pub(crate) fn verify_writable<'a>(
        &self,
        target: &'a Target<B::Element>,
    ) -> PlatformResult<VerifiedTarget<'a, B::Element>> {
        if self
            .focus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .target
            .as_ref()
            .is_none_or(|current| current.id != target.id)
        {
            return Err(PlatformError::Changed);
        }
        if target.is_password {
            return Err(PlatformError::AccessDenied);
        }
        if self.backend.is_secure_input_enabled() {
            return Err(PlatformError::AccessDenied);
        }
        if !self.backend.is_trusted() {
            return Err(PlatformError::AccessDenied);
        }
        let Some(element) = target.element.as_ref() else {
            return Err(PlatformError::AccessDenied);
        };
        let Some(running) = self.backend.frontmost_app() else {
            return Err(PlatformError::Changed);
        };
        let current_app = app_identity(&running)?;
        if running.pid != target.pid || !app_ids_match(&current_app.id, &target.app.id) {
            return Err(PlatformError::Changed);
        }
        let focused = match self.backend.focused_element(target.pid) {
            AttrResult::Value(focused) => focused,
            AttrResult::Missing => return Err(PlatformError::Changed),
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        };
        if !self.backend.elements_equal(&focused, element) {
            return Err(PlatformError::Changed);
        }
        match classify_element_detail(&self.backend, element, target.pid)? {
            (ElementClass::Editable, multiline, web_editor) => Ok(VerifiedTarget {
                element,
                multiline,
                web_editor,
            }),
            (ElementClass::Secure, ..) => Err(PlatformError::AccessDenied),
            (ElementClass::NotEditable, ..) => Err(PlatformError::Changed),
        }
    }

    fn verify_readable<'a>(
        &self,
        target: &'a Target<B::Element>,
    ) -> PlatformResult<&'a B::Element> {
        self.verify_writable(target)
            .map(|verified| verified.element)
    }

    /// Probe from above. Editors can clamp at the end or reject oversized
    /// ranges. The first accepted length includes trailing breaks and never
    /// guesses a prefix boundary inside a surrogate pair.
    pub(crate) fn web_offsets(
        &self,
        target: &Target<B::Element>,
        value: &str,
        probe_flat: bool,
    ) -> Result<offsets::WebOffsets, gram_core::platform::WriteFailure> {
        use gram_core::{logline::ReplaceReason, platform::WriteFailure};
        let breaks = value.matches(gram_core::platform::LINE_BREAKS).count();
        // On write preflight, a multiline editor can expose a break only
        // in range coordinates. Reject that mismatch before selecting.
        if value.is_empty() || (breaks == 0 && !probe_flat) {
            return Ok(offsets::WebOffsets::default());
        }
        let total = offsets::utf16_len(value);
        for length in (total - breaks..=total).rev().take(8) {
            let verified = write::verify_editor(self, target, true)?;
            let range = Utf16Range {
                location: 0,
                length: length as isize,
            };
            let raw = match self.backend.string_for_range(verified.element, range) {
                AttrResult::Value(raw) => raw,
                AttrResult::Missing if breaks == 0 => return Ok(offsets::WebOffsets::default()),
                AttrResult::Missing => continue,
                AttrResult::Denied => return Err(PlatformError::AccessDenied.into()),
                AttrResult::Error => return Err(PlatformError::Unavailable.into()),
            };
            if offsets::utf16_len(&raw) > length {
                return Err(WriteFailure::changed(ReplaceReason::TextMismatch));
            }
            return offsets::WebOffsets::align(value, &raw)
                .map_err(|_| WriteFailure::changed(ReplaceReason::TextMismatch));
        }
        Err(PlatformError::Unsupported.into())
    }

    /// A range ending in the last empty paragraph can include breaks that
    /// AXSelectedText excludes. Only shorten the user's selection when the
    /// selected text proves the shorter span. Never widen it or turn it into
    /// a caret (which would make Rewrite use the whole field).
    pub(crate) fn web_snapshot_selection(
        &self,
        target: &Target<B::Element>,
        mapping: &offsets::WebOffsets,
        text: &str,
        bytes: Range<usize>,
    ) -> Result<Range<usize>, gram_core::platform::WriteFailure> {
        use gram_core::{
            logline::ReplaceReason,
            platform::{LINE_BREAKS, WriteFailure},
        };
        let span = &text[bytes.clone()];
        let passage = span.trim_end_matches(LINE_BREAKS);
        if passage.is_empty()
            || passage.len() == span.len()
            || !text[bytes.end..].chars().all(|c| LINE_BREAKS.contains(&c))
        {
            return Ok(bytes);
        }
        let element = write::verify_editor(self, target, true)?.element;
        let selected = self.backend.selected_text(element);
        write::verify_editor(self, target, true)?;
        match selected {
            AttrResult::Value(value) => {
                let matches =
                    |s: &str| value == s || mapping.matches_range_text(bytes.start, s, &value);
                if matches(span) {
                    Ok(bytes)
                } else if matches(passage) {
                    Ok(bytes.start..bytes.start + passage.len())
                } else {
                    Err(WriteFailure::changed(ReplaceReason::SelectionMismatch))
                }
            }
            AttrResult::Missing => Err(PlatformError::Unsupported.into()),
            AttrResult::Denied => Err(PlatformError::AccessDenied.into()),
            AttrResult::Error => Err(PlatformError::Unavailable.into()),
        }
    }

    /// Read text and selection for `field` only while it remains focused, editable, and
    /// non-secure. Re-verifies focus and security after reading so a mid-read switch to a
    /// password field never returns text.
    pub fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        let target = self.target_for(field)?;
        let element = self.verify_readable(&target)?;

        let text = match self.backend.value_string(element) {
            AttrResult::Value(text) => text,
            AttrResult::Missing => String::new(),
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        };
        let web_editor = self.verify_writable(&target)?.web_editor;
        let selection = match self.backend.selected_text_range(element) {
            AttrResult::Value(range) => {
                let bytes = if web_editor {
                    let map = self
                        .web_offsets(&target, &text, false)
                        .map_err(|failure| failure.error)?;
                    let bytes = map.selection_bytes(&text, range.location, range.length)?;
                    self.web_snapshot_selection(&target, &map, &text, bytes)
                        .map_err(|failure| failure.error)?
                } else {
                    offsets::cf_range_to_bytes(&text, range.location, range.length)?
                };
                (!bytes.is_empty()).then_some(bytes)
            }
            AttrResult::Missing => None,
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        };

        // Re-verify after reading so a focus change or secure-input transition mid-read
        // discards the snapshot.
        self.verify_readable(&target)?;

        Ok(TextSnapshot {
            text,
            start: 0,
            selection,
            caret: None,
            truncated: false,
        })
    }

    /// Measure only isolated LFs between two nonblank lines in the passage.
    /// A wrap, an explicit empty line or missing bounds cannot add a break.
    pub fn rewrite_blank_lines(
        &self,
        field: &FieldId,
        text: &str,
        range: Range<usize>,
    ) -> PlatformResult<Vec<usize>> {
        use gram_core::platform::LINE_BREAKS;

        let passage = text.get(range.clone()).ok_or(PlatformError::InvalidRange)?;
        let mut candidates = passage
            .match_indices('\n')
            .filter_map(|(at, _)| {
                let left = passage[..at].rsplit(LINE_BREAKS).next()?;
                let right = passage[at + 1..].split(LINE_BREAKS).next()?;
                (!left.trim().is_empty() && !right.trim().is_empty()).then_some(at)
            })
            .peekable();
        if candidates.peek().is_none() {
            return Ok(Vec::new());
        }
        let target = self.target_for(field)?;
        let verified = self.verify_writable(&target)?;
        if !verified.web_editor || !verified.multiline {
            return Ok(Vec::new());
        }
        let map = self
            .web_offsets(&target, text, false)
            .map_err(|failure| failure.error)?;
        let mut gaps = Vec::new();
        // Bound synchronous AX calls even for thousands of short lines.
        for at in candidates.take(32) {
            let boundary = write::web_boundary(self, &target, &map, text, range.start + at + 1)
                .map_err(|failure| failure.error)?;
            if boundary == write::WebBoundary::BlankLine {
                gaps.push(at);
            }
        }
        Ok(gaps)
    }

    /// Apply a guarded batch of Corrections to `request.field`. Serialize batches so
    /// one request cannot change another request's selection between keys.
    pub fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        self.replace_for_flow(request, gram_core::logline::Flow::Fix)
            .map_err(|failure| failure.error)
    }

    pub fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        flow: gram_core::logline::Flow,
    ) -> Result<ReplaceOutcome, gram_core::platform::WriteFailure> {
        let _write = self.write.lock().unwrap_or_else(|e| e.into_inner());
        write::replace(self, request, flow)
    }

    /// Bounds of `field` (or a range of it), its window and its screen's work area, while
    /// it stays focused, editable and non-secure.
    pub fn locate(&self, field: &FieldId, target: LocateTarget) -> PlatformResult<FieldGeometry> {
        geometry::locate(self, field, target)
    }

    /// The frontmost window and its screen's work area, without Accessibility calls.
    pub fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        geometry::notice_anchor(self)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum AxCall {
        FocusedElement(i32),
        ElementPid(u64),
        Role(u64),
        Subrole(u64),
        Parent(u64),
        Enabled(u64),
        IsValueSettable(u64),
        IsSelectedTextRangeSettable(u64),
        IsSelectedTextSettable(u64),
        ValueString(u64),
        SelectedTextRange(u64),
        SetSelectedTextRange(u64, Utf16Range),
        SetSelectedText(u64),
        SetValueString(u64),
        EditorAccess(EditorAccess),
        SetEditorAccess(u64, EditorAccess, bool),
        Frame(u64),
        Window(u64),
        BoundsForRange(u64, Utf16Range),
    }

    impl AxCall {
        fn is_content_read(&self) -> bool {
            matches!(self, Self::ValueString(_) | Self::SelectedTextRange(_))
        }
    }

    #[derive(Clone, Debug)]
    struct FakeNode {
        pid: AttrResult<i32>,
        role: AttrResult<String>,
        subrole: AttrResult<String>,
        parent: AttrResult<u64>,
        enabled: AttrResult<bool>,
        value_settable: AttrResult<bool>,
        value: AttrResult<String>,
        selection: AttrResult<Utf16Range>,
        frame: AttrResult<ScreenRect>,
        window: AttrResult<u64>,
    }

    impl FakeNode {
        fn app(pid: i32) -> Self {
            Self {
                pid: AttrResult::Value(pid),
                role: AttrResult::Value("AXApplication".into()),
                subrole: AttrResult::Missing,
                parent: AttrResult::Missing,
                enabled: AttrResult::Value(true),
                value_settable: AttrResult::Value(false),
                value: AttrResult::Missing,
                selection: AttrResult::Missing,
                frame: AttrResult::Missing,
                window: AttrResult::Missing,
            }
        }

        fn window(pid: i32, parent: u64) -> Self {
            Self {
                pid: AttrResult::Value(pid),
                role: AttrResult::Value("AXWindow".into()),
                subrole: AttrResult::Value("AXStandardWindow".into()),
                parent: AttrResult::Value(parent),
                enabled: AttrResult::Value(true),
                value_settable: AttrResult::Value(false),
                value: AttrResult::Missing,
                selection: AttrResult::Missing,
                frame: AttrResult::Missing,
                window: AttrResult::Missing,
            }
        }

        fn text_field(
            pid: i32,
            parent: u64,
            value: &str,
            selection: Option<(isize, isize)>,
        ) -> Self {
            Self {
                pid: AttrResult::Value(pid),
                role: AttrResult::Value("AXTextField".into()),
                subrole: AttrResult::Missing,
                parent: AttrResult::Value(parent),
                enabled: AttrResult::Value(true),
                value_settable: AttrResult::Value(true),
                value: AttrResult::Value(value.into()),
                selection: match selection {
                    Some((location, length)) => AttrResult::Value(Utf16Range { location, length }),
                    None => AttrResult::Missing,
                },
                frame: AttrResult::Missing,
                window: AttrResult::Value(parent),
            }
        }

        fn secure_text_field(pid: i32, parent: u64, secret: &str) -> Self {
            Self {
                subrole: AttrResult::Value("AXSecureTextField".into()),
                ..Self::text_field(pid, parent, secret, Some((0, 0)))
            }
        }
    }

    #[derive(Clone)]
    struct FakeState {
        trusted: bool,
        secure_input: bool,
        frontmost: Option<RunningApp>,
        running: Vec<RunningApp>,
        focused: AttrResult<u64>,
        pause_focus: Option<Arc<std::sync::Barrier>>,
        nodes: HashMap<u64, FakeNode>,
        calls: Vec<AxCall>,
        /// Optional hook triggered right after `value_string` returns, to test mid-read changes.
        on_value_read: Option<fn(&mut FakeState)>,
        /// `AXBoundsForRange` answers by UTF-16 `(location, length)`.
        range_bounds: HashMap<(isize, isize), ScreenRect>,
        /// Window-server bounds by PID.
        server_windows: HashMap<i32, ScreenRect>,
        displays: Option<Displays>,
        on_access_read: Option<fn(&mut FakeState)>,
        manual: AttrResult<bool>,
        enhanced: AttrResult<bool>,
    }

    impl FakeState {
        fn setting(&mut self, attribute: EditorAccess) -> &mut AttrResult<bool> {
            match attribute {
                EditorAccess::Manual => &mut self.manual,
                EditorAccess::Enhanced => &mut self.enhanced,
            }
        }
    }

    #[derive(Clone)]
    struct FakeBackend(Arc<Mutex<FakeState>>);

    impl FakeBackend {
        fn new(frontmost: RunningApp) -> Self {
            let pid = frontmost.pid;
            let mut nodes = HashMap::new();
            nodes.insert(1, FakeNode::app(pid));
            nodes.insert(2, FakeNode::window(pid, 1));
            Self(Arc::new(Mutex::new(FakeState {
                trusted: true,
                secure_input: false,
                frontmost: Some(frontmost.clone()),
                running: vec![frontmost],
                focused: AttrResult::Missing,
                pause_focus: None,
                nodes,
                calls: Vec::new(),
                on_value_read: None,
                range_bounds: HashMap::new(),
                server_windows: HashMap::new(),
                displays: None,
                on_access_read: None,
                manual: AttrResult::Missing,
                enhanced: AttrResult::Missing,
            })))
        }

        fn state(&self) -> std::sync::MutexGuard<'_, FakeState> {
            self.0.lock().unwrap()
        }

        fn content_reads(&self) -> Vec<AxCall> {
            self.state()
                .calls
                .iter()
                .filter(|call| call.is_content_read())
                .cloned()
                .collect()
        }

        fn calls(&self) -> Vec<AxCall> {
            self.state().calls.clone()
        }
    }

    impl AxBackend for FakeBackend {
        type Element = u64;

        fn is_trusted(&self) -> bool {
            self.state().trusted
        }

        fn is_secure_input_enabled(&self) -> bool {
            self.state().secure_input
        }

        fn frontmost_app(&self) -> Option<RunningApp> {
            self.state().frontmost.clone()
        }

        fn running_apps(&self) -> Vec<RunningApp> {
            self.state().running.clone()
        }

        fn focused_element(&self, pid: i32) -> AttrResult<u64> {
            let mut s = self.state();
            s.calls.push(AxCall::FocusedElement(pid));
            let focused = s.focused.clone();
            let pause = s.pause_focus.take();
            drop(s);
            if let Some(barrier) = pause {
                barrier.wait();
                barrier.wait();
            }
            focused
        }

        fn element_pid(&self, element: &u64) -> AttrResult<i32> {
            let mut s = self.state();
            s.calls.push(AxCall::ElementPid(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.pid.clone())
        }

        fn elements_equal(&self, a: &u64, b: &u64) -> bool {
            a == b
        }

        fn role(&self, element: &u64) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(AxCall::Role(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.role.clone())
        }

        fn subrole(&self, element: &u64) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(AxCall::Subrole(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.subrole.clone())
        }

        fn parent(&self, element: &u64) -> AttrResult<u64> {
            let mut s = self.state();
            s.calls.push(AxCall::Parent(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.parent.clone())
        }

        fn enabled(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(AxCall::Enabled(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.enabled.clone())
        }

        fn is_value_settable(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(AxCall::IsValueSettable(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.value_settable.clone())
        }

        fn is_selected_text_range_settable(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(AxCall::IsSelectedTextRangeSettable(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.value_settable.clone())
        }

        fn is_selected_text_settable(&self, element: &u64) -> AttrResult<bool> {
            let mut s = self.state();
            s.calls.push(AxCall::IsSelectedTextSettable(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.value_settable.clone())
        }

        fn value_string(&self, element: &u64) -> AttrResult<String> {
            let mut s = self.state();
            s.calls.push(AxCall::ValueString(*element));
            let res = s
                .nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.value.clone());
            if let Some(hook) = s.on_value_read.take() {
                hook(&mut s);
            }
            res
        }

        fn selected_text_range(&self, element: &u64) -> AttrResult<Utf16Range> {
            let mut s = self.state();
            s.calls.push(AxCall::SelectedTextRange(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.selection.clone())
        }

        fn application_element(&self, pid: i32) -> Option<u64> {
            (pid == 4242).then_some(1)
        }

        fn editor_access(&self, app: &u64, attribute: EditorAccess) -> AttrResult<bool> {
            assert_eq!(*app, 1);
            let mut state = self.state();
            state.calls.push(AxCall::EditorAccess(attribute));
            if let Some(hook) = state.on_access_read.take() {
                hook(&mut state);
            }
            state.setting(attribute).clone()
        }

        fn set_editor_access(
            &self,
            app: &u64,
            attribute: EditorAccess,
            enabled: bool,
        ) -> AttrResult<()> {
            let mut state = self.state();
            state
                .calls
                .push(AxCall::SetEditorAccess(*app, attribute, enabled));
            *state.setting(attribute) = AttrResult::Value(enabled);
            if enabled {
                state.focused = AttrResult::Value(3);
            }
            AttrResult::Value(())
        }

        fn set_selected_text_range(&self, element: &u64, range: Utf16Range) -> AttrResult<()> {
            let mut s = self.state();
            s.calls.push(AxCall::SetSelectedTextRange(*element, range));
            match s.nodes.get_mut(element) {
                Some(n) => {
                    n.selection = AttrResult::Value(range);
                    AttrResult::Value(())
                }
                None => AttrResult::Error,
            }
        }

        fn set_selected_text(&self, element: &u64, text: &str) -> AttrResult<()> {
            let mut s = self.state();
            s.calls.push(AxCall::SetSelectedText(*element));
            let Some(n) = s.nodes.get_mut(element) else {
                return AttrResult::Error;
            };
            let (AttrResult::Value(current), AttrResult::Value(sel)) = (&n.value, &n.selection)
            else {
                return AttrResult::Error;
            };
            let Ok(bytes) = offsets::cf_range_to_bytes(current, sel.location, sel.length) else {
                return AttrResult::Error;
            };
            let mut next = current.clone();
            next.replace_range(bytes, text);
            let new_loc = sel.location + offsets::utf16_len(text) as isize;
            n.value = AttrResult::Value(next);
            n.selection = AttrResult::Value(Utf16Range {
                location: new_loc,
                length: 0,
            });
            AttrResult::Value(())
        }

        fn set_value_string(&self, element: &u64, text: &str) -> AttrResult<()> {
            let mut s = self.state();
            s.calls.push(AxCall::SetValueString(*element));
            match s.nodes.get_mut(element) {
                Some(n) => {
                    n.value = AttrResult::Value(text.to_owned());
                    n.selection = AttrResult::Value(Utf16Range {
                        location: 0,
                        length: 0,
                    });
                    AttrResult::Value(())
                }
                None => AttrResult::Error,
            }
        }

        fn frame(&self, element: &u64) -> AttrResult<ScreenRect> {
            let mut s = self.state();
            s.calls.push(AxCall::Frame(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.frame.clone())
        }

        fn window(&self, element: &u64) -> AttrResult<u64> {
            let mut s = self.state();
            s.calls.push(AxCall::Window(*element));
            s.nodes
                .get(element)
                .map_or(AttrResult::Error, |n| n.window.clone())
        }

        fn bounds_for_range(&self, element: &u64, range: Utf16Range) -> AttrResult<ScreenRect> {
            let mut s = self.state();
            s.calls.push(AxCall::BoundsForRange(*element, range));
            s.range_bounds
                .get(&(range.location, range.length))
                .copied()
                .map_or(AttrResult::Missing, AttrResult::Value)
        }

        fn front_window_bounds(&self, pid: i32) -> Option<ScreenRect> {
            self.state().server_windows.get(&pid).copied()
        }

        fn displays(&self) -> Option<Displays> {
            self.state().displays.clone()
        }
    }

    fn textedit_app() -> RunningApp {
        RunningApp {
            pid: 4242,
            bundle_id: Some("com.apple.TextEdit".into()),
            localized_name: Some("TextEdit".into()),
            executable_name: Some("TextEdit".into()),
            regular: true,
        }
    }

    #[test]
    fn focused_app_uses_bundle_id_and_makes_no_ax_calls() {
        let backend = FakeBackend::new(textedit_app());
        let adapter = MacAdapter::new(backend.clone());
        let app = adapter.focused_app().unwrap().unwrap();
        assert_eq!(app.id, "com.apple.textedit");
        assert_eq!(app.name, "TextEdit");
        assert!(backend.calls().is_empty());
    }

    #[test]
    fn focus_skips_grams_own_fields_before_accessibility() {
        // Use another bundle ID so only the PID can identify our own window.
        let pid = std::process::id().try_into().unwrap();
        let backend = FakeBackend::new(RunningApp {
            pid,
            ..textedit_app()
        });
        {
            let mut state = backend.state();
            state
                .nodes
                .insert(3, FakeNode::text_field(pid, 2, "sample", Some((0, 6))));
            state.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let own_app = adapter.focused_app().unwrap().unwrap();
        for regular in [false, true, false] {
            backend.state().frontmost.as_mut().unwrap().regular = regular;
            assert!(adapter.focus().unwrap().is_none());
            assert!(adapter.focus_for_app(&own_app).unwrap().is_none());
            assert!(backend.calls().is_empty());
        }
    }

    #[test]
    fn unbundled_app_falls_back_to_executable_and_unidentifiable_app_fails_closed() {
        let unbundled = RunningApp {
            pid: 99,
            bundle_id: None,
            localized_name: None,
            executable_name: Some("AxFixture".into()),
            regular: true,
        };
        let id = app_identity(&unbundled).unwrap();
        assert_eq!(id.id, "axfixture");
        assert_eq!(id.name, "AxFixture");

        let anonymous = RunningApp {
            pid: 99,
            bundle_id: Some("   ".into()),
            localized_name: Some("Mystery".into()),
            executable_name: None,
            regular: true,
        };
        assert_eq!(app_identity(&anonymous), Err(PlatformError::AccessDenied));
    }

    #[test]
    fn open_apps_filters_to_regular_apps_and_deduplicates_case_insensitively() {
        let apps = vec![
            textedit_app(),
            RunningApp {
                pid: 5000,
                bundle_id: Some("COM.APPLE.TEXTEDIT".into()),
                localized_name: Some("TextEdit".into()),
                executable_name: None,
                regular: true,
            },
            RunningApp {
                pid: 5001,
                bundle_id: Some("com.apple.background.agent".into()),
                localized_name: Some("Agent".into()),
                executable_name: None,
                regular: false,
            },
            RunningApp {
                pid: 5002,
                bundle_id: Some("com.bitwarden.desktop".into()),
                localized_name: Some("Bitwarden".into()),
                executable_name: None,
                regular: true,
            },
        ];
        let listed = open_apps_from(&apps);
        assert_eq!(
            listed,
            vec![
                AppIdentity {
                    id: "com.apple.textedit".into(),
                    name: "TextEdit".into(),
                },
                AppIdentity {
                    id: "com.bitwarden.desktop".into(),
                    name: "Bitwarden".into(),
                },
            ]
        );
    }

    #[test]
    fn secure_subrole_field_is_marked_password_and_never_read() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::secure_text_field(4242, 2, "top-secret"));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let focus = adapter.focus().unwrap().unwrap();
        let field = focus.field.unwrap();
        assert!(field.is_password);
        assert!(backend.content_reads().is_empty());

        // Even if a caller ignores `is_password` and calls `read` directly, it is denied
        // with zero content reads.
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn secure_role_directly_is_marked_password_and_never_read() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            let mut node = FakeNode::text_field(4242, 2, "secret-by-role", Some((0, 0)));
            node.role = AttrResult::Value("AXSecureTextField".into());
            s.nodes.insert(3, node);
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(field.is_password);
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn field_editor_nested_inside_secure_ancestor_is_marked_password_and_never_read() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            // Ancestor 3 is NSSecureTextField; focused node 4 is its internal AXTextArea editor.
            s.nodes
                .insert(3, FakeNode::secure_text_field(4242, 2, "nested-secret"));
            let mut editor = FakeNode::text_field(4242, 3, "nested-secret", Some((0, 6)));
            editor.role = AttrResult::Value("AXTextArea".into());
            s.nodes.insert(4, editor);
            s.focused = AttrResult::Value(4);
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(field.is_password);
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn secure_event_input_blocks_even_plain_text_field_with_zero_ax_calls() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.secure_input = true;
            s.nodes.insert(
                3,
                FakeNode::text_field(4242, 2, "sudo-password", Some((0, 0))),
            );
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(field.is_password);
        assert!(backend.calls().is_empty());

        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(backend.calls().is_empty());
    }

    #[test]
    fn transition_to_secure_before_or_during_read_discards_text() {
        // Case 1: secure input enables after focus(), before read().
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, "hello", Some((0, 5))));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(!field.is_password);
        backend.state().secure_input = true;
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(backend.content_reads().is_empty());

        // Case 2: secure input enables mid-read (between AXValue and post-read verify).
        backend.state().secure_input = false;
        backend.state().on_value_read = Some(|s| {
            s.secure_input = true;
        });
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::AccessDenied)
        );
    }

    #[test]
    fn errored_subrole_or_parent_or_cycle_or_cross_pid_fails_closed() {
        // Errored subrole
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            let mut node = FakeNode::text_field(4242, 2, "text", None);
            node.subrole = AttrResult::Error;
            s.nodes.insert(3, node);
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        assert_eq!(adapter.focus(), Err(PlatformError::AccessDenied));
        assert!(backend.content_reads().is_empty());

        // Cyclic AXParent chain
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            let mut a = FakeNode::text_field(4242, 4, "text", None);
            a.role = AttrResult::Value("AXGroup".into());
            let b = FakeNode::text_field(4242, 3, "text", None);
            s.nodes.insert(3, b);
            s.nodes.insert(4, a);
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        assert_eq!(adapter.focus(), Err(PlatformError::AccessDenied));
        assert!(backend.content_reads().is_empty());

        // Cross-PID element (e.g. remote SecurityAgent XPC view)
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(9999, 2, "remote-secret", None));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        assert_eq!(adapter.focus(), Err(PlatformError::AccessDenied));
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn editable_field_reads_text_and_projects_utf16_selection_with_emoji_and_crlf() {
        let backend = FakeBackend::new(textedit_app());
        let sample = "cafe\u{0301}\r\n😀 teh";
        // "cafe\u{0301}" (5) + "\r\n" (2) + "😀" (2) + " " (1) = 10; "teh" has UTF-16 len 3
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, sample, Some((10, 3))));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let focus = adapter.focus().unwrap().unwrap();
        let field = focus.field.unwrap();
        assert!(!field.is_password);
        // focus() itself never reads text content
        assert!(backend.content_reads().is_empty());

        let snapshot = adapter.read(&field.id).unwrap();
        assert_eq!(snapshot.text, sample);
        assert_eq!(snapshot.start, 0);
        assert!(!snapshot.truncated);
        let sel = snapshot.selection.unwrap();
        assert_eq!(&snapshot.text[sel], "teh");

        let identity = adapter.field_identity(&field.id).unwrap();
        assert_eq!(identity.app.id, "com.apple.textedit");
    }

    #[test]
    fn empty_selection_becomes_none_and_split_surrogate_selection_is_rejected() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, "hi 😀", Some((3, 0))));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let snapshot = adapter.read(&field.id).unwrap();
        assert_eq!(snapshot.selection, None);

        // Selection landing in the middle of the surrogate pair for 😀 (UTF-16 offset 4)
        backend.state().nodes.get_mut(&3).unwrap().selection = AttrResult::Value(Utf16Range {
            location: 3,
            length: 1,
        });
        assert_eq!(
            adapter.read(&field.id).err(),
            Some(PlatformError::InvalidRange)
        );
    }

    #[test]
    fn read_only_disabled_and_non_text_elements_yield_no_field() {
        let backend = FakeBackend::new(textedit_app());
        let adapter = MacAdapter::new(backend.clone());

        // Read-only NSTextField (AXValue not settable)
        {
            let mut s = backend.state();
            let mut ro = FakeNode::text_field(4242, 2, "label", None);
            ro.value_settable = AttrResult::Value(false);
            s.nodes.insert(3, ro);
            s.focused = AttrResult::Value(3);
        }
        assert!(adapter.focus().unwrap().unwrap().field.is_none());

        // Disabled NSTextField
        {
            let mut s = backend.state();
            let mut dis = FakeNode::text_field(4242, 2, "disabled", None);
            dis.enabled = AttrResult::Value(false);
            s.nodes.insert(4, dis);
            s.focused = AttrResult::Value(4);
        }
        assert!(adapter.focus().unwrap().unwrap().field.is_none());

        // AXButton
        {
            let mut s = backend.state();
            let mut btn = FakeNode::text_field(4242, 2, "OK", None);
            btn.role = AttrResult::Value("AXButton".into());
            s.nodes.insert(5, btn);
            s.focused = AttrResult::Value(5);
        }
        assert!(adapter.focus().unwrap().unwrap().field.is_none());
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn a_cancelled_repeat_lookup_never_publishes_its_target() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            for (id, text) in [(3, "first"), (4, "second"), (5, "third")] {
                s.nodes
                    .insert(id, FakeNode::text_field(4242, 2, text, None));
            }
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let first = adapter.focus().unwrap().unwrap();
        let id = first.field.unwrap().id;
        let lookup = || {
            adapter
                .lookup_at(adapter.begin_lookup(), Some(&first.app))
                .unwrap()
        };
        backend.state().focused = AttrResult::Value(4);
        let delayed = lookup();
        // Completing the blocking worker alone must not replace the target.
        assert!(adapter.target_for(&id).is_ok());
        backend.state().focused = AttrResult::Value(5);
        let current = adapter.publish_focus(lookup(), Some(&id)).unwrap().unwrap();
        assert_eq!(
            adapter.publish_focus(delayed, Some(&id)).err(),
            Some(PlatformError::Changed)
        );
        assert!(backend.content_reads().is_empty());
        assert_eq!(
            adapter.read(&current.field.unwrap().id).unwrap().text,
            "third"
        );
    }

    #[test]
    fn repeated_fix_checks_metadata_without_publishing_a_new_target() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, "first", None));
            s.nodes
                .insert(4, FakeNode::text_field(4242, 2, "second", None));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let first = adapter.focus().unwrap().unwrap();
        let id = first.field.unwrap().id;
        assert_eq!(adapter.verify_field(&first.app, &id), Ok(()));
        backend.state().secure_input = true;
        assert_eq!(
            adapter.verify_field(&first.app, &id),
            Err(PlatformError::AccessDenied)
        );
        backend.state().secure_input = false;
        backend.state().focused = AttrResult::Value(4);
        assert_eq!(
            adapter.verify_field(&first.app, &id),
            Err(PlatformError::Changed)
        );
        assert!(backend.content_reads().is_empty());
        assert!(adapter.target_for(&id).is_ok());
        backend.state().focused = AttrResult::Value(3);
        backend.state().on_value_read = Some(|s| s.focused = AttrResult::Value(4));
        assert_eq!(adapter.read(&id).err(), Some(PlatformError::Changed));
        let late = adapter.begin_lookup();
        let second = adapter.focus().unwrap().unwrap().field.unwrap().id;
        assert_eq!(
            adapter.focus_at(late, None).err(),
            Some(PlatformError::Changed)
        );
        assert_eq!(adapter.read(&second).unwrap().text, "second");
    }

    #[test]
    fn a_late_focus_worker_keeps_the_undo_target_and_cannot_replace_a_newer_target() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, "first", None));
            s.nodes
                .insert(4, FakeNode::text_field(4242, 2, "second", None));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let first = adapter.focus().unwrap().unwrap().field.unwrap().id;
        let pause = Arc::new(std::sync::Barrier::new(2));
        backend.state().pause_focus = Some(pause.clone());
        std::thread::scope(|scope| {
            let old = scope.spawn(|| adapter.focus());
            pause.wait();
            let during_lookup = adapter.read(&first);
            backend.state().focused = AttrResult::Value(4);
            let fresh = adapter.focus();
            pause.wait();
            let _ = old.join().unwrap();
            let second = fresh.unwrap().unwrap().field.unwrap().id;
            assert_eq!(during_lookup.unwrap().text, "first");
            assert_eq!(adapter.read(&second).unwrap().text, "second");
            assert_eq!(adapter.read(&first).err(), Some(PlatformError::Changed));
        });
    }

    #[test]
    fn field_id_is_stable_for_same_element_and_invalidated_on_focus_change() {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes
                .insert(3, FakeNode::text_field(4242, 2, "same text", Some((0, 0))));
            s.nodes
                .insert(4, FakeNode::text_field(4242, 2, "same text", Some((0, 0))));
            s.focused = AttrResult::Value(3);
        }
        let adapter = MacAdapter::new(backend.clone());
        let first = adapter.focus().unwrap().unwrap().field.unwrap().id;
        // Repeated focus() on the same element returns the exact same FieldId.
        let again = adapter.focus().unwrap().unwrap().field.unwrap().id;
        assert_eq!(first, again);

        // Moving to a different field with identical text invalidates the old FieldId.
        backend.state().focused = AttrResult::Value(4);
        assert_eq!(adapter.read(&first).err(), Some(PlatformError::Changed));

        let second = adapter.focus().unwrap().unwrap().field.unwrap().id;
        assert_ne!(first, second);
        assert_eq!(adapter.read(&first).err(), Some(PlatformError::Changed));
        assert_eq!(adapter.read(&second).unwrap().text, "same text");
    }

    #[test]
    fn untrusted_process_fails_focus_with_access_denied_while_focused_app_still_works() {
        let backend = FakeBackend::new(textedit_app());
        backend.state().trusted = false;
        let adapter = MacAdapter::new(backend.clone());

        // focused_app() uses NSWorkspace only and works without Accessibility grant.
        assert_eq!(
            adapter.focused_app().unwrap().unwrap().id,
            "com.apple.textedit"
        );
        // focus() requires Accessibility grant.
        assert_eq!(adapter.focus(), Err(PlatformError::AccessDenied));
        assert!(backend.calls().is_empty());
    }

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn editor_activation_is_scoped_to_the_approved_front_app_and_restored() {
        for (bundle, attribute, placeholder) in [
            ("com.google.Chrome", EditorAccess::Enhanced, None),
            ("com.tinyspeck.slackmacgap", EditorAccess::Manual, None),
            (
                "org.example.composer",
                EditorAccess::Manual,
                Some("AXGroup"),
            ),
            (
                "org.example.browser",
                EditorAccess::Enhanced,
                Some("AXWebArea"),
            ),
        ] {
            let mut app = textedit_app();
            app.bundle_id = Some(bundle.into());
            let backend = FakeBackend::new(app.clone());
            {
                let mut state = backend.state();
                *state.setting(attribute) = AttrResult::Value(false);
                if let Some(role) = placeholder {
                    state.nodes.get_mut(&2).unwrap().role = AttrResult::Value(role.into());
                    state.focused = AttrResult::Value(2);
                }
                let mut area = FakeNode::window(4242, 1);
                area.role = AttrResult::Value("AXWebArea".into());
                state.nodes.insert(4, area);
                state
                    .nodes
                    .insert(3, FakeNode::text_field(4242, 4, "text", Some((0, 0))));
            }
            let adapter = MacAdapter::new(backend.clone());
            let approved = app_identity(&app).unwrap();
            let other = app_identity(&textedit_app()).unwrap();

            assert!(adapter.focus().unwrap().unwrap().field.is_none());
            assert_eq!(adapter.focus_for_app(&other), Err(PlatformError::Changed));
            assert!(
                !backend
                    .calls()
                    .iter()
                    .any(|call| matches!(call, AxCall::EditorAccess(_)))
            );
            let field = adapter
                .focus_for_app(&approved)
                .unwrap()
                .unwrap()
                .field
                .unwrap();
            let target = adapter.target_for(&field.id).unwrap();
            assert!(adapter.verify_writable(&target).unwrap().web_editor);
            assert_eq!(*backend.state().setting(attribute), AttrResult::Value(true));

            backend.state().frontmost = None;
            adapter.reap_editor_access();
            assert_eq!(
                *backend.state().setting(attribute),
                AttrResult::Value(false)
            );
            {
                let mut state = backend.state();
                state.frontmost = Some(app);
                state.focused = placeholder.map_or(AttrResult::Missing, |_| AttrResult::Value(2));
            }
            adapter.focus_for_app(&approved).unwrap();
            drop(adapter);
            assert!(backend.content_reads().is_empty());
            let writes: Vec<_> = backend
                .calls()
                .into_iter()
                .filter(|call| matches!(call, AxCall::SetEditorAccess(..)))
                .collect();
            assert_eq!(
                writes,
                [
                    AxCall::SetEditorAccess(1, attribute, true),
                    AxCall::SetEditorAccess(1, attribute, false),
                    AxCall::SetEditorAccess(1, attribute, true),
                    AxCall::SetEditorAccess(1, attribute, false),
                ]
            );
        }
    }

    #[test]
    fn editor_activation_preserves_existing_or_unknown_settings_and_obeys_secure_input() {
        for (value, secure) in [
            (AttrResult::Value(true), false),
            (AttrResult::Missing, false),
            (AttrResult::Value(false), true),
        ] {
            let mut app = textedit_app();
            app.bundle_id = Some("com.google.Chrome".into());
            let approved = app_identity(&app).unwrap();
            let backend = FakeBackend::new(app);
            backend.state().enhanced = value.clone();
            backend.state().secure_input = secure;
            let adapter = MacAdapter::new(backend.clone());
            adapter.focus_for_app(&approved).unwrap();
            drop(adapter);
            assert_eq!(backend.state().enhanced, value);
            assert!(
                !backend
                    .calls()
                    .iter()
                    .any(|call| matches!(call, AxCall::SetEditorAccess(..)))
            );
        }
    }

    #[test]
    fn editor_activation_never_guesses_from_an_uncertain_manual_switch_or_native_window() {
        for manual in [
            AttrResult::Value(true),
            AttrResult::Denied,
            AttrResult::Error,
            AttrResult::Missing,
        ] {
            let backend = FakeBackend::new(textedit_app());
            {
                let mut state = backend.state();
                state.focused = AttrResult::Value(2);
                if manual != AttrResult::Missing {
                    state.nodes.get_mut(&2).unwrap().role = AttrResult::Value("AXWebArea".into());
                }
                state.manual = manual;
                state.enhanced = AttrResult::Value(false);
            }
            let adapter = MacAdapter::new(backend.clone());
            let app = adapter.focused_app().unwrap().unwrap();
            let focus = adapter.focus_for_app(&app).unwrap().unwrap();
            assert!(focus.field.is_none());
            assert!(!backend.calls().iter().any(|call| matches!(
                call,
                AxCall::EditorAccess(EditorAccess::Enhanced) | AxCall::SetEditorAccess(..)
            )));
        }
    }

    #[test]
    fn editor_activation_rechecks_focus_and_privacy_after_probing() {
        for change in [
            (|s: &mut FakeState| s.focused = AttrResult::Value(2)) as fn(&mut FakeState),
            |s| s.frontmost = None,
            |s| s.secure_input = true,
            |s| s.trusted = false,
        ] {
            let backend = FakeBackend::new(textedit_app());
            backend.state().manual = AttrResult::Value(false);
            backend.state().on_access_read = Some(change);
            let adapter = MacAdapter::new(backend.clone());
            let app = adapter.focused_app().unwrap().unwrap();
            let focus = adapter.focus_for_app(&app).unwrap().unwrap();
            assert!(focus.field.is_none());
            assert!(backend.state().on_access_read.is_none());
            assert!(
                !backend
                    .calls()
                    .iter()
                    .any(|call| matches!(call, AxCall::SetEditorAccess(..)))
            );
        }
    }

    #[test]
    fn editor_activation_skips_accessible_and_secure_fields() {
        for secure in [false, true] {
            let backend = located("text", Some((0, 0)));
            {
                let mut state = backend.state();
                state.manual = AttrResult::Value(false);
                if secure {
                    state.nodes.get_mut(&2).unwrap().subrole =
                        AttrResult::Value("AXSecureTextField".into());
                }
            }
            let adapter = MacAdapter::new(backend.clone());
            let app = adapter.focused_app().unwrap().unwrap();
            let field = adapter.focus_for_app(&app).unwrap().unwrap().field.unwrap();
            assert_eq!(field.is_password, secure);
            assert!(
                !backend.calls().iter().any(|call| matches!(
                    call,
                    AxCall::EditorAccess(_) | AxCall::SetEditorAccess(..)
                ))
            );
            assert!(backend.content_reads().is_empty());
        }
    }

    #[test]
    fn web_range_without_range_or_caret_bounds_uses_the_field_frame() {
        let backend = located("hello", Some((0, 0)));
        let expected = {
            let mut state = backend.state();
            state.frontmost.as_mut().unwrap().bundle_id = Some("org.chromium.Chromium".into());
            let mut web_area = FakeNode::window(4242, 2);
            web_area.role = AttrResult::Value("AXWebArea".into());
            state.nodes.insert(4, web_area);
            let field = state.nodes.get_mut(&3).unwrap();
            field.parent = AttrResult::Value(4);
            field.frame.clone()
        };
        let adapter = MacAdapter::new(backend);
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let geometry = adapter
            .locate(&field.id, LocateTarget::Range(1..3))
            .unwrap();
        assert_eq!(expected, AttrResult::Value(geometry.bounds.unwrap()));
    }

    /// A Retina laptop (menu bar 37, Dock 80) and an external display to its right whose top
    /// is 100 points higher, as AppKit reports them.
    fn two_displays(focused: usize) -> Displays {
        use crate::geometry::AppKitScreen;
        Displays::from_appkit(
            &[
                AppKitScreen {
                    frame: [0.0, 0.0, 1512.0, 982.0],
                    visible_frame: [0.0, 80.0, 1512.0, 865.0],
                },
                AppKitScreen {
                    frame: [1512.0, 2.0, 1920.0, 1080.0],
                    visible_frame: [1512.0, 2.0, 1920.0, 1055.0],
                },
            ],
            Some(focused),
        )
        .unwrap()
    }

    const WINDOW: ScreenRect = ScreenRect {
        x: 100.0,
        y: 37.0,
        width: 1000.0,
        height: 700.0,
    };

    /// TextEdit with a window and a focused single-line field (node 3) in it.
    fn located(value: &str, selection: Option<(isize, isize)>) -> FakeBackend {
        let backend = FakeBackend::new(textedit_app());
        {
            let mut s = backend.state();
            s.nodes.get_mut(&2).unwrap().frame = AttrResult::Value(WINDOW);
            let mut field = FakeNode::text_field(4242, 2, value, selection);
            field.frame = AttrResult::Value(rect(120.0, 650.0, 900.0, 30.0));
            s.nodes.insert(3, field);
            s.focused = AttrResult::Value(3);
            s.displays = Some(two_displays(0));
        }
        backend
    }

    fn geometry_calls(backend: &FakeBackend) -> Vec<AxCall> {
        backend
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(
                    call,
                    AxCall::Frame(_) | AxCall::Window(_) | AxCall::BoundsForRange(..)
                )
            })
            .collect()
    }

    #[test]
    fn locate_reports_field_window_and_work_area_without_reading_text() {
        let backend = located("hello", Some((5, 0)));
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let geometry = adapter.locate(&field.id, LocateTarget::Field).unwrap();
        assert_eq!(geometry.bounds, Some(rect(120.0, 650.0, 900.0, 30.0)));
        assert_eq!(geometry.visible_bounds, geometry.bounds);
        assert_eq!(geometry.caret, None);
        assert_eq!(geometry.window, WINDOW);
        // Below the menu bar, above the Dock, in top-down points.
        assert_eq!(geometry.work_area, rect(0.0, 37.0, 1512.0, 865.0));
        assert!(backend.content_reads().is_empty());
        assert_eq!(
            geometry_calls(&backend),
            [AxCall::Window(3), AxCall::Frame(2), AxCall::Frame(3)]
        );
    }

    #[test]
    fn a_tall_editor_also_reports_its_caret_from_the_selection() {
        let backend = located("one\ntwo", Some((4, 0)));
        {
            let mut s = backend.state();
            let field = s.nodes.get_mut(&3).unwrap();
            field.role = AttrResult::Value("AXTextArea".into());
            field.frame = AttrResult::Value(rect(120.0, 60.0, 900.0, 600.0));
            // AppKit answers an empty range with a zero-width line box.
            s.range_bounds.insert((4, 0), rect(300.0, 80.0, 0.0, 16.0));
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let geometry = adapter.locate(&field.id, LocateTarget::Field).unwrap();
        assert_eq!(geometry.bounds, Some(rect(120.0, 60.0, 900.0, 600.0)));
        assert_eq!(geometry.caret, Some(rect(300.0, 80.0, 1.0, 16.0)));
        // The selection is read, never the text.
        assert_eq!(backend.content_reads(), [AxCall::SelectedTextRange(3)]);
    }

    #[test]
    fn without_field_bounds_the_caret_comes_from_a_neighbouring_character() {
        let backend = located("abcd", Some((4, 0)));
        {
            let mut s = backend.state();
            s.nodes.get_mut(&3).unwrap().frame = AttrResult::Missing;
            // Nothing for the empty range or the character after the end; the last
            // character's right edge is the caret.
            s.range_bounds.insert((3, 1), rect(200.0, 700.0, 8.0, 16.0));
        }
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let geometry = adapter.locate(&field.id, LocateTarget::Field).unwrap();
        assert_eq!(geometry.bounds, None);
        assert_eq!(geometry.caret, Some(rect(208.0, 700.0, 1.0, 16.0)));
        assert_eq!(geometry.visible_bounds, geometry.caret);
        let caret = |location, length| AxCall::BoundsForRange(3, Utf16Range { location, length });
        assert_eq!(
            geometry_calls(&backend)[3..],
            [caret(4, 0), caret(4, 1), caret(3, 1)]
        );
    }

    #[test]
    fn locate_a_range_measures_its_utf16_offsets() {
        // "😀 " is 5 bytes and 3 UTF-16 units.
        let backend = located("😀 teh", Some((0, 0)));
        backend
            .state()
            .range_bounds
            .insert((3, 3), rect(150.0, 655.0, 24.0, 18.0));
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        let geometry = adapter
            .locate(&field.id, LocateTarget::Range(5..8))
            .unwrap();
        assert_eq!(geometry.bounds, Some(rect(150.0, 655.0, 24.0, 18.0)));
        assert_eq!(
            adapter.locate(&field.id, LocateTarget::Range(1..2)).err(),
            Some(PlatformError::InvalidRange),
            "a range inside the emoji's bytes is refused"
        );
    }

    #[test]
    fn locate_fails_closed_for_password_fields_and_moved_focus() {
        let backend = located("hello", Some((0, 0)));
        backend
            .state()
            .nodes
            .insert(4, FakeNode::secure_text_field(4242, 2, "hunter2"));
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();

        backend.state().focused = AttrResult::Value(4);
        assert_eq!(
            adapter.locate(&field.id, LocateTarget::Field).err(),
            Some(PlatformError::Changed)
        );
        let secure = adapter.focus().unwrap().unwrap().field.unwrap();
        assert!(secure.is_password);
        assert_eq!(
            adapter.locate(&secure.id, LocateTarget::Field).err(),
            Some(PlatformError::AccessDenied)
        );
        assert!(geometry_calls(&backend).is_empty());
        assert!(backend.content_reads().is_empty());
    }

    #[test]
    fn locate_falls_back_to_the_window_server_and_needs_a_window_and_displays() {
        let backend = located("hello", Some((0, 0)));
        backend.state().nodes.get_mut(&3).unwrap().window = AttrResult::Missing;
        let adapter = MacAdapter::new(backend.clone());
        let field = adapter.focus().unwrap().unwrap().field.unwrap();
        assert_eq!(
            adapter.locate(&field.id, LocateTarget::Field).err(),
            Some(PlatformError::Unavailable)
        );
        backend.state().server_windows.insert(4242, WINDOW);
        assert_eq!(
            adapter
                .locate(&field.id, LocateTarget::Field)
                .unwrap()
                .window,
            WINDOW
        );
        backend.state().displays = None;
        assert_eq!(
            adapter.locate(&field.id, LocateTarget::Field).err(),
            Some(PlatformError::Unavailable)
        );
    }

    #[test]
    fn notice_anchor_uses_the_window_server_and_makes_no_accessibility_calls() {
        let backend = FakeBackend::new(textedit_app());
        backend.state().displays = Some(two_displays(1));
        let adapter = MacAdapter::new(backend.clone());

        // No window: the focused (external) screen's work area for both.
        let external = rect(1512.0, -75.0, 1920.0, 1055.0);
        assert_eq!(adapter.notice_anchor().unwrap(), (external, external));

        // A window mostly on the laptop.
        backend.state().server_windows.insert(4242, WINDOW);
        assert_eq!(
            adapter.notice_anchor().unwrap(),
            (WINDOW, rect(0.0, 37.0, 1512.0, 865.0))
        );
        assert!(backend.calls().is_empty());

        backend.state().displays = None;
        assert_eq!(
            adapter.notice_anchor().err(),
            Some(PlatformError::Unavailable)
        );
    }

    #[test]
    fn focus_heals_the_watch_with_the_verified_field_but_never_a_password_field() {
        use crate::watch::AxEvent;
        use gram_core::Invalidation;

        let backend = located("hello", Some((0, 0)));
        backend
            .state()
            .nodes
            .insert(4, FakeNode::secure_text_field(4242, 2, "hunter2"));
        let adapter = MacAdapter::new(backend.clone());
        let hub = adapter.watch_hub();
        let (mut stream, start) = hub.subscribe();
        assert!(start);
        // The observer started without knowing the focused element.
        let generation = hub.observe(Some(4242), None);
        let typed = |element| AxEvent::ValueChanged {
            generation,
            element,
        };
        let same = |a: &u64, b: &u64| a == b;
        hub.dispatch(typed(3), same);
        assert!(stream.try_recv().is_err());

        adapter.focus().unwrap();
        hub.dispatch(typed(3), same);
        assert_eq!(stream.try_recv().ok(), Some(Invalidation::Text));

        // A password field is never adopted.
        backend.state().focused = AttrResult::Value(4);
        assert!(adapter.focus().unwrap().unwrap().field.unwrap().is_password);
        hub.dispatch(typed(4), same);
        assert!(stream.try_recv().is_err());
    }
}
