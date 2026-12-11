//! Stub macOS adapter. Native calls are unavailable until their implementations land.

use std::time::Instant;

use gram_core::{
    CaughtKey, HotkeyPolicy, Invalidation, PlatformAdapter, Trigger,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, Focus, GuardedReplace, KeyringStatus,
        LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect, SecretStore,
        SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
};

pub struct MacPlatform;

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
