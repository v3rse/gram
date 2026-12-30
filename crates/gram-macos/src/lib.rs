//! macOS platform adapter (`PlatformAdapter`).
//!
//! Focus, app identity, secure-field detection, text read, and guarded text replace over
//! Accessibility live in [`adapter`], [`offsets`], and `write` (portable and unit-tested
//! on all targets) backed by native `ApplicationServices` / `Carbon` / `AppKit` FFI on
//! macOS. Field geometry, display work areas and the notice anchor live in [`geometry`];
//! the focus watch's rules live in [`watch`] and its `AXObserver` thread in `observe`.
//! Keychain secrets (with host-configured `0600` file fallback) and `SMAppService.mainApp`
//! login items live in `secrets` and `autostart`. Card keys and Undo use a lease-scoped event
//! tap. Setup checks and clears the app’s Accessibility permission.

pub mod adapter;
#[cfg(any(target_os = "macos", test))]
mod autostart;
mod editor_access;
pub mod geometry;
#[cfg(any(target_os = "macos", test))]
mod keytap;
#[cfg(target_os = "macos")]
mod observe;
pub mod offsets;
pub mod pasteboard;
#[cfg(not(feature = "local-only"))]
mod secrets;
#[cfg(any(target_os = "macos", test))]
mod setup;
mod shortcuts;
#[cfg(target_os = "macos")]
pub mod status_item;
#[cfg(target_os = "macos")]
mod sys;
pub mod watch;
mod write;

#[cfg(not(feature = "local-only"))]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[cfg(not(feature = "local-only"))]
pub use secrets::KEYCHAIN_SERVICE;
#[cfg(target_os = "macos")]
pub use setup::ACCESSIBILITY;
pub const BUNDLE_ID: &str = "io.github.v3rse.gram";
pub use shortcuts::hotkey_policy;

use gram_core::{
    CaughtKey, HotkeyPolicy, Invalidation, PlatformAdapter, Trigger,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, FieldIdentity, Focus, GuardedReplace,
        KeyringStatus, LocateTarget, PlatformError, PlatformResult, ReplaceOutcome, ScreenRect,
        SecretStore, SetupError, SetupStatus, SetupStep, TextSnapshot, VerifiedBuild,
    },
};

/// macOS `PlatformAdapter` implementation.
///
/// On non-macOS hosts this type still builds so workspace checks run everywhere, and
/// fails closed with [`PlatformError::Unsupported`].
#[cfg_attr(not(target_os = "macos"), derive(Default))]
pub struct MacPlatform {
    #[cfg(target_os = "macos")]
    inner: Arc<adapter::MacAdapter<sys::SysBackend>>,
    #[cfg(target_os = "macos")]
    registered_shortcuts: Mutex<[Option<String>; 3]>,
    #[cfg(target_os = "macos")]
    rewrite_tap: keytap::RewriteTap,
    #[cfg(not(feature = "local-only"))]
    secrets_file: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
impl Drop for MacPlatform {
    fn drop(&mut self) {
        self.inner.shut_down_editor_access();
    }
}

impl MacPlatform {
    /// Check the identity used by Service Management before changing a login item.
    #[cfg(target_os = "macos")]
    pub fn is_gram_bundle() -> bool {
        use core_foundation::{
            base::TCFType,
            bundle::{CFBundle, CFBundleGetIdentifier},
            string::CFString,
        };

        // SAFETY: The identifier is borrowed from the main bundle and can be null for a CLI.
        let identifier =
            unsafe { CFBundleGetIdentifier(CFBundle::main_bundle().as_concrete_TypeRef()) };
        !identifier.is_null()
            && unsafe { CFString::wrap_under_get_rule(identifier) } == CFString::new(BUNDLE_ID)
    }

    #[cfg(target_os = "macos")]
    #[cfg(not(feature = "local-only"))]
    pub async fn clear_keychain() -> PlatformResult<()> {
        run_blocking(secrets::clear_keychain).await
    }

    /// Connect to macOS workspace and Accessibility services.
    ///
    /// Succeeds on macOS even before Accessibility permission is granted so app identity
    /// (`focused_app`, `open_apps`) and setup checks remain available; `focus` and `read`
    /// return [`PlatformError::AccessDenied`] until permission is granted.
    #[cfg(target_os = "macos")]
    pub fn connect() -> PlatformResult<Self> {
        let inner = Arc::new(adapter::MacAdapter::new(sys::SysBackend));
        let adapter = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("gram-ax-editor-access".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let Some(adapter) = adapter.upgrade() else {
                        break;
                    };
                    adapter.reap_editor_access();
                }
            })
            .map_err(|_| PlatformError::Unavailable)?;
        Ok(Self {
            inner,
            registered_shortcuts: Mutex::default(),
            rewrite_tap: keytap::RewriteTap::default(),
            #[cfg(not(feature = "local-only"))]
            secrets_file: None,
        })
    }

    /// Fail closed on non-macOS targets.
    #[cfg(not(target_os = "macos"))]
    pub fn connect() -> PlatformResult<Self> {
        Err(PlatformError::Unsupported)
    }

    /// Configure the `0600` secrets fallback file path used when the Keychain is unavailable.
    #[cfg(not(feature = "local-only"))]
    pub fn with_secrets_file(mut self, path: Option<PathBuf>) -> Self {
        self.secrets_file = path;
        self
    }

    /// Record the shortcuts the shell registered, in `Trigger::ALL` order.
    #[cfg(target_os = "macos")]
    pub fn set_registered_shortcuts(&self, labels: [Option<String>; 3]) {
        *self.registered_shortcuts.lock().unwrap() = labels;
    }

    #[cfg(target_os = "macos")]
    pub fn registered_shortcuts(&self) -> [Option<String>; 3] {
        self.registered_shortcuts.lock().unwrap().clone()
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
            let inner = Arc::clone(&self.inner);
            let field = field.clone();
            run_blocking(move || inner.read(&field)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = field;
            Err(PlatformError::Unsupported)
        }
    }

    #[cfg(target_os = "macos")]
    async fn rewrite_blank_lines(
        &self,
        field: &FieldId,
        text: &str,
        range: std::ops::Range<usize>,
    ) -> PlatformResult<Vec<usize>> {
        let inner = Arc::clone(&self.inner);
        let field = field.clone();
        let text = text.to_owned();
        run_blocking(move || inner.rewrite_blank_lines(&field, &text, range)).await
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
            let inner = Arc::clone(&self.inner);
            let field = field.clone();
            run_blocking(move || inner.locate(&field, target)).await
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
            let inner = Arc::clone(&self.inner);
            run_blocking(move || inner.notice_anchor()).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        self.replace_for_flow(request, gram_core::logline::Flow::Fix)
            .await
            .map_err(|failure| failure.error)
    }

    async fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        flow: gram_core::logline::Flow,
    ) -> Result<ReplaceOutcome, gram_core::platform::WriteFailure> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let field = request.field.clone();
            let expected = request.expected.clone();
            let guard = request.guard;
            let edits = request.edits.to_vec();
            run_blocking(move || {
                Ok(inner.replace_for_flow(
                    GuardedReplace {
                        field: &field,
                        expected: &expected,
                        guard,
                        edits: &edits,
                    },
                    flow,
                ))
            })
            .await?
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (request, flow);
            Err(PlatformError::Unsupported.into())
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
        #[cfg(target_os = "macos")]
        return Ok(vec![SetupStep {
            id: ACCESSIBILITY.into(),
            title: "Accessibility".into(),
            depends_on: Vec::new(),
            needs_app_restart: false,
        }]);
        #[cfg(not(target_os = "macos"))]
        Err(PlatformError::Unsupported)
    }

    async fn check_setup(&self, id: &str) -> PlatformResult<SetupStatus> {
        #[cfg(target_os = "macos")]
        if id == ACCESSIBILITY {
            return Ok(setup::check_accessibility());
        }
        let _ = id;
        Err(PlatformError::Unsupported)
    }

    async fn fix_setup(&self, id: &str) -> Result<(), SetupError> {
        #[cfg(target_os = "macos")]
        if id == ACCESSIBILITY {
            return tokio::task::spawn_blocking(setup::open_accessibility_settings)
                .await
                .map_err(|_| PlatformError::Unavailable)?;
        }
        let _ = id;
        Err(PlatformError::Unsupported.into())
    }

    async fn reset_setup(&self, id: &str) -> Result<(), SetupError> {
        #[cfg(target_os = "macos")]
        if id == ACCESSIBILITY {
            return tokio::task::spawn_blocking(setup::reset_accessibility)
                .await
                .map_err(|_| PlatformError::Unavailable)?;
        }
        let _ = id;
        Err(PlatformError::Unsupported.into())
    }

    fn hotkey_policy(&self) -> HotkeyPolicy {
        hotkey_policy()
    }

    async fn bind_label(&self, trigger: Trigger) -> PlatformResult<String> {
        #[cfg(target_os = "macos")]
        {
            let index = Trigger::ALL
                .iter()
                .position(|&item| item == trigger)
                .unwrap();
            self.registered_shortcuts.lock().unwrap()[index]
                .clone()
                .ok_or(PlatformError::Unavailable)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = trigger;
            Err(PlatformError::Unsupported)
        }
    }

    fn undo_label(&self) -> String {
        "Cmd+Z".into()
    }

    async fn can_catch_keys(&self, field: &FieldId) -> PlatformResult<bool> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let field = field.clone();
            run_blocking(move || keytap::native::can_catch(&inner, &field)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = field;
            Err(PlatformError::Unsupported)
        }
    }

    async fn catch_keys(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        #[cfg(target_os = "macos")]
        {
            if keys.is_empty() {
                return Err(PlatformError::Unsupported);
            }
            let deadline = deadline.ok_or(PlatformError::Unsupported)?;
            keytap::native::catch(
                Arc::clone(&self.inner),
                &self.rewrite_tap,
                field.clone(),
                keys,
                deadline,
            )
            .await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (field, keys, deadline);
            Err(PlatformError::Unsupported)
        }
    }

    async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            run_blocking(move || inner.focused_app()).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let lookup = inner.begin_lookup();
            run_blocking(move || inner.focus_at(lookup, None)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn focus_for_app(&self, app: &AppIdentity) -> PlatformResult<Option<Focus>> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let app = app.clone();
            let lookup = inner.begin_lookup();
            run_blocking(move || inner.focus_at(lookup, Some(&app))).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = app;
            Err(PlatformError::Unsupported)
        }
    }

    async fn focus_for_repeat(
        &self,
        app: &AppIdentity,
        previous: &FieldId,
    ) -> PlatformResult<Option<Focus>> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let app = app.clone();
            let lookup = inner.begin_lookup();
            let found = run_blocking(move || inner.lookup_at(lookup, Some(&app))).await?;
            self.inner.publish_focus(found, Some(previous))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (app, previous);
            Err(PlatformError::Unsupported)
        }
    }

    async fn verify_field(&self, app: &AppIdentity, field: &FieldId) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            let (app, field) = (app.clone(), field.clone());
            run_blocking(move || inner.verify_field(&app, &field)).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (app, field);
            Err(PlatformError::Unsupported)
        }
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        #[cfg(target_os = "macos")]
        {
            let inner = Arc::clone(&self.inner);
            run_blocking(move || inner.open_apps()).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
        #[cfg(all(target_os = "macos", not(feature = "local-only")))]
        {
            let file = self.secrets_file.clone();
            run_blocking(move || secrets::for_app(file).status()).await
        }
        #[cfg(not(all(target_os = "macos", not(feature = "local-only"))))]
        Err(PlatformError::Unsupported)
    }

    async fn store_secret(&self, store: SecretStore, id: &str, value: &str) -> PlatformResult<()> {
        #[cfg(all(target_os = "macos", not(feature = "local-only")))]
        {
            let file = self.secrets_file.clone();
            let id = id.to_owned();
            let value = value.to_owned();
            run_blocking(move || secrets::for_app(file).store(store, &id, &value)).await
        }
        #[cfg(not(all(target_os = "macos", not(feature = "local-only"))))]
        {
            let _ = (store, id, value);
            Err(PlatformError::Unsupported)
        }
    }

    async fn read_secret(&self, store: SecretStore, id: &str) -> PlatformResult<Option<String>> {
        #[cfg(all(target_os = "macos", not(feature = "local-only")))]
        {
            let file = self.secrets_file.clone();
            let id = id.to_owned();
            run_blocking(move || secrets::for_app(file).read(store, &id)).await
        }
        #[cfg(not(all(target_os = "macos", not(feature = "local-only"))))]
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
