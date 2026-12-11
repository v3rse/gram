//! macOS platform adapter (`PlatformAdapter`).
//!
//! Focus, app identity, secure-field detection, text read, and guarded text replace over
//! Accessibility live in [`adapter`], [`offsets`], and `write` (portable and unit-tested
//! on all targets) backed by native `ApplicationServices` / `Carbon` / `AppKit` FFI on
//! macOS. Operations owned by later macOS tickets (geometry, watch, shortcuts, Keychain,
//! setup) remain [`PlatformError::Unsupported`].

pub mod adapter;
pub mod offsets;
#[cfg(target_os = "macos")]
mod sys;
mod write;

use std::time::Instant;

use gram_core::{
    CaughtKey, HotkeyPolicy, Invalidation, PlatformAdapter, Trigger,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, FieldIdentity, Focus, GuardedReplace,
        KeyringStatus, LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect,
        SecretStore, SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
};

/// The macOS shortcut defaults. No chord is reserved until the shortcut backend lands.
pub fn hotkey_policy() -> HotkeyPolicy {
    HotkeyPolicy {
        backend: "macOS",
        default_chords: ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"],
        reserved: |_| None,
    }
}

/// macOS `PlatformAdapter` implementation.
///
/// On non-macOS hosts this type still builds so workspace checks run everywhere, and
/// fails closed with [`PlatformError::Unsupported`].
pub struct MacPlatform {
    #[cfg(target_os = "macos")]
    inner: adapter::MacAdapter<sys::SysBackend>,
}

impl MacPlatform {
    /// Connect to macOS workspace and Accessibility services.
    ///
    /// Succeeds on macOS even before Accessibility permission is granted so app identity
    /// (`focused_app`, `open_apps`) and setup checks remain available; `focus` and `read`
    /// return [`PlatformError::AccessDenied`] until permission is granted.
    #[cfg(target_os = "macos")]
    pub fn connect() -> PlatformResult<Self> {
        Ok(Self {
            inner: adapter::MacAdapter::new(sys::SysBackend),
        })
    }

    /// Fail closed on non-macOS targets.
    #[cfg(not(target_os = "macos"))]
    pub fn connect() -> PlatformResult<Self> {
        Err(PlatformError::Unsupported)
    }

    /// Whether the current process has macOS Accessibility permission (`AXIsProcessTrusted`).
    #[cfg(target_os = "macos")]
    pub fn is_process_trusted() -> bool {
        sys::SysBackend::is_process_trusted()
    }

    /// Always `false` on non-macOS targets.
    #[cfg(not(target_os = "macos"))]
    pub fn is_process_trusted() -> bool {
        false
    }

    /// Whether macOS Secure Event Input is currently active (`IsSecureEventInputEnabled`).
    #[cfg(target_os = "macos")]
    pub fn is_secure_event_input_enabled() -> bool {
        sys::SysBackend::is_secure_event_input_enabled()
    }

    /// Always `false` on non-macOS targets.
    #[cfg(not(target_os = "macos"))]
    pub fn is_secure_event_input_enabled() -> bool {
        false
    }
}

impl PlatformAdapter for MacPlatform {
    async fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        #[cfg(target_os = "macos")]
        {
            self.inner.read(field)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = field;
            Err(PlatformError::Unsupported)
        }
    }

    async fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        #[cfg(target_os = "macos")]
        {
            self.inner.field_identity(field)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = field;
            None
        }
    }

    async fn locate(&self, _: &FieldId, _: LocateTarget) -> PlatformResult<FieldGeometry> {
        Err(PlatformError::Unsupported)
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        Err(PlatformError::Unsupported)
    }

    async fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        #[cfg(target_os = "macos")]
        {
            self.inner.replace(request)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = request;
            Err(PlatformError::Unsupported)
        }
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
        Err(PlatformError::Unsupported)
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
        #[cfg(target_os = "macos")]
        {
            self.inner.focused_app()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        #[cfg(target_os = "macos")]
        {
            self.inner.focus()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        #[cfg(target_os = "macos")]
        {
            self.inner.open_apps()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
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
