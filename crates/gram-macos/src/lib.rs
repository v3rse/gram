//! macOS platform adapter (`PlatformAdapter`).
//!
//! Focus, app identity, secure-field detection, text read, and guarded text replace over
//! Accessibility live in [`adapter`], [`offsets`], and `write` (portable and unit-tested
//! on all targets) backed by native `ApplicationServices` / `Carbon` / `AppKit` FFI on
//! macOS. Field geometry, display work areas and the notice anchor live in [`geometry`];
//! the focus watch's rules live in [`watch`] and its `AXObserver` thread in `observe`.
//! Keychain secrets (with host-configured `0600` file fallback) and `SMAppService.mainApp`
//! login items live in `secrets` and `autostart`. Operations owned by later macOS tickets
//! (shortcuts, setup) remain [`PlatformError::Unsupported`].

pub mod adapter;
#[cfg(any(target_os = "macos", test))]
mod autostart;
pub mod geometry;
#[cfg(target_os = "macos")]
mod observe;
pub mod offsets;
mod secrets;
#[cfg(target_os = "macos")]
mod sys;
pub mod watch;
mod write;

use std::{path::PathBuf, time::Instant};

pub use secrets::KEYCHAIN_SERVICE;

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
#[cfg_attr(not(target_os = "macos"), derive(Default))]
pub struct MacPlatform {
    #[cfg(target_os = "macos")]
    inner: adapter::MacAdapter<sys::SysBackend>,
    secrets_file: Option<PathBuf>,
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
            secrets_file: None,
        })
    }

    /// Fail closed on non-macOS targets.
    #[cfg(not(target_os = "macos"))]
    pub fn connect() -> PlatformResult<Self> {
        Err(PlatformError::Unsupported)
    }

    /// Configure the `0600` secrets fallback file path used when the Keychain is unavailable.
    pub fn with_secrets_file(mut self, path: Option<PathBuf>) -> Self {
        self.secrets_file = path;
        self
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

#[cfg(target_os = "macos")]
async fn run_blocking<T, F>(f: F) -> PlatformResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> PlatformResult<T> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => match handle.spawn_blocking(f).await {
            Ok(result) => result,
            Err(_) => Err(PlatformError::Unavailable),
        },
        Err(_) => f(),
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

    async fn locate(&self, field: &FieldId, target: LocateTarget) -> PlatformResult<FieldGeometry> {
        #[cfg(target_os = "macos")]
        {
            self.inner.locate(field, target)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (field, target);
            Err(PlatformError::Unsupported)
        }
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        #[cfg(target_os = "macos")]
        {
            self.inner.notice_anchor()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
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
        #[cfg(target_os = "macos")]
        {
            observe::watch(self.inner.watch_hub())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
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
        #[cfg(target_os = "macos")]
        {
            let file = self.secrets_file.clone();
            run_blocking(move || secrets::for_app(file).status()).await
        }
        #[cfg(not(target_os = "macos"))]
        Err(PlatformError::Unsupported)
    }

    async fn store_secret(&self, store: SecretStore, id: &str, value: &str) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        {
            let file = self.secrets_file.clone();
            let id = id.to_owned();
            let value = value.to_owned();
            run_blocking(move || secrets::for_app(file).store(store, &id, &value)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (store, id, value);
            Err(PlatformError::Unsupported)
        }
    }

    async fn read_secret(&self, store: SecretStore, id: &str) -> PlatformResult<Option<String>> {
        #[cfg(target_os = "macos")]
        {
            let file = self.secrets_file.clone();
            let id = id.to_owned();
            run_blocking(move || secrets::for_app(file).read(store, &id)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (store, id);
            Err(PlatformError::Unsupported)
        }
    }

    async fn autostart_enabled(&self) -> PlatformResult<bool> {
        #[cfg(target_os = "macos")]
        {
            run_blocking(autostart::login_item_enabled).await
        }
        #[cfg(not(target_os = "macos"))]
        Err(PlatformError::Unsupported)
    }

    async fn set_autostart(&self, enabled: bool) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        {
            run_blocking(move || autostart::set_login_item(enabled)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = enabled;
            Err(PlatformError::Unsupported)
        }
    }

    async fn install_and_restart(&self, _: &VerifiedBuild) -> PlatformResult<()> {
        Err(PlatformError::Unsupported)
    }
}
