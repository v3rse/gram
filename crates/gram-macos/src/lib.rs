//! Stub macOS adapter. Keychain secrets and `SMAppService` login items are implemented;
//! desktop Text access and shortcuts remain unavailable until their implementations land.

#[cfg(any(target_os = "macos", test))]
mod autostart;
mod secrets;

use std::{path::PathBuf, time::Instant};

pub use secrets::KEYCHAIN_SERVICE;

use gram_core::{
    CaughtKey, HotkeyPolicy, Invalidation, PlatformAdapter, Trigger,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, Focus, GuardedReplace, KeyringStatus,
        LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect, SecretStore,
        SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
};

#[derive(Default)]
pub struct MacPlatform {
    secrets_file: Option<PathBuf>,
}

/// The macOS shortcut defaults. No chord is reserved until the shortcut backend lands.
pub fn hotkey_policy() -> HotkeyPolicy {
    HotkeyPolicy {
        backend: "macOS",
        default_chords: ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"],
        reserved: |_| None,
    }
}

impl MacPlatform {
    /// Fail before the daemon starts the shell or touches the desktop.
    pub fn connect() -> PlatformResult<Self> {
        Err(PlatformError::Unsupported)
    }

    /// Configure the `0600` secrets fallback file path used when the Keychain is unavailable.
    pub fn with_secrets_file(mut self, path: Option<PathBuf>) -> Self {
        self.secrets_file = path;
        self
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
    async fn read(&self, _: &FieldId) -> PlatformResult<TextSnapshot> {
        Err(PlatformError::Unsupported)
    }

    async fn locate(&self, _: &FieldId, _: LocateTarget) -> PlatformResult<FieldGeometry> {
        Err(PlatformError::Unsupported)
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        Err(PlatformError::Unsupported)
    }

    async fn replace(&self, _: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        Err(PlatformError::Unsupported)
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
        Err(PlatformError::Unsupported)
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        Err(PlatformError::Unsupported)
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        Err(PlatformError::Unsupported)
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
