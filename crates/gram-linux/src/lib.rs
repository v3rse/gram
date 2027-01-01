//! Linux implementation of gram's platform adapter.

#![cfg(target_os = "linux")]

mod addon;
mod atspi;
mod autostart;
mod chromium;
mod events;
mod geometry;
mod hotkeys;
mod hyprland;
mod rewrite_blocks;
#[cfg(not(feature = "local-only"))]
mod secrets;
#[cfg(not(feature = "local-only"))]
use secrets::HostSecrets;
mod setup;
mod update;
mod write;

use std::{
    env,
    ffi::OsString,
    ops::Range,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use atspi_proxies::text::TextProxy;
use gram_core::{
    CaughtKey, HotkeyPolicy, Invalidation, PlatformAdapter, SurfacePlacement, Trigger,
    logline::Flow,
    platform::{
        AppIdentity, EventStream, FieldGeometry, FieldId, FieldIdentity, Focus, FocusedField,
        GuardedReplace, KeyringStatus, LocateTarget, PlatformError, PlatformResult, ReplaceOutcome,
        ScreenRect, SecretStore, SetupError, SetupStatus, SetupStep, TextAccessApp, TextSnapshot,
        VerifiedBuild, WriteFailure,
    },
};
use tokio::{
    sync::{Mutex, OnceCell},
    time::sleep,
};
use zbus::Connection;

pub use crate::addon::expected_version as expected_addon_version;
pub use crate::autostart::{set_user_unit, start_user_unit, systemctl_program, user_unit_enabled};
pub use crate::hotkeys::{HYPRLAND_HOTKEYS, PORTAL_HOTKEYS, hotkey_policy};
pub use crate::setup::{
    Accept, BoundKey, ChangeKind, Consent, Decline, LiveBind, OmarchySetup, OpenWindow,
    PlannedChange, SetupAdapter, SetupDirs, SetupHost, SystemHost, SystemInstall, TerminalConsent,
    apps_needing_restart, default_installed_binary, focus_needs_restart, hyprland_chord,
    installed_binary, lua_bind_line, purge_kept_data,
};
pub use crate::update::{ARCHIVE_MARKER, UpdateTools, activate_verified_build, lock_path};
use crate::{
    addon::Addon,
    atspi::{Atspi, ChromiumField, EditableField, Field, read_text, text_selection, unavailable},
    chromium::{CommitField, CommitRequest, Delivery, FieldPosition, Route},
    events::FocusTracker,
    hyprland::{Hyprland, Window},
    write::{GuardedField, LineMode, TextOffsets},
};

/// The version the running fcitx5 add-on reports, or `None` when it is not loaded.
pub async fn running_addon_version() -> Option<String> {
    let connection = Connection::session().await.ok()?;
    Addon::connect(&connection).await.ok()?.version().await
}

/// The focused app for a bug report. `window_title` is for redaction only.
pub struct ReportFocus {
    pub class: String,
    pub toolkit: Option<String>,
    /// Kept so a report can remove it from doctor text. [`Debug`] prints `<redacted>`.
    pub window_title: String,
}

impl std::fmt::Debug for ReportFocus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReportFocus")
            .field("class", &self.class)
            .field("toolkit", &self.toolkit)
            .field("window_title", &"<redacted>")
            .finish()
    }
}

/// The focused window's class and toolkit. The title is returned so a report can
/// remove it from logs; it is not an app name.
pub async fn focused_for_report() -> Option<ReportFocus> {
    let hyprland = Hyprland::from_env().ok()?;
    let window = hyprland.report_window().await.ok()??;
    let toolkit = async {
        let session = Connection::session().await.ok()?;
        let atspi = Atspi::connect(&session).await.ok()?;
        let field = atspi.focused_field(window.pid).await.ok()?.field?;
        atspi.toolkit_name(&field).await.ok()
    }
    .await;
    Some(ReportFocus {
        class: window.class,
        toolkit,
        window_title: window.title,
    })
}

/// DEBUG BUILDS ONLY. A live check sets `GRAM_DEBUG_NO_FIELD_BOUNDS` to make every
/// field look like Gecko's, which reports no bounds, so that the caret path runs
/// whatever the app reports. Release builds ignore it.
#[cfg(debug_assertions)]
fn bounds_switched_off() -> bool {
    std::env::var_os("GRAM_DEBUG_NO_FIELD_BOUNDS").is_some()
}

#[cfg(not(debug_assertions))]
fn bounds_switched_off() -> bool {
    false
}

#[derive(Clone)]
struct Target {
    id: FieldId,
    window: Window,
    field: Field,
    /// Toolkit name from AT-SPI. Known on the first read or write.
    toolkit: OnceCell<String>,
}

/// The description gram's Hyprland binds carry, so the platform can find them again.
pub fn bind_description(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Fix => "gram fix",
        Trigger::Review => "gram review",
        Trigger::Rewrite => "gram rewrite",
    }
}

/// Reads gram's keys back from Hyprland. It is separate from the platform so Settings can read
/// them again after the core owns the platform.
pub struct KeyReader(Hyprland);

impl KeyReader {
    pub async fn label(&self, trigger: Trigger) -> PlatformResult<String> {
        self.0.bind_label(bind_description(trigger)).await
    }

    /// Each key in [`Trigger::ALL`] order, `None` where Hyprland has no bind for it. An
    /// error means Hyprland could not be asked.
    pub async fn labels(&self) -> PlatformResult<[Option<String>; 3]> {
        self.0.bind_labels(Trigger::ALL.map(bind_description)).await
    }
}

pub struct LinuxPlatform {
    hyprland: Hyprland,
    atspi: Atspi,
    addon: Addon,
    #[cfg(not(feature = "local-only"))]
    secrets: HostSecrets,
    target: Mutex<Option<Arc<Target>>>,
    write: Mutex<()>,
    watch_focus: FocusTracker,
}

impl LinuxPlatform {
    pub fn key_reader(&self) -> KeyReader {
        KeyReader(self.hyprland.clone())
    }

    fn setup_session(&self) -> PlatformResult<OmarchySetup<SystemHost>> {
        OmarchySetup::from_env().map_err(|_| PlatformError::Unavailable)
    }

    pub async fn connect(session: &Connection) -> PlatformResult<Self> {
        Ok(Self {
            hyprland: Hyprland::from_env()?,
            atspi: Atspi::connect(session).await?,
            addon: Addon::connect(session).await?,
            #[cfg(not(feature = "local-only"))]
            secrets: HostSecrets::for_session(session.clone()),
            target: Mutex::new(None),
            write: Mutex::new(()),
            watch_focus: FocusTracker::default(),
        })
    }

    /// The version of gram's fcitx5 add-on, or `None` when fcitx5 has not loaded it.
    /// Compare it with [`expected_addon_version`].
    pub async fn addon_version(&self) -> Option<String> {
        self.addon.version().await
    }

    /// Ask Hyprland to focus this daemon's own Settings window when it is already open.
    pub async fn focus_own_window(&self) {
        self.hyprland.focus_own_window(std::process::id()).await;
    }

    async fn lookup_focus(&self, approved: Option<&AppIdentity>) -> PlatformResult<Option<Focus>> {
        let mut last_target = self.target.lock().await;
        // Publish only a completed lookup. Dropping this future must not
        // leave a caught key without the field it belongs to.
        let mut next = None;
        let result = self.find_target(approved, &mut next).await;
        *last_target = next;
        result
    }

    async fn find_target(
        &self,
        approved: Option<&AppIdentity>,
        next: &mut Option<Arc<Target>>,
    ) -> PlatformResult<Option<Focus>> {
        let focus_epoch = self.watch_focus.epoch();
        let Some(window) = self.hyprland.active_window().await? else {
            return Ok(None);
        };
        let app = window.app_identity()?;
        if approved.is_some_and(|expected| expected != &app) {
            return Err(PlatformError::Changed);
        }
        let settings = window.pid == std::process::id();
        let mut active = None;
        if approved.is_some()
            && (settings || crate::setup::is_chromium_class(&window.class))
            && !self.watch_focus.watching()
        {
            // Bound the extra work within this request. Never retry a failed lookup.
            active = tokio::time::timeout(Duration::from_secs(1), async {
                let saved = SystemHost.accessibility_setting().await;
                let active = self.atspi.request_active_state(saved).await?;
                if settings && active.is_some() {
                    self.atspi.wait_for_settings().await?;
                }
                Ok::<_, PlatformError>(active)
            })
            .await
            .map_err(|_| PlatformError::Unavailable)??;
            if self.hyprland.active_window().await?.as_ref() != Some(&window) {
                return Err(PlatformError::Changed);
            }
        }
        let lookup = self.atspi.focused_field(window.pid).await?;
        let settings_registration = active.filter(|_| settings);
        if lookup.field.is_none()
            && crate::setup::focus_needs_restart(&window.class, lookup.root_present)
        {
            return Err(PlatformError::NeedsRestart);
        }
        let mut field = None;
        if let Some(target) = lookup.field {
            // The Linux Setup shortcut test exercises the actual desktop write path. Every
            // other Settings field stays private, including search and Writing practice.
            if settings && !self.atspi.is_setup_shortcut_practice(&target).await {
                return Ok(None);
            }
            if let Some(registration) = settings_registration {
                self.watch_focus.keep_settings_until_watch(registration);
            }
            if !target.is_password {
                let descendant = (target.blocks.is_empty() && target.object != target.focus_owner)
                    .then_some(&target.object);
                self.watch_focus
                    .sync_focused(focus_epoch, &target.focus_owner, descendant);
            }
            let id = FieldId(format!(
                "{}:{}:{}:{}",
                window.address,
                window.pid,
                target
                    .object
                    .name_as_str()
                    .ok_or(PlatformError::Unavailable)?,
                target.object.path_as_str(),
            ));
            field = Some(FocusedField {
                id: id.clone(),
                is_password: target.is_password,
            });
            *next = Some(Arc::new(Target {
                id,
                window,
                field: target,
                toolkit: OnceCell::new(),
            }));
        }
        Ok(Some(Focus { app, field }))
    }

    async fn measure(
        &self,
        field: &FieldId,
        require_caret: bool,
    ) -> PlatformResult<(FieldGeometry, Option<SurfacePlacement>)> {
        let target = self.target_for(field).await?;
        // Check the window first. A closed window's AT-SPI objects can already be gone.
        let (window, outputs, window_output) = self.hyprland.geometry(&target.window).await?;
        self.atspi.validate(&target.field).await?;
        // Apps measure in logical pixels; a few parts measure in device pixels.
        let scale = outputs
            .iter()
            .find(|output| output.id == window_output)
            .map_or(1.0, |output| output.scale);
        let to_screen = |mut rect: ScreenRect| {
            rect.x += window.x;
            rect.y += window.y;
            rect
        };
        let view = self.atspi.view(&target.field, scale).await?;
        let bounds = view
            .bounds
            .filter(|_| !bounds_switched_off())
            .map(to_screen);
        // A corrected Qt 5 rectangle can have a usable caret even in a short
        // field. Taller editors and fields without bounds may need it as well.
        let caret = if require_caret
            || view.corrected_bounds
            || bounds.is_none_or(|bounds| wants_caret(bounds, window))
        {
            optional_caret(self.atspi.caret_rect(&target.field, scale, &view))
                .await
                .map(to_screen)
        } else {
            None
        };
        let clips: Vec<_> = view.clips.into_iter().map(to_screen).collect();
        let geometry = geometry::resolve(geometry::Measured {
            window,
            window_output,
            outputs: &outputs,
            bounds,
            caret,
            showing: view.showing,
            clips: &clips,
        })
        .ok_or(PlatformError::Unavailable)?;
        let qt = target.field.is_qt();
        let pointer = if !require_caret && geometry::needs_pointer(geometry) {
            self.hyprland.pointer().await.ok()
        } else {
            None
        };
        let placement = geometry::placement(geometry, view.corrected_bounds, qt, pointer).map(
            |mut placement| {
                // focus and verify_focus only allow the shortcut practice field in Settings.
                placement.inline_applied = target.window.pid == std::process::id();
                placement
            },
        );
        self.verify_focus(&target).await?;
        Ok((geometry, placement))
    }

    async fn snapshot(
        &self,
        target: &Target,
        max_units: Option<usize>,
    ) -> PlatformResult<TextSnapshot> {
        self.verify_focus(target).await?;
        let snapshot = match self.route(target).await? {
            Route::Commit => {
                self.atspi
                    .chromium_field(&target.field)
                    .await?
                    .snapshot()
                    .await?
            }
            Route::Toolkit => self.atspi.snapshot(&target.field, true, max_units).await?,
        };
        self.verify_focus(target).await?;
        Ok(snapshot)
    }

    async fn replace_field(
        &self,
        request: GuardedReplace<'_>,
        flow: Option<Flow>,
    ) -> PlatformResult<ReplaceOutcome> {
        let target = self.target_for(request.field).await?;
        if self.route(&target).await? == Route::Commit {
            let _write = self.write.lock().await;
            self.verify_focus(&target).await?;
            let field = self.atspi.chromium_field(&target.field).await?;
            let committed = Committed {
                platform: self,
                target: &target,
                field,
            };
            if flow == Some(Flow::Rewrite) {
                let multiline = request.expected.text.contains('\n')
                    || request
                        .edits
                        .iter()
                        .any(|edit| edit.replacement.contains('\n'));
                if !target.field.blocks.is_empty()
                    || (multiline && committed.field.is_compose_div().await?)
                {
                    return rewrite_blocks::replace(&committed, request).await;
                }
            }
            return chromium::replace(&committed, request).await;
        }
        let _write = self.write.lock().await;
        let target = self.target_for(request.field).await?;
        self.verify_focus(&target).await?;
        let live = LiveField {
            platform: self,
            editable: self.atspi.editable_field(&target.field).await?,
            text: self.atspi.text(&target.field).await?,
            target: &target,
        };
        write::replace_range(&live, request).await
    }

    async fn target_for(&self, id: &FieldId) -> PlatformResult<Arc<Target>> {
        self.target
            .lock()
            .await
            .as_ref()
            .filter(|target| target.id == *id)
            .cloned()
            .ok_or(PlatformError::Changed)
    }

    /// Chromium and Electron fields are read through a cap and written through the
    /// add-on. Everything else writes through its toolkit.
    async fn route(&self, target: &Target) -> PlatformResult<Route> {
        let toolkit = target
            .toolkit
            .get_or_try_init(|| self.atspi.toolkit_name(&target.field))
            .await?;
        Ok(Route::for_toolkit(toolkit))
    }

    async fn target_in_app(
        &self,
        app: &AppIdentity,
        field: &FieldId,
    ) -> PlatformResult<Arc<Target>> {
        let target = self.target_for(field).await?;
        if target.window.app_identity()? != *app {
            return Err(PlatformError::Changed);
        }
        self.verify_window(&target).await?;
        Ok(target)
    }

    async fn verify_focus(&self, target: &Target) -> PlatformResult<()> {
        self.verify_window(target).await?;
        self.atspi.validate(&target.field).await
    }

    async fn verify_window(&self, target: &Target) -> PlatformResult<()> {
        if self.hyprland.active_window().await?.as_ref() != Some(&target.window) {
            return Err(PlatformError::Changed);
        }
        if target.window.pid == std::process::id()
            && !self.atspi.is_setup_shortcut_practice(&target.field).await
        {
            return Err(PlatformError::Changed);
        }
        Ok(())
    }
}

impl PlatformAdapter for LinuxPlatform {
    async fn is_setup_practice(&self, field: &FieldId) -> PlatformResult<bool> {
        // Focus lookup admits only the Setup practice ID from this process.
        // verify_window checks it again before each read and write.
        Ok(self.target_for(field).await?.window.pid == std::process::id())
    }

    async fn focused_app(&self) -> PlatformResult<Option<AppIdentity>> {
        self.hyprland
            .active_window()
            .await?
            .as_ref()
            .map(Window::app_identity)
            .transpose()
    }

    async fn text_access_app(&self) -> Option<TextAccessApp> {
        let window = self.hyprland.active_window().await.ok()??;
        if self
            .atspi
            .applications_present(&[window.pid].into())
            .await
            .ok()?
            .contains(&window.pid)
        {
            return None;
        }
        let mut app = window.app_identity().ok()?;
        let class = window.class.clone();
        let (name, launcher_ready) = tokio::task::spawn_blocking(move || {
            OmarchySetup::from_env().ok()?.desktop_for_class(&class)
        })
        .await
        .ok()??;
        if self.hyprland.active_window().await.ok()?.as_ref() != Some(&window) {
            return None;
        }
        app.name = name;
        Some(TextAccessApp {
            app,
            launcher_ready,
        })
    }

    async fn focus(&self) -> PlatformResult<Option<Focus>> {
        self.lookup_focus(None).await
    }

    async fn focus_for_app(&self, app: &AppIdentity) -> PlatformResult<Option<Focus>> {
        self.lookup_focus(Some(app)).await
    }

    async fn focus_for_repeat(
        &self,
        app: &AppIdentity,
        previous: &FieldId,
    ) -> PlatformResult<Option<Focus>> {
        // Never hold the target lock across the lookup. The old Fix can
        // still need it for a caught key or a focus notification.
        let mut next = None;
        let focus = self.find_target(Some(app), &mut next).await?;
        if let Some(target) = next
            && target.id != *previous
            && !target.field.is_password
        {
            self.verify_window(&target).await?;
            self.atspi.validate_metadata(&target.field).await?;
            *self.target.lock().await = Some(target);
        }
        Ok(focus)
    }

    async fn verify_field(&self, app: &AppIdentity, field: &FieldId) -> PlatformResult<()> {
        let target = self.target_in_app(app, field).await?;
        self.atspi.validate_metadata(&target.field).await
    }

    async fn refresh_fix_field(&self, app: &AppIdentity, field: &FieldId) -> PlatformResult<()> {
        let target = self.target_in_app(app, field).await?;
        let blocks = self.atspi.refresh_blocks(&target.field).await?;
        if blocks != target.field.blocks {
            // A newer lookup may have replaced the target while we waited.
            let mut slot = self.target.lock().await;
            let current = slot
                .as_mut()
                .filter(|current| Arc::ptr_eq(current, &target))
                .ok_or(PlatformError::Changed)?;
            drop(target);
            Arc::make_mut(current).field.blocks = blocks;
        }
        Ok(())
    }

    async fn read(&self, field: &FieldId) -> PlatformResult<TextSnapshot> {
        let target = self.target_for(field).await?;
        self.snapshot(&target, None).await
    }

    async fn written_selection(
        &self,
        field: &FieldId,
        expected: &TextSnapshot,
    ) -> PlatformResult<Option<Range<usize>>> {
        let target = self.target_for(field).await?;
        self.verify_focus(&target).await?;
        if self.route(&target).await? == Route::Commit {
            let field = self.atspi.chromium_field(&target.field).await?;
            return chromium::written_selection(
                &Committed {
                    platform: self,
                    target: &target,
                    field,
                },
                expected,
            )
            .await;
        }
        self.snapshot(&target, None)
            .await?
            .selection_if_unchanged(expected)
    }

    async fn spelling_context(&self, field: &FieldId) -> Option<(String, usize)> {
        let target = self.target_for(field).await.ok()?;
        if target.window.pid == std::process::id() {
            return None;
        }
        spelling_context(
            self.snapshot(&target, Some(chromium::READ_CAP))
                .await
                .ok()?,
        )
    }

    async fn field_identity(&self, field: &FieldId) -> Option<FieldIdentity> {
        let target = self.target_for(field).await.ok()?;
        Some(FieldIdentity {
            app: target.window.app_identity().ok()?,
            toolkit: target.toolkit.get().cloned(),
        })
    }

    async fn replace_for_flow(
        &self,
        request: GuardedReplace<'_>,
        flow: Flow,
    ) -> Result<ReplaceOutcome, WriteFailure> {
        self.replace_field(request, Some(flow))
            .await
            .map_err(Into::into)
    }

    async fn replace(&self, request: GuardedReplace<'_>) -> PlatformResult<ReplaceOutcome> {
        self.replace_field(request, None).await
    }

    async fn locate(
        &self,
        field: &FieldId,
        requested: LocateTarget,
    ) -> PlatformResult<FieldGeometry> {
        if requested != LocateTarget::Field {
            return Err(PlatformError::Unsupported);
        }
        // A geometry request needs a measured caret even in a short field.
        // Ordinary field-edge surfaces keep the cheaper placement path.
        self.measure(field, true)
            .await
            .map(|(geometry, _)| geometry)
    }

    async fn locate_surface(
        &self,
        field: &FieldId,
    ) -> PlatformResult<(FieldGeometry, Option<SurfacePlacement>)> {
        self.measure(field, false).await
    }

    async fn watch(&self) -> PlatformResult<EventStream<Invalidation>> {
        self.atspi.watch(self.watch_focus.clone()).await
    }

    async fn notice_anchor(&self) -> PlatformResult<(ScreenRect, ScreenRect)> {
        self.hyprland.notice_anchor().await
    }

    async fn setup_steps(&self) -> PlatformResult<Vec<SetupStep>> {
        Ok(self.setup_session()?.steps())
    }

    async fn check_setup(&self, id: &str) -> PlatformResult<SetupStatus> {
        self.setup_session()?.check(id).await
    }

    async fn fix_setup(&self, _: &str) -> Result<(), SetupError> {
        // No generic path may edit files. The Setup page calls `OmarchySetup::fix`
        // with the consent the page is showing.
        Err(SetupError::from(PlatformError::Unsupported))
    }

    async fn reset_setup(&self, _: &str) -> Result<(), SetupError> {
        Err(SetupError::from(PlatformError::Unsupported))
    }

    fn hotkey_policy(&self) -> HotkeyPolicy {
        hotkey_policy()
    }

    async fn bind_label(&self, trigger: Trigger) -> PlatformResult<String> {
        self.key_reader().label(trigger).await
    }

    async fn review_undo_per_step(&self, field: &FieldId) -> bool {
        // Each accepted write already resolved the toolkit for this target.
        self.target_for(field).await.is_ok_and(|target| {
            target
                .toolkit
                .get()
                .is_some_and(|name| Route::for_toolkit(name) == Route::Commit)
        })
    }

    fn undo_label(&self) -> String {
        "Ctrl+Z".to_owned()
    }

    async fn can_catch_keys(&self, field: &FieldId) -> PlatformResult<bool> {
        let target = self.target_for(field).await?;
        self.verify_focus(&target).await?;
        Ok(self.addon.can_catch().await)
    }

    async fn catch_keys(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        self.catch_keys_with_notice(field, keys, deadline, || {})
            .await
    }

    async fn catch_keys_with_notice(
        &self,
        field: &FieldId,
        keys: &[CaughtKey],
        deadline: Option<Instant>,
        on_arm: impl FnOnce() + Send,
    ) -> PlatformResult<EventStream<CaughtKey>> {
        let target = self.target_for(field).await?;
        // Every check comes before the add-on starts to intercept: once it does, a key it
        // keeps must reach gram. The context is read first and the field checked after,
        // and the add-on arms only that context.
        let context = self.addon.focused_id().await?;
        self.verify_focus(&target).await?;
        on_arm();
        let stream = self.addon.catch(&context, keys, deadline).await?;
        trace_capture(keys);
        Ok(stream)
    }

    async fn open_apps(&self) -> PlatformResult<Vec<AppIdentity>> {
        self.hyprland.open_apps().await
    }

    async fn keyring_status(&self) -> PlatformResult<KeyringStatus> {
        #[cfg(not(feature = "local-only"))]
        {
            self.secrets.status().await
        }
        #[cfg(feature = "local-only")]
        {
            Err(PlatformError::Unsupported)
        }
    }

    async fn store_secret(&self, store: SecretStore, id: &str, value: &str) -> PlatformResult<()> {
        #[cfg(not(feature = "local-only"))]
        {
            self.secrets.store(store, id, value).await
        }
        #[cfg(feature = "local-only")]
        {
            let _ = (store, id, value);
            Err(PlatformError::Unsupported)
        }
    }

    async fn read_secret(&self, store: SecretStore, id: &str) -> PlatformResult<Option<String>> {
        #[cfg(not(feature = "local-only"))]
        {
            self.secrets.read(store, id).await
        }
        #[cfg(feature = "local-only")]
        {
            let _ = (store, id);
            Err(PlatformError::Unsupported)
        }
    }

    async fn autostart_enabled(&self) -> PlatformResult<bool> {
        let program = autostart::systemctl_program();
        match tokio::task::spawn_blocking(move || autostart::user_unit_enabled(&program)).await {
            Ok(result) => result,
            Err(_) => Err(PlatformError::Unavailable),
        }
    }

    async fn set_autostart(&self, enabled: bool) -> PlatformResult<()> {
        let program = autostart::systemctl_program();
        match tokio::task::spawn_blocking(move || autostart::set_user_unit(&program, enabled)).await
        {
            Ok(result) => result,
            Err(_) => Err(PlatformError::Unavailable),
        }
    }

    async fn install_and_restart(&self, build: &VerifiedBuild) -> PlatformResult<()> {
        let data = xdg_dir("XDG_DATA_HOME", ".local/share").ok_or(PlatformError::Unavailable)?;
        let tools = update::UpdateTools::system();
        let build = build.clone();
        match tokio::task::spawn_blocking(move || {
            update::activate_verified_build(&data, &tools, &build)
        })
        .await
        {
            Ok(result) => result,
            Err(_) => Err(PlatformError::Unavailable),
        }
    }
}

/// Returns an absolute path from environment variable `key`, or `None` if unset or relative.
pub fn absolute_env(key: &str) -> Option<PathBuf> {
    absolute_path(env::var_os(key))
}

/// Resolves an XDG base directory from env `var` or `$HOME/<home_subpath>`, enforcing that
/// both `var` and `HOME` are absolute paths.
pub fn xdg_dir(var: &str, home_subpath: &str) -> Option<PathBuf> {
    xdg_dir_from(env::var_os(var), env::var_os("HOME"), home_subpath)
}

/// Pure form of [`xdg_dir`] using explicit values instead of process environment.
pub fn xdg_dir_from(
    xdg: Option<OsString>,
    home: Option<OsString>,
    home_subpath: &str,
) -> Option<PathBuf> {
    absolute_path(xdg).or_else(|| absolute_path(home).map(|home| home.join(home_subpath)))
}

fn absolute_path(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}

/// A Chromium or Electron field, written through the fcitx5 add-on.
struct Committed<'a> {
    platform: &'a LinuxPlatform,
    target: &'a Target,
    field: ChromiumField<'a>,
}

impl CommitField for Committed<'_> {
    async fn verify_focus(&self) -> PlatformResult<()> {
        self.platform.verify_focus(self.target).await?;
        self.field.verify_structure().await
    }

    async fn position(
        &self,
        selection: chromium::SelectionRead,
    ) -> PlatformResult<Option<FieldPosition>> {
        self.field.position(selection).await
    }

    fn clear_requested_selection(&self) {
        self.field.clear_requested_selection();
    }

    async fn read_range(&self, range: Range<usize>) -> PlatformResult<String> {
        self.field.read(range).await
    }

    fn crosses_block_join(&self, range: &Range<usize>) -> PlatformResult<bool> {
        self.field.crosses_block_join(range)
    }

    async fn verify_move(
        &self,
        before: &FieldPosition,
        picked: &Range<usize>,
    ) -> PlatformResult<()> {
        self.field.verify_move(before, picked).await
    }

    async fn select(&self, range: Range<usize>) -> PlatformResult<()> {
        self.field.select(range).await
    }

    async fn begin_write(&self) -> PlatformResult<u64> {
        self.platform.addon.begin_write().await
    }

    async fn write_revision(&self, token: u64) -> PlatformResult<u64> {
        self.platform.addon.write_revision(token).await
    }

    async fn try_commit(&self, request: &CommitRequest<'_>) -> PlatformResult<Delivery> {
        let request = self.field.commit_request(request).await?;
        self.platform.addon.try_commit(&request).await
    }
}

/// The focused field of a [`Target`], as the guarded write sees it.
struct LiveField<'a> {
    platform: &'a LinuxPlatform,
    target: &'a Target,
    editable: EditableField<'a>,
    text: TextProxy<'a>,
}

impl GuardedField for LiveField<'_> {
    fn offsets(&self) -> TextOffsets {
        self.editable.offsets
    }

    fn line_mode(&self) -> LineMode {
        self.editable.line_mode
    }

    async fn verify(&self) -> PlatformResult<()> {
        self.platform.verify_focus(self.target).await
    }

    async fn snapshot(&self) -> PlatformResult<TextSnapshot> {
        self.platform
            .atspi
            .snapshot(&self.target.field, false, None)
            .await
    }

    async fn caret(&self) -> Option<i32> {
        self.text.caret_offset().await.ok()
    }

    async fn selection(&self) -> Option<Option<(i32, i32)>> {
        text_selection(&self.text).await.ok()
    }

    async fn delete(&self, start: i32, end: i32) -> PlatformResult<bool> {
        self.editable
            .proxy
            .delete_text(start, end)
            .await
            .map_err(unavailable)
    }

    async fn insert(&self, position: i32, text: &str) -> PlatformResult<bool> {
        // AT-SPI counts the length in bytes, as ATK does.
        let length = i32::try_from(text.len()).map_err(|_| PlatformError::InvalidRange)?;
        self.editable
            .proxy
            .insert_text(position, text, length)
            .await
            .map_err(unavailable)
    }

    fn edits_in_place(&self) -> bool {
        self.editable.in_place
    }

    async fn set_text(&self, text: &str) -> PlatformResult<bool> {
        self.editable
            .proxy
            .set_text_contents(text)
            .await
            .map_err(unavailable)
    }

    async fn text_after_write(&self, before: &str) -> PlatformResult<String> {
        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            self.verify().await?;
            let actual = read_text(&self.text, &self.target.field).await?;
            if !self.editable.asynchronous || actual != before || Instant::now() >= deadline {
                return Ok(actual);
            }
            // Gecko and Rune can reply before the app applies the accessibility edit.
            sleep(Duration::from_millis(10)).await;
        }
    }

    async fn set_caret(&self, offset: i32) {
        let _ = self.text.set_caret_offset(offset).await;
    }

    async fn settle(&self) {
        if self.editable.asynchronous {
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn set_selection(&self, anchor: i32, cursor: i32, existing: bool) {
        let _ = if existing {
            self.text.set_selection(0, anchor, cursor).await
        } else {
            self.text.add_selection(anchor, cursor).await
        };
    }
}

/// The private desktop fixtures wait for this line: the add-on holds these keys now.
fn trace_capture(keys: &[CaughtKey]) {
    if env::var_os("GRAM_TRACE_SURFACES").is_some() {
        eprintln!("capture: held {keys:?}");
    }
}

/// The longest gram waits for the caret of a tall field before it places the surfaces from
/// the field's bounds alone. Fix, Review and Rewrite wait for this before they read.
const CARET_DEADLINE: Duration = Duration::from_millis(300);

/// Whether to ask for the caret of a field that has bounds. Short fields skip the extra
/// calls.
fn wants_caret(bounds: ScreenRect, window: ScreenRect) -> bool {
    bounds.height * 3.0 >= window.height
}

fn spelling_context(snapshot: TextSnapshot) -> Option<(String, usize)> {
    if snapshot.truncated
        || snapshot.start != 0
        || snapshot.selection.is_some()
        || snapshot.text.len() > chromium::READ_CAP
    {
        return None;
    }
    // Toolkits use either characters or UTF-16 units. Decline an ambiguous
    // offset rather than guessing which word the caret follows.
    let offset = i32::try_from(snapshot.caret?).ok()?;
    let byte = write::TextOffsets::Characters
        .byte(&snapshot.text, offset)
        .ok()?;
    (write::TextOffsets::Utf16
        .byte(&snapshot.text, offset)
        .ok()?
        == byte)
        .then_some((snapshot.text, byte))
}

/// A caret lookup that only refines the placement: a failure or a slow app means none.
async fn optional_caret(
    lookup: impl Future<Output = PlatformResult<Option<ScreenRect>>>,
) -> Option<ScreenRect> {
    tokio::time::timeout(CARET_DEADLINE, lookup)
        .await
        .ok()?
        .ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spelling_requires_a_complete_snapshot_and_unambiguous_caret() {
        let snapshot = TextSnapshot {
            text: "é teh ".into(),
            start: 0,
            selection: None,
            caret: Some(6),
            truncated: false,
        };
        assert_eq!(
            spelling_context(snapshot.clone()),
            Some(("é teh ".into(), 7))
        );
        for unreliable in [
            TextSnapshot {
                text: "🦀 teh ".into(),
                ..snapshot.clone()
            },
            TextSnapshot {
                caret: None,
                ..snapshot.clone()
            },
            TextSnapshot {
                caret: Some(7),
                ..snapshot.clone()
            },
            TextSnapshot {
                truncated: true,
                ..snapshot.clone()
            },
            TextSnapshot {
                start: 1,
                ..snapshot.clone()
            },
            TextSnapshot {
                selection: Some(0..2),
                ..snapshot.clone()
            },
            TextSnapshot {
                text: "a".repeat(chromium::READ_CAP + 1),
                ..snapshot
            },
        ] {
            assert_eq!(spelling_context(unreliable), None);
        }
    }

    fn rect(height: f64) -> ScreenRect {
        ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height,
        }
    }

    #[test]
    fn only_a_field_a_third_of_the_window_high_asks_for_the_caret() {
        assert!(!wants_caret(rect(199.0), rect(600.0)));
        assert!(wants_caret(rect(200.0), rect(600.0)));
    }

    #[tokio::test]
    async fn a_caret_that_answers_is_used() {
        let caret = optional_caret(async { Ok(Some(rect(18.0))) }).await;
        assert_eq!(caret, Some(rect(18.0)));
    }

    #[tokio::test]
    async fn a_failed_caret_query_means_no_caret() {
        let caret = optional_caret(async { Err(PlatformError::Unavailable) }).await;
        assert_eq!(caret, None);
    }

    // The paused clock jumps to the next timer, so the wait is measured exactly.
    #[tokio::test(start_paused = true)]
    async fn a_caret_query_that_never_returns_is_given_up() {
        let started = tokio::time::Instant::now();
        assert_eq!(optional_caret(std::future::pending()).await, None);
        let waited = started.elapsed();
        assert!(waited >= CARET_DEADLINE, "{waited:?}");
        assert!(
            waited < CARET_DEADLINE + Duration::from_millis(10),
            "{waited:?}"
        );
    }

    #[test]
    fn debug_hides_the_window_title() {
        let focus = ReportFocus {
            class: "firefox".into(),
            toolkit: Some("gtk".into()),
            window_title: "Quarterly plan — secret window title".into(),
        };
        let text = format!("{focus:?}");
        assert!(text.contains("firefox"), "{text}");
        assert!(text.contains("gtk"), "{text}");
        assert!(text.contains("<redacted>"), "{text}");
        assert!(!text.contains("Quarterly"), "{text}");
        assert!(!text.contains("secret"), "{text}");
    }
}
