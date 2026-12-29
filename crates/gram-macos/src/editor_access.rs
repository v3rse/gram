use gram_core::platform::AppIdentity;

use crate::adapter::{AttrResult, AxBackend, RunningApp};

/// Per-process switches exposed by Chromium and Electron.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAccess {
    Enhanced,
    Manual,
}

// AXEnhancedUserInterface alone does not identify a web renderer. Keep the
// Chromium hint only for startup, when there is no AXWebArea to inspect yet.
fn chromium_browser(app: &RunningApp) -> bool {
    app.bundle_id.as_deref().is_some_and(|id| {
        matches!(
            id.to_ascii_lowercase().as_str(),
            "com.google.chrome"
                | "com.google.chrome.beta"
                | "com.google.chrome.canary"
                | "com.google.chrome.dev"
                | "org.chromium.chromium"
                | "com.brave.browser"
                | "com.microsoft.edgemac"
                | "com.vivaldi.vivaldi"
                | "company.thebrowser.browser"
        )
    })
}

pub(crate) fn same_app(a: &RunningApp, b: &RunningApp) -> bool {
    a.pid == b.pid && a.bundle_id == b.bundle_id && a.executable_name == b.executable_name
}

pub(crate) struct Activation<E> {
    pub(crate) app: RunningApp,
    element: E,
    attribute: EditorAccess,
}

impl<E> Activation<E> {
    pub(crate) fn start<B: AxBackend<Element = E>>(
        backend: &B,
        app: &RunningApp,
        approved: &AppIdentity,
        placeholder: Option<&E>,
    ) -> Option<Self> {
        // The lookup can wait behind another activation. Recheck before probing
        // the application and again after the AX calls, just before the write.
        let approved_front = || {
            backend.is_trusted()
                && !backend.is_secure_input_enabled()
                && backend.frontmost_app().is_some_and(|front| {
                    same_app(&front, app)
                        && crate::adapter::app_identity(&front).is_ok_and(|id| id.id == approved.id)
                })
        };
        if !approved_front() {
            return None;
        }
        let web_area = match placeholder.map(|element| backend.role(element)) {
            None => false,
            Some(AttrResult::Value(role)) => match role.as_str() {
                "AXWebArea" => true,
                "AXApplication" | "AXWindow" | "AXGroup" | "AXScrollArea" | "AXUnknown" => false,
                _ => return None,
            },
            _ => return None,
        };
        // Use the same retained application element for both writes. A PID alone can
        // refer to another process by the time the original app exits.
        let element = backend.application_element(app.pid)?;
        // Electron exposes a dedicated switch. Only an absent attribute permits
        // trying the broader one. Never override an enabled or uncertain state.
        let attribute = match backend.editor_access(&element, EditorAccess::Manual) {
            AttrResult::Value(false) => EditorAccess::Manual,
            AttrResult::Missing if web_area || chromium_browser(app) => {
                if backend.editor_access(&element, EditorAccess::Enhanced)
                    != AttrResult::Value(false)
                {
                    return None;
                }
                EditorAccess::Enhanced
            }
            _ => return None,
        };
        if !approved_front() {
            return None;
        }
        match (placeholder, backend.focused_element(app.pid)) {
            (None, AttrResult::Missing) => {}
            (Some(old), AttrResult::Value(now)) if backend.elements_equal(old, &now) => {}
            _ => return None,
        }
        if !approved_front() {
            return None;
        }
        let result = backend.set_editor_access(&element, attribute, true);
        if result == AttrResult::Denied {
            return None;
        }
        // An IPC failure can arrive after the app handles the request. Keep the
        // original value so cleanup can still undo a write that took effect.
        Some(Self {
            app: app.clone(),
            element,
            attribute,
        })
    }

    pub(crate) fn restore<B: AxBackend<Element = E>>(&self, backend: &B) -> bool {
        match backend.set_editor_access(&self.element, self.attribute, false) {
            AttrResult::Value(()) | AttrResult::Missing => true,
            AttrResult::Denied | AttrResult::Error => !backend
                .running_apps()
                .iter()
                .any(|app| same_app(app, &self.app)),
        }
    }
}
