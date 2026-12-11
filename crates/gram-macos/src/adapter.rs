//! Platform-independent macOS Accessibility focus, identity, secure-field, text-read,
//! and guarded-replace logic behind the [`AxBackend`] seam.
//!
//! Keeping this logic independent of Apple's frameworks lets every privacy invariant,
//! role/subrole classification rule, ancestry check, UTF-16 selection projection, and
//! guarded write / partial-apply / undo rule run in unit tests on both Linux and macOS CI
//! without requiring an Accessibility grant.

use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};

use gram_core::{
    app_ids_match,
    platform::{
        AppIdentity, FieldId, FieldIdentity, Focus, FocusedField, GuardedReplace, PlatformError,
        PlatformResult, ReplaceOutcome, TextSnapshot,
    },
};

use crate::{offsets, write};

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

    /// Content and selection writes — must ONLY be called after proving focus, non-secure
    /// ancestry, editability, and snapshot/guard match.
    fn set_selected_text_range(&self, element: &Self::Element, range: Utf16Range)
    -> AttrResult<()>;
    fn set_selected_text(&self, element: &Self::Element, text: &str) -> AttrResult<()>;
    fn set_value_string(&self, element: &Self::Element, text: &str) -> AttrResult<()>;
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
    classify_element_detail(backend, element, expected_pid).map(|(class, _)| class)
}

fn classify_element_detail<B: AxBackend>(
    backend: &B,
    element: &B::Element,
    expected_pid: i32,
) -> PlatformResult<(ElementClass, bool)> {
    if backend.is_secure_input_enabled() {
        return Ok((ElementClass::Secure, false));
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
        return Ok((ElementClass::Secure, false));
    }
    if role.trim().eq_ignore_ascii_case("AXApplication") {
        return Ok((ElementClass::NotEditable, false));
    }

    // Walk AXParent up to AXApplication to detect secure ancestors (for example, AppKit's
    // field editor nested inside an NSSecureTextField).
    let mut seen = vec![element.clone()];
    let mut current = element.clone();
    let mut reached_top = false;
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
            return Ok((ElementClass::Secure, false));
        }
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
        return Ok((ElementClass::NotEditable, false));
    }
    match backend.enabled(element) {
        AttrResult::Value(false) => return Ok((ElementClass::NotEditable, false)),
        AttrResult::Value(true) | AttrResult::Missing => {}
        AttrResult::Denied | AttrResult::Error => return Err(PlatformError::AccessDenied),
    }
    match backend.is_value_settable(element) {
        AttrResult::Value(true) => Ok((ElementClass::Editable, is_multiline_role(&role))),
        AttrResult::Value(false) | AttrResult::Missing => Ok((ElementClass::NotEditable, false)),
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
}

/// Core state machine for macOS focus, app identity, and guarded text reads.
pub struct MacAdapter<B: AxBackend> {
    backend: B,
    target: Mutex<Option<Target<B::Element>>>,
    next_id: AtomicU64,
}

impl<B: AxBackend> MacAdapter<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            target: Mutex::new(None),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    fn alloc_field_id(&self, pid: i32) -> FieldId {
        let generation = self.next_id.fetch_add(1, Ordering::Relaxed);
        FieldId(format!("ax:{pid}:{generation}"))
    }

    pub(crate) fn target_for(&self, field: &FieldId) -> PlatformResult<Target<B::Element>> {
        self.target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
        // Keep the previous target briefly so repeated `focus()` calls on the exact same
        // element return the same `FieldId` (required by `gram-core::still_focused`), while
        // clearing the stored target immediately if focus moved or failed.
        let previous = self.target.lock().unwrap_or_else(|e| e.into_inner()).take();

        let Some(running) = self.backend.frontmost_app() else {
            return Ok(None);
        };
        let app = app_identity(&running)?;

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
            *self.target.lock().unwrap_or_else(|e| e.into_inner()) = Some(Target {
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

        let element = match self.backend.focused_element(running.pid) {
            AttrResult::Value(element) => element,
            AttrResult::Missing => {
                return Ok(Some(Focus { app, field: None }));
            }
            AttrResult::Denied => return Err(PlatformError::AccessDenied),
            AttrResult::Error => return Err(PlatformError::Unavailable),
        };

        let class = classify_element(&self.backend, &element, running.pid)?;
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

        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = Some(Target {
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
            (ElementClass::Editable, multiline) => Ok(VerifiedTarget { element, multiline }),
            (ElementClass::Secure, _) => Err(PlatformError::AccessDenied),
            (ElementClass::NotEditable, _) => Err(PlatformError::Changed),
        }
    }

    fn verify_readable<'a>(
        &self,
        target: &'a Target<B::Element>,
    ) -> PlatformResult<&'a B::Element> {
        self.verify_writable(target)
            .map(|verified| verified.element)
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
        let selection = match self.backend.selected_text_range(element) {
            AttrResult::Value(range) => {
                let bytes = offsets::cf_range_to_bytes(&text, range.location, range.length)?;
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
            truncated: false,
        })
    }

    /// Apply a guarded batch of Corrections to `request.field` via `AXSelectedTextRange` +
    /// `AXSelectedText`, falling back to `AXValue` only before any edit has landed and only
    /// when no embedded-object placeholders (`U+FFFC`) are present.
    pub fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        write::replace(self, request)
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
        nodes: HashMap<u64, FakeNode>,
        calls: Vec<AxCall>,
        /// Optional hook triggered right after `value_string` returns, to test mid-read changes.
        on_value_read: Option<fn(&mut FakeState)>,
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
                nodes,
                calls: Vec::new(),
                on_value_read: None,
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
            s.focused.clone()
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
}
