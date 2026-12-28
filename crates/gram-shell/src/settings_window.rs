//! Rune creates a window at the end of the UI turn. Keep callbacks tied to
//! that window even if Settings has since closed and opened again.

pub(crate) struct SettingsWindow<T> {
    generation: u64,
    handle: Option<T>,
}

impl<T: Clone> SettingsWindow<T> {
    pub(crate) const fn new() -> Self {
        Self {
            generation: 0,
            handle: None,
        }
    }

    /// Return the existing window to raise, or queue creation once.
    pub(crate) fn request(&mut self, create: impl FnOnce(u64) -> T) -> Option<T> {
        if let Some(window) = &self.handle {
            return Some(window.clone());
        }
        self.generation += 1;
        self.handle = Some(create(self.generation));
        None
    }

    pub(crate) fn is_current(&self, generation: u64) -> bool {
        self.handle.is_some() && self.generation == generation
    }

    pub(crate) fn close(&mut self, generation: u64) -> bool {
        if !self.is_current(generation) {
            return false;
        }
        self.handle = None;
        true
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod macos {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy as Policy};

    fn policy_change(current: Policy, open: bool) -> Option<Policy> {
        let target = if open {
            Policy::Regular
        } else {
            Policy::Accessory
        };
        (current != target).then_some(target)
    }

    fn set_policy(app: &NSApplication, open: bool) {
        if let Some(policy) = policy_change(app.activationPolicy(), open)
            && !app.setActivationPolicy(policy)
        {
            eprintln!("gram: macOS declined the Settings activation policy change");
        }
    }

    pub(crate) fn raise(handle: &rune::WindowHandle) {
        // A second request can arrive before Rune creates the window. In
        // that case on_ready will handle it. Never guess from the key window:
        // the daemon also owns nonactivating panels.
        let Some(number) = handle.window_number() else {
            return;
        };
        let mtm = MainThreadMarker::new().expect("Settings runs on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        let Some(window) = app.windowWithWindowNumber(number as isize) else {
            return;
        };
        set_policy(&app, true);
        if app.isHidden() {
            app.unhide(None);
        }
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
        app.activate();
        window.makeKeyAndOrderFront(None);
        // Activation is cooperative on macOS 14+. Order Settings above other
        // apps even if AppKit has not granted keyboard focus yet.
        if !app.isActive() {
            window.orderFrontRegardless();
        }
    }

    pub(crate) fn restore_accessory() {
        let mtm = MainThreadMarker::new().expect("Settings runs on the main thread");
        set_policy(&NSApplication::sharedApplication(mtm), false);
    }

    #[test]
    fn only_settings_visibility_changes_require_a_policy_switch() {
        assert_eq!(
            policy_change(Policy::Accessory, true),
            Some(Policy::Regular)
        );
        assert_eq!(policy_change(Policy::Regular, true), None);
        assert_eq!(
            policy_change(Policy::Regular, false),
            Some(Policy::Accessory)
        );
        assert_eq!(policy_change(Policy::Accessory, false), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_requests_raise_one_window_until_it_closes() {
        let mut settings = SettingsWindow::new();
        assert_eq!(settings.request(|id| id), None);
        let id = settings.request(|_| panic!("duplicate window")).unwrap();
        assert!(settings.is_current(id));
        assert_eq!(settings.request(|_| unreachable!()), Some(id));
        assert!(settings.close(id));
        assert!(!settings.is_current(id));
        assert!(!settings.close(id));
    }

    #[test]
    fn old_callbacks_cannot_raise_or_close_a_replacement() {
        let mut settings = SettingsWindow::new();
        settings.request(|id| id);
        let old = settings.request(|_| unreachable!()).unwrap();
        assert!(settings.close(old));
        settings.request(|id| id);
        let current = settings.request(|_| unreachable!()).unwrap();
        assert!(!settings.is_current(old));
        assert!(!settings.close(old));
        assert!(settings.is_current(current));
        assert!(settings.close(current));
    }
}
