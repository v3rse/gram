use gram_core::platform::AppIdentity;

use crate::adapter::{AttrResult, AxBackend, RunningApp};

/// Per-process switches exposed by Chromium and Electron.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorAccess {
    Enhanced,
    Manual,
}

pub(crate) fn for_app(app: &RunningApp) -> Option<EditorAccess> {
    if !app.regular {
        return None;
    }
    match app.bundle_id.as_deref()?.to_ascii_lowercase().as_str() {
        "com.google.chrome"
        | "com.google.chrome.beta"
        | "com.google.chrome.canary"
        | "com.google.chrome.dev"
        | "org.chromium.chromium"
        | "com.brave.browser"
        | "com.microsoft.edgemac"
        | "com.vivaldi.vivaldi"
        | "company.thebrowser.browser" => Some(EditorAccess::Enhanced),
        "com.tinyspeck.slackmacgap"
        | "com.microsoft.vscode"
        | "com.microsoft.vscodeinsiders"
        | "com.hnc.discord"
        | "com.hnc.discordptb"
        | "com.hnc.discordcanary"
        | "notion.id"
        | "md.obsidian"
        | "com.github.electron" => Some(EditorAccess::Manual),
        _ => None,
    }
}

/// Gecko exposes web selections without Chromium's renderer activation switches.
pub(crate) fn uses_web_keys(app: &RunningApp) -> bool {
    for_app(app).is_some()
        || app.bundle_id.as_deref().is_some_and(|id| {
            matches!(
                id.to_ascii_lowercase().as_str(),
                "org.mozilla.firefox"
                    | "org.mozilla.firefoxdeveloperedition"
                    | "org.mozilla.nightly"
                    | "app.zen-browser.zen"
                    | "app.zen-browser.zen.twilight"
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
        attribute: EditorAccess,
    ) -> Option<Self> {
        // Use the same retained application element for both writes. A PID alone can
        // refer to another process by the time the original app exits.
        let element = backend.application_element(app.pid)?;
        if backend.editor_access(&element, attribute) != AttrResult::Value(false) {
            return None;
        }
        let front = backend.frontmost_app()?;
        if !same_app(&front, app)
            || crate::adapter::app_identity(&front).ok()?.id != approved.id
            || backend.is_secure_input_enabled()
        {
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
