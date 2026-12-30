//! Draw gram's field-edge surfaces and Settings window with Rune.

mod finish;
mod icon;
#[cfg(any(target_os = "macos", test))]
mod mac_shortcuts;
mod platform;
mod settings;
mod settings_window;

pub use icon::{APP_ICON_NAME, APP_ICON_PNG, SYMBOLIC_ICON_NAME, SYMBOLIC_ICON_SVG};
pub use settings::{
    AvailableUpdate, Feedback, KeyInfo, LocalDownloadState, OnChange, OnFeedback, OnListApps,
    OnPractice, OnPracticeSpelling, OnPublish, OnSetup, OpenApp, RewriteChoice, RewriteView,
    SettingsChange, SettingsInfo, SettingsSave, SetupAction, ShownChange, THIRD_PARTY_LICENSES,
};

/// The Mac host and Help renderer must agree on the step with the in-window sample.
pub const MAC_TRY_IT: &str = "mac-try-it";

/// Replace what an open or future Settings window is showing.
pub fn publish_settings(info: SettingsInfo) {
    settings::publish(info);
}

mod rewrite_card;

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use finish::Finish;
use gram_core::{
    ChangeCard, Notice, ORB_HALO, REVIEW_CARD_HEIGHT, ReviewAction, ReviewCard, ReviewMark,
    RewriteAction, RewriteCard, SurfaceFrame, SurfacePlacement, SurfaceState, SurfaceTheme,
    platform::ScreenRect,
};
use rune::{
    App, AppHandle, AppSpec, Color, Compositor, Cursor, Cx, Display, El, KeyPolicy, OverlayHandle,
    OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec, RunOptions, Shadow,
    Spring, TextStyle, Tx, WindowHandle, WindowSpec, col, color::srgb_decode, compose::Frame, el,
    row, text,
};

const NAMESPACE: &str = "gram-status";
/// The Wayland app id: it matches `gram.desktop`, so the launcher icon and window rules apply.
const APP_ID: &str = "gram";
const FRAME: Duration = Duration::from_millis(16);
const REST_FRAME: Duration = Duration::from_millis(100);
const ENTRANCE: f32 = 0.16;
const FOLD: f32 = 0.10;
const ORB_FADE: f32 = 0.08;
const FADE: f32 = 0.11;
const KEEP_WARM: Duration = Duration::from_secs(5 * 60);
/// The orb's glow when motion is reduced or resting on an open pop-up.
const STEADY_GLOW: f32 = 0.7;
pub use gram_core::SHADOW_MARGIN_SIDE;
/// Transparent shadow padding on the side away from the field (`5.0 + 12.0`).
pub const SHADOW_MARGIN_AWAY: f64 = 17.0;

static OPEN_SETTINGS: Mutex<Option<bool>> = Mutex::new(None);

thread_local! {
    /// The Settings window, on the UI thread: created on open, gone when closed.
    static SETTINGS: RefCell<settings_window::SettingsWindow<WindowHandle>> =
        const { RefCell::new(settings_window::SettingsWindow::new()) };
}

/// Runs on the UI thread when the daemon wakes the host app.
fn host_poll(_: &mut (), _: f64, _: &mut Tx) -> bool {
    let request = OPEN_SETTINGS.lock().unwrap().take();
    if let Some(first_run) = request {
        let existing = SETTINGS.with_borrow_mut(|window| {
            window.request(|generation| create_settings(first_run, generation))
        });
        if let Some(open) = existing {
            settings::show_setup(first_run);
            open.open();
            #[cfg(target_os = "macos")]
            settings_window::macos::raise(&open);
        } else {
            settings::settings_visibility(true);
        }
    }
    false
}

fn create_settings(first_run: bool, generation: u64) -> WindowHandle {
    let app = App::new(settings::spec(first_run))
        .init(move || {
            let mut model = settings::Model::new(first_run);
            model.window_generation = generation;
            model
        })
        .float_on_open()
        .on_focus(settings::Model::window_focus)
        .on_close(|model, _| {
            if SETTINGS.with_borrow_mut(|window| window.close(model.window_generation)) {
                settings::settings_visibility(false);
                #[cfg(target_os = "macos")]
                settings_window::macos::restore_accessory();
            }
        });
    #[cfg(target_os = "macos")]
    let app = app.on_ready(move |handle| {
        if SETTINGS.with_borrow(|window| window.is_current(generation)) {
            settings_window::macos::raise(handle);
        }
    });
    rune::open_window(WindowSpec::from_app("gram-settings", app))
}

/// Run only the Settings window, for a visual check: `cargo run -p gram-shell --example settings`.
/// Rune's own flags apply, such as `--snap out.png` for a headless picture.
pub fn run_settings_preview(info: SettingsInfo) {
    rune::set_app_id(APP_ID);
    icon::apply_app_icon();
    let first_run = settings::prepare_onboarding_preview();
    // The preview has no platform to ask, so the picker lists sample windows.
    let sample = SettingsInfo {
        open_apps: Some(Ok(["firefox", "kitty", "org.example.Vault"]
            .map(|class| OpenApp {
                id: class.to_ascii_lowercase(),
                name: gram_core::friendly_app_name(class),
            })
            .to_vec())),
        ..info.clone()
    };
    settings::set_on_list_apps(Arc::new(move || settings::publish(sample.clone())));
    settings::publish(info);
    settings::set_on_change(Arc::new(|_| Ok(SettingsSave::Applied)));
    rune::run(settings::spec(first_run));
}

/// Run Rune's event loop on the main thread.
pub fn run(start: impl FnOnce(Shell) + 'static) {
    rune::set_app_id(APP_ID);
    icon::apply_app_icon();
    rune::orderly_exit();
    rune::run_windows_with_args(RunOptions { accessory: true }, [], move |displays| {
        let spec = AppSpec {
            poll: Some(host_poll),
            ..AppSpec::new("gram", (1.0, 1.0), || (), |_, _| el())
        };
        let mut app = App::new(spec).windowless();
        let displays = displays.to_vec();
        let screens = Arc::new(Mutex::new(platform::current_screens(&displays)));
        let high_contrast = Arc::new(AtomicBool::new(platform::prefers_high_contrast()));
        let overlay = Arc::new(
            app.overlay(
                OverlaySpec::new(NAMESPACE, (1.0, 1.0), view)
                    .options(OverlayOptions {
                        keys: KeyPolicy::None,
                        input: OverlayInput::None,
                        level: OverlayLevel::AboveStatus,
                        ..Default::default()
                    })
                    .poll(animate)
                    .compositor(DrawRenderer::default()),
                Visual {
                    reduced_motion: platform::prefers_reduced_motion(),
                    high_contrast: high_contrast.load(Ordering::Relaxed),
                    high_contrast_flag: Arc::clone(&high_contrast),
                    displays: displays.clone(),
                    screens: Arc::clone(&screens),
                    ..Visual::for_platform(cfg!(target_os = "macos"))
                },
            ),
        );
        let weak = Arc::downgrade(&overlay);
        overlay.update_if(|visual, _| {
            visual.overlay = weak;
            false
        });
        let theme_overlay = Arc::downgrade(&overlay);
        settings::set_on_theme(move |theme| {
            if let Some(overlay) = theme_overlay.upgrade() {
                overlay.update_if(move |visual, tx| {
                    tx.instant();
                    visual.set_theme(theme, tx)
                });
            }
        });
        start(Shell {
            app: app.handle(),
            overlay,
            displays,
            screens,
            high_contrast,
            backdrop: Mutex::new(None),
        });
        [WindowSpec::from_app("gram", app)]
    });
    #[cfg(target_os = "macos")]
    mac_shortcuts::layout::stop();
}

pub struct Shell {
    app: AppHandle<()>,
    overlay: Arc<OverlayHandle<Visual>>,
    displays: Vec<Display>,
    screens: Arc<Mutex<Vec<platform::ScreenArea>>>,
    /// Mirrors high-contrast detection kept current on the UI thread (safe for `NSWorkspace`).
    high_contrast: Arc<AtomicBool>,
    /// Set only by the visual check: see [`Shell::show_backdrop`].
    backdrop: Mutex<Option<ScreenRect>>,
}

/// What the Settings window decided about one offered Fix shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PracticeFixAnswer {
    /// A local practice field took the press and shows this outcome.
    Taken(bool, String),
    /// The practice field did not have the focus. Run the desktop Fix now.
    Forward,
    /// The press is stale, was replaced or lost its target. A field focused
    /// after the key went down must not receive it.
    Drop,
}

/// Hands the configured Fix shortcut to the open Settings window, from any thread.
///
/// The window answers only from its own poll, and only when a local practice field
/// has the focus: the correction stays inside the window, on the local practice callback,
/// and nothing reaches desktop text capture, a Provider, or a log. With no Settings
/// window open, or another field focused, the caller runs the desktop Fix instead. A
/// stale or replaced press, or one whose target changes before the poll, is
/// [`PracticeFixAnswer::Drop`] and is not forwarded.
#[derive(Clone)]
pub struct PracticeFixer {
    app: AppHandle<()>,
}

impl PracticeFixer {
    /// Offer one press of the configured Fix shortcut. `None` at once when no Settings
    /// window is open, so the desktop Fix runs without waiting.
    pub fn fix(&self) -> Option<PracticeFix> {
        let request = settings::queue_practice_fix()?;
        self.app.wake();
        Some(request)
    }
}

/// An offered Fix shortcut, waiting for the Settings window's answer.
pub struct PracticeFix {
    reply: std::sync::mpsc::Receiver<PracticeFixAnswer>,
}

/// How long a caller waits for the Settings window's answer. A timeout is a stale press:
/// drop it instead of forwarding it. See `settings::queue_practice_fix`.
const PRACTICE_FIX_WAIT: Duration = Duration::from_millis(1500);

impl PracticeFix {
    /// Block for the window's answer. A missing reply is [`PracticeFixAnswer::Drop`].
    pub fn answered(self) -> PracticeFixAnswer {
        self.reply
            .recv_timeout(PRACTICE_FIX_WAIT)
            .unwrap_or(PracticeFixAnswer::Drop)
    }
}

#[cfg(test)]
const MAC_POLICY: gram_core::HotkeyPolicy = gram_core::HotkeyPolicy {
    backend: "test-mac",
    default_chords: ["Ctrl+.", "Ctrl+Shift+.", "Ctrl+,"],
    previous_default_chords: None,
    reserved: |chord| (chord.to_string() == "Super+.").then_some("cancelling"),
};

impl Shell {
    /// Keep the startup shortcuts registered where the current layout permits them.
    #[cfg(target_os = "macos")]
    pub fn register_shortcuts(
        &self,
        hotkeys: gram_core::Hotkeys,
        policy: gram_core::HotkeyPolicy,
        fire: impl Fn(gram_core::Trigger) + Send + Sync + 'static,
        mut registered: impl FnMut([Option<String>; 3]) + Send + 'static,
    ) {
        let app = self.app.clone();
        let host = self.app.clone();
        let fire = settings::guard_native_fix(fire, move |update| {
            host.update_if(move |_, _| {
                update();
                false
            });
        });
        let fire = Arc::new(fire);
        let overlay = Arc::downgrade(&self.overlay);
        // The daemon can start before Rune attaches the native shortcut backend.
        // Queue the registration so it runs only once the app loop is ready.
        self.app.update(move |_, _| {
            let mut bindings = mac_shortcuts::Bindings::new(hotkeys.clone(), policy);
            mac_shortcuts::layout::start(mac_shortcuts::with_retries(
                move || {
                    let labels = bindings.refresh(
                        platform::format_chord,
                        |trigger, shortcut| {
                            let fire = fire.clone();
                            let chord = hotkeys.get(trigger).clone();
                            app.register_shortcut(shortcut, move |_, _| {
                                if mac_shortcuts::allowed(policy, &chord, platform::format_chord) {
                                    fire(trigger);
                                }
                            })
                            .ok()
                        },
                        |id| app.unregister_shortcut(id).is_ok(),
                    );
                    // Rune can translate keycaps only on this thread. Keep physical
                    // labels for the daemon, and send the overlay the live keycaps.
                    if let Some(overlay) = overlay.upgrade() {
                        let hints = bindings.review_labels.clone();
                        overlay.update_if(move |visual, _| visual.update_review_shortcuts(hints));
                    }
                    registered(labels);
                    settings::refresh_key_labels(&bindings.release_errors);
                    !bindings.release_errors.is_empty()
                },
                mac_shortcuts::layout::schedule_retry,
            ));
        });
    }

    pub fn quit(&self) {
        self.app.quit();
    }

    /// Open the Settings window into the first-run Welcome flow once.
    pub fn open_first_run(&self) {
        settings::request_first_run();
        self.open_settings(true);
    }

    /// Open the Settings window, or raise it if it is already open.
    pub fn open_settings(&self, first_run: bool) {
        let mut request = OPEN_SETTINGS.lock().unwrap();
        *request.get_or_insert(false) |= first_run;
        drop(request);
        self.app.wake();
    }

    /// Open the feedback sheet in a new or existing Settings window.
    pub fn open_feedback(&self) {
        settings::request_feedback();
        self.open_settings(false);
    }

    pub fn on_feedback(&self, prepare: OnFeedback) {
        settings::set_on_feedback(prepare);
    }

    /// A handle for offering the configured Fix shortcut to the open Settings window.
    pub fn practice_fixer(&self) -> PracticeFixer {
        PracticeFixer {
            app: self.app.clone(),
        }
    }

    /// Tell an open or future Settings window about the config file.
    pub fn set_settings_info(&self, info: SettingsInfo) {
        settings::publish(info);
    }

    /// Set how the Settings window saves an edited config.
    pub fn on_settings_change(&self, on_change: OnChange) {
        settings::set_on_change(on_change);
    }

    /// Call `callback` with a card's frame once that card has been drawn and presented.
    pub fn on_drawn(&self, callback: impl Fn(SurfaceFrame) + Send + 'static) {
        self.overlay.update_if(move |visual, _| {
            visual.on_drawn = Some(Box::new(callback));
            false
        });
    }

    /// Forward a click on a checklist or post-Fix change row.
    pub fn on_change_row(&self, callback: impl Fn(SurfaceFrame, usize) + Send + 'static) {
        self.overlay.update_if(move |visual, _| {
            visual.on_change_row = Some(Box::new(callback));
            false
        });
    }

    /// Call `callback` when a Review card's Accept, Skip, or Close button is clicked.
    pub fn on_review_action(&self, callback: impl Fn(SurfaceFrame, ReviewAction) + Send + 'static) {
        self.overlay.update_if(move |visual, _| {
            visual.on_review_action = Some(Box::new(callback));
            false
        });
    }

    /// Call `callback` when a Rewrite tone tab or button is clicked.
    pub fn on_rewrite_action(
        &self,
        callback: impl Fn(SurfaceFrame, RewriteAction) + Send + 'static,
    ) {
        self.overlay.update_if(move |visual, _| {
            visual.on_rewrite_action = Some(Box::new(callback));
            false
        });
    }

    /// Set what the Privacy page calls when the user asks to pick an open window.
    pub fn on_list_open_apps(&self, on_list_apps: OnListApps) {
        settings::set_on_list_apps(on_list_apps);
    }

    /// Set what the Setup page calls for a fix, a step change, or a consent answer.
    pub fn on_setup(&self, on_setup: OnSetup) {
        settings::set_on_setup(on_setup);
    }

    /// Set what the onboarding Practice step calls to fix its sentence in-window.
    pub fn on_practice(&self, on_practice: OnPractice) {
        settings::set_on_practice(on_practice);
    }

    /// Set what live spelling in Writing → Try it here calls to check the practice text.
    pub fn on_practice_spelling(&self, on_practice_spelling: OnPracticeSpelling) {
        settings::set_on_practice_spelling(on_practice_spelling);
    }

    /// Set what sees the info now and after each change, with or without a Settings window.
    pub fn on_publish(&self, on_publish: OnPublish) {
        settings::set_on_publish(on_publish);
    }

    /// Publish settings for an open or future window. The setup task uses this from
    /// another thread; it does not need the shell handle.
    pub fn publish_settings(info: SettingsInfo) {
        settings::publish(info);
    }

    pub fn present(&self, state: &SurfaceState) {
        let (placement, mode) = match state {
            SurfaceState::Busy {
                placement: Some(placement),
            } if placement.orb.is_some() => (*placement, Mode::Busy),
            SurfaceState::Peek {
                frame,
                checked,
                changes,
                placement,
                card,
                ..
            } => {
                let label = platform::surface_capsule_label(state).unwrap();
                let mut flash = Flash::preview(*frame, label, changes, *card);
                flash.checked.clone_from(checked);
                (
                    outcome_placement(state).unwrap_or(*placement),
                    Mode::Applied(Box::new(flash)),
                )
            }
            SurfaceState::Applied {
                placement: Some(placement),
                changes,
                card,
                ..
            } if !placement.inline_applied => {
                let label = platform::surface_capsule_label(state).unwrap();
                (
                    outcome_placement(state).unwrap_or(*placement),
                    Mode::Applied(Box::new(Flash::new(label, changes, *card))),
                )
            }
            SurfaceState::Review { placement, card } => {
                let label = platform::surface_label(state).unwrap();
                let face = ReviewFace::new(label, card, *placement);
                (
                    card_orb_placement(*placement, face.rect),
                    Mode::Review(Box::new(face)),
                )
            }
            SurfaceState::Rewrite {
                placement,
                card,
                streaming,
            } => {
                let mut card = card.clone();
                card.rect = rewrite_card_rect(*placement, card.rect);
                (
                    card_orb_placement(*placement, card.rect),
                    Mode::Rewrite(Box::new(card), *streaming),
                )
            }
            SurfaceState::Rewritten { placement, .. } => {
                let label = platform::surface_capsule_label(state).unwrap();
                let placed = outcome_placement(state).unwrap_or(*placement);
                let has_orb = placed.orb.is_some();
                (
                    placed,
                    Mode::Capsule {
                        label,
                        tone: Tone::Notice,
                        has_orb,
                    },
                )
            }
            SurfaceState::Error { .. } | SurfaceState::Notice { .. } => {
                let label = platform::surface_capsule_label(state).unwrap();
                let given = match state {
                    SurfaceState::Error { placement, .. }
                    | SurfaceState::Notice { placement, .. } => *placement,
                    _ => None,
                };
                // Startup can have no focused window. The notice still has to
                // land somewhere the user can see, on the primary display.
                let placement = {
                    let screens = self.screens.lock().unwrap();
                    notice_placement_with(given, &label, &self.displays, &screens)
                };
                let tone = match state {
                    SurfaceState::Error { .. } => Tone::Error,
                    SurfaceState::Notice {
                        notice:
                            Notice::UndoSkipped | Notice::UndoPartlyApplied | Notice::UndoUnverified,
                        ..
                    } => Tone::Plain,
                    _ => Tone::Notice,
                };
                let mode = Mode::Capsule {
                    label,
                    tone,
                    has_orb: false,
                };
                (placement, mode)
            }
            SurfaceState::Spelling {
                original,
                replacement,
                placement,
            } => (
                *placement,
                Mode::Spelling(original.clone(), replacement.clone()),
            ),
            SurfaceState::ToFix {
                placement: Some(placement),
                ..
            } => {
                let label = platform::surface_label(state).unwrap();
                (
                    SurfacePlacement {
                        orb: None,
                        ..placement.with_capsule_width(label_width(&label))
                    },
                    Mode::Found(label),
                )
            }
            _ => {
                self.overlay.set_input(OverlayInput::None);
                self.overlay.update_if(|visual, tx| visual.dismiss(tx));
                return;
            }
        };
        let input = overlay_input_for(&mode);
        let origin = self.place_on(placement.work_area);
        let card = match &mode {
            Mode::Applied(flash) => flash.card.map(|card| card.rect),
            Mode::Review(face) => Some(face.rect),
            Mode::Rewrite(card, _) => Some(card.rect),
            _ => None,
        };
        let outcome = match state {
            SurfaceState::Applied { shown_at, .. } | SurfaceState::Rewritten { shown_at, .. } => {
                Some(*shown_at)
            }
            _ => None,
        };
        let backdrop = *self.backdrop.lock().unwrap();
        let halo = if backdrop.is_some() || placement.orb.is_none() {
            Halo::None
        } else if matches!(mode, Mode::Busy) {
            Halo::Busy
        } else {
            Halo::Full
        };
        let shadow = !self.high_contrast.load(Ordering::Relaxed)
            && !matches!(mode, Mode::Busy | Mode::Blank);
        let (canvas, layout) =
            Layout::from_placement_at_with_halo(placement, origin, card, backdrop, halo, shadow);
        self.overlay.set_input(input);
        self.overlay.set_placement(Some(canvas));
        self.overlay.update(move |visual, tx| {
            // Drive all surface open/close timing explicitly so Rune never stacks its
            // default 200 ms fade or layout spring on top of gram's < 250 ms curves.
            tx.instant();
            visual.refresh_platform_state();
            visual.layout = Some(layout);
            visual.show(outcome, mode);
            // A card can gain an orb after a placement change without reopening.
            if let Some(interval) = visual.pace().interval() {
                tx.wake_after(interval);
            }
        });
        self.overlay.show();
    }

    /// Fill `rect` with white, black, or a busy backdrop under everything gram draws, so the
    /// `surfaces` example can show each state on all three. Later surfaces must lie inside `rect`.
    #[doc(hidden)]
    pub fn show_backdrop(&self, work_area: ScreenRect, rect: ScreenRect, backdrop: Backdrop) {
        *self.backdrop.lock().unwrap() = Some(rect);
        let origin = self.place_on(work_area);
        self.overlay.set_input(OverlayInput::None);
        self.overlay.set_placement(Some(OverlayPlacement::Rect {
            x: (rect.x - origin.0) as f32,
            y: (rect.y - origin.1) as f32,
            width: rect.width as f32,
            height: rect.height as f32,
        }));
        self.overlay.update(move |visual, tx| {
            tx.instant();
            visual.refresh_platform_state();
            visual.backdrop = Some((rect.width as f32, rect.height as f32, backdrop));
            visual.set_mode(Mode::Blank);
        });
        self.overlay.show();
    }

    /// Put the overlay on the display that holds `work_area`, and return the origin that
    /// `OverlayPlacement::Rect` offsets are relative to on this platform.
    fn place_on(&self, work_area: ScreenRect) -> (f64, f64) {
        let screens = self.screens.lock().unwrap();
        let (target, origin) = platform::resolve_overlay_target(
            &self.displays,
            &screens,
            work_area,
            cfg!(target_os = "macos"),
        );
        self.overlay.set_display(target);
        origin
    }
}

/// Where an Apply or a finished Rewrite is drawn: widened to fit its label, shifted left and
/// spaced vertically from the field so its half-outside trailing orb and soft halo stay inside
/// limits and clear of the field. [`Shell::present`] draws this, and the live placement check
/// reads it to know the layer's size. `None` for other states, or without a placement.
pub fn outcome_placement(state: &SurfaceState) -> Option<SurfacePlacement> {
    let placement = match state {
        SurfaceState::Applied {
            placement: Some(placement),
            ..
        } if !placement.inline_applied => *placement,
        SurfaceState::Peek { placement, .. } | SurfaceState::Rewritten { placement, .. } => {
            *placement
        }
        _ => return None,
    };
    // The undo cue and the partial-field note outgrow the default capsule.
    let label = platform::surface_capsule_label(state)?;
    Some(placement.with_orb_capsule_width(capsule_width(&label, placement.orb.is_some())))
}

/// Use the placement gram already has, or the bottom of the primary display
/// when a notice has no window to anchor to.
#[cfg(test)]
fn notice_placement(
    placement: Option<SurfacePlacement>,
    label: &str,
    displays: &[Display],
) -> SurfacePlacement {
    notice_placement_with(placement, label, displays, &[])
}

fn notice_placement_with(
    placement: Option<SurfacePlacement>,
    label: &str,
    displays: &[Display],
    screens: &[platform::ScreenArea],
) -> SurfacePlacement {
    let placement = placement.unwrap_or_else(|| {
        SurfacePlacement::for_work_area(platform::primary_area_for(
            displays,
            screens,
            cfg!(target_os = "macos"),
        ))
        .unwrap_or_else(|| {
            SurfacePlacement::for_work_area(ScreenRect {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 800.0,
            })
            .expect("a default work area can hold a notice")
        })
    });
    placement.with_capsule_width(label_width(label))
}

#[cfg(test)]
fn display_at(origins: &[[f64; 2]], area: ScreenRect) -> Option<usize> {
    platform::display_at(origins, area)
}

/// Rough width of a capsule label at 11 px, plus the dot (or trailing orb) and padding.
fn capsule_width(label: &str, has_orb: bool) -> f64 {
    let extra = if has_orb { 44.0 } else { 34.0 };
    label.chars().count() as f64 * 6.2 + extra
}

fn label_width(label: &str) -> f64 {
    capsule_width(label, false)
}

struct Layout {
    capsule: ScreenRect,
    orb: Option<ScreenRect>,
    card: Option<ScreenRect>,
    above: bool,
}

#[derive(Clone, Copy)]
enum Halo {
    None,
    /// Standalone Busy orb sits 2 px from the field, so the field side keeps a 1 px pad.
    Busy,
    /// Attached-orb surfaces keep >= `ORB_HALO` field clearance and pad all four sides.
    Full,
}

impl Layout {
    /// The canvas that holds the surfaces, and `backdrop` when there is one.
    #[cfg(test)]
    fn from_placement(
        placement: SurfacePlacement,
        card: Option<ScreenRect>,
        backdrop: Option<ScreenRect>,
    ) -> (OverlayPlacement, Self) {
        Self::from_placement_at(
            placement,
            (placement.work_area.x, placement.work_area.y),
            card,
            backdrop,
        )
    }

    /// The canvas relative to `origin` (work-area origin on Wayland; full screen origin on macOS).
    #[cfg_attr(not(test), allow(dead_code))]
    fn from_placement_at(
        placement: SurfacePlacement,
        origin: (f64, f64),
        card: Option<ScreenRect>,
        backdrop: Option<ScreenRect>,
    ) -> (OverlayPlacement, Self) {
        Self::from_placement_at_with_halo(placement, origin, card, backdrop, Halo::None, false)
    }

    fn from_placement_at_with_halo(
        placement: SurfacePlacement,
        origin: (f64, f64),
        card: Option<ScreenRect>,
        backdrop: Option<ScreenRect>,
        halo: Halo,
        shadow: bool,
    ) -> (OverlayPlacement, Self) {
        let capsule = placement.capsule;
        let orb = placement.orb.unwrap_or(capsule);
        let orb_bounds =
            if let (Some(orb_rect), true) = (placement.orb, !matches!(halo, Halo::None)) {
                let pad = ORB_HALO;
                let (top_pad, bottom_pad) = match halo {
                    Halo::Full => (pad, pad),
                    Halo::Busy => {
                        let toward_field = 1.0;
                        if placement.card_slot.above {
                            (pad, toward_field)
                        } else {
                            (toward_field, pad)
                        }
                    }
                    Halo::None => unreachable!(),
                };
                let work = placement.work_area;
                let x = (orb_rect.x - pad).max(work.x);
                let y = (orb_rect.y - top_pad).max(work.y);
                let right = (orb_rect.right() + pad).min(work.right());
                let bottom = (orb_rect.bottom() + bottom_pad).min(work.bottom());
                ScreenRect {
                    x,
                    y,
                    width: (right - x).max(0.0),
                    height: (bottom - y).max(0.0),
                }
            } else {
                orb
            };
        let card_bounds = card.unwrap_or(capsule);
        let mut min_x = capsule.x.min(orb_bounds.x).min(card_bounds.x);
        let mut min_y = capsule.y.min(orb_bounds.y).min(card_bounds.y);
        let mut max_right = capsule
            .right()
            .max(orb_bounds.right())
            .max(card_bounds.right());
        let mut max_bottom = capsule
            .bottom()
            .max(orb_bounds.bottom())
            .max(card_bounds.bottom());
        if shadow {
            let work = placement.work_area;
            min_x = (min_x - SHADOW_MARGIN_SIDE).max(work.x);
            max_right = (max_right + SHADOW_MARGIN_SIDE).min(work.right());
            if placement.card_slot.above {
                min_y = (min_y - SHADOW_MARGIN_AWAY).max(work.y);
            } else {
                max_bottom = (max_bottom + SHADOW_MARGIN_AWAY).min(work.bottom());
            }
        }
        let under = backdrop.unwrap_or(capsule);
        // Layer-shell margins are whole logical pixels, and at fractional scale
        // placements are not. Round the canvas outwards so it always covers them.
        let x = min_x.min(under.x).floor();
        let y = min_y.min(under.y).floor();
        let right = max_right.max(under.right()).ceil();
        let bottom = max_bottom.max(under.bottom()).ceil();
        let canvas = OverlayPlacement::Rect {
            x: (x - origin.0) as f32,
            y: (y - origin.1) as f32,
            width: (right - x) as f32,
            height: (bottom - y) as f32,
        };
        let local = |rect: ScreenRect| ScreenRect {
            x: rect.x - x,
            y: rect.y - y,
            ..rect
        };
        (
            canvas,
            Self {
                capsule: local(capsule),
                orb: placement.orb.map(local),
                card: card.map(local),
                above: placement.card_slot.above,
            },
        )
    }
}

/// What the apply flash shows: the capsule label and the change list.
#[derive(Clone)]
struct Flash {
    checked: Option<Vec<bool>>,
    preview: Option<SurfaceFrame>,
    label: String,
    card: Option<ChangeCard>,
    rows: Vec<(String, String)>,
    more: usize,
}

impl Flash {
    fn interactive_frame(&self) -> Option<SurfaceFrame> {
        if self.checked.is_some() {
            self.preview
        } else {
            self.card?.revert
        }
    }

    fn preview(
        frame: SurfaceFrame,
        label: String,
        changes: &[gram_core::AppliedCorrection],
        card: ChangeCard,
    ) -> Self {
        debug_assert_eq!(card.rows, changes.len());
        let mut flash = Self::new(label, changes, Some(card));
        flash.preview = Some(frame);
        flash.mark_spaces();
        flash
    }

    // Distinguish insertions, deletions and changes to spaces on actionable cards.
    fn mark_spaces(&mut self) {
        for (before, after) in &mut self.rows {
            for side in [before, after] {
                if side.is_empty() {
                    side.push('∅');
                } else if side.trim() != side.as_str() || side.contains("  ") {
                    *side = side.replace(' ', "·");
                }
            }
        }
    }

    fn new(
        label: String,
        changes: &[gram_core::AppliedCorrection],
        card: Option<ChangeCard>,
    ) -> Self {
        let shown = card.map_or(0, |card| card.rows);
        let mut flash = Self {
            preview: None,
            checked: None,
            label,
            card,
            rows: changes
                .iter()
                .take(shown)
                .map(|change| (change.before.clone(), change.after.clone()))
                .collect(),
            more: card.map_or(0, |card| card.more),
        };
        if card.is_some_and(|card| card.revert.is_some()) {
            flash.mark_spaces();
        }
        flash
    }
}

/// The dot in front of a capsule's label.
#[derive(Clone, Copy)]
enum Tone {
    Notice,
    Error,
    Plain,
    /// Always-on found Corrections.
    Warm(f32),
    Blue,
}

/// What Review's card shows: the change, its context, the progress dots and the buttons.
#[derive(Clone)]
struct ReviewFace {
    frame: SurfaceFrame,
    label: String,
    /// The card, in screen coordinates until `Layout` makes it local.
    rect: ScreenRect,
    from: String,
    to: String,
    before: String,
    after: String,
    marks: Vec<ReviewMark>,
    current: usize,
    use_shortcuts: bool,
    keys: [Option<String>; 3],
}

impl ReviewFace {
    fn new(label: String, card: &ReviewCard, placement: SurfacePlacement) -> Self {
        let keys = &card.keys;
        Self {
            frame: card.frame,
            label,
            rect: review_card_rect(placement, card.rect),
            from: card.from.clone(),
            to: card.to.clone(),
            before: card.context.before.clone(),
            after: card.context.after.clone(),
            marks: card.marks.clone(),
            current: card.index,
            use_shortcuts: !keys.captured && !keys.accept.is_empty(),
            keys: [
                (!keys.accept.is_empty()).then(|| keys.accept.clone()),
                (!keys.skip.is_empty()).then(|| keys.skip.clone()),
                keys.stop.clone(),
            ],
        }
    }
}

fn review_card_rect(placement: SurfacePlacement, raw: ScreenRect) -> ScreenRect {
    const HEIGHT: f64 = REVIEW_CARD_HEIGHT;
    let above = raw.y < placement.capsule.y;
    let y = if above {
        placement.capsule.bottom() - HEIGHT
    } else {
        placement.capsule.y
    };
    ScreenRect {
        x: raw.x,
        y,
        width: raw.width,
        height: HEIGHT,
    }
}

fn rewrite_card_rect(placement: SurfacePlacement, raw: ScreenRect) -> ScreenRect {
    if placement.orb.is_none() {
        return raw;
    }
    if placement.card_slot.above {
        let height = (placement.capsule.bottom() - raw.y).max(raw.height);
        ScreenRect { height, ..raw }
    } else {
        let height = (raw.bottom() - placement.capsule.y).max(raw.height);
        ScreenRect {
            y: placement.capsule.y,
            height,
            ..raw
        }
    }
}

/// Place the orb with its centre on `card.right()`, just below the top corner (or above the
/// bottom corner when the card opens upward), keeping both orb and halo clear of the field.
fn card_orb_placement(mut placement: SurfacePlacement, card: ScreenRect) -> SurfacePlacement {
    const ORB_INSET_Y: f64 = 4.0;
    if let Some(orb) = &mut placement.orb {
        let above = placement.card_slot.above;
        orb.x = card.right() - orb.width / 2.0;
        orb.y = if above {
            card.bottom() - orb.height - ORB_INSET_Y
        } else {
            card.y + ORB_INSET_Y
        };
    }
    placement
}

/// A surface folding back into the orb before the orb fades out, or fading out alone.
enum Closing {
    Applied(Box<Flash>),
    Review(Box<ReviewFace>),
    Rewrite(Box<RewriteCard>, bool),
    Capsule {
        label: String,
        tone: Tone,
        has_orb: bool,
    },
    Orb,
}

impl Closing {
    fn has_orb(&self, layout: Option<&Layout>) -> bool {
        let slot = layout.is_some_and(|l| l.orb.is_some());
        match self {
            Self::Applied(_) | Self::Review(_) | Self::Rewrite(..) => slot,
            Self::Capsule { has_orb, .. } => *has_orb && slot,
            Self::Orb => false,
        }
    }

    fn duration(&self, layout: Option<&Layout>) -> f32 {
        match self {
            Self::Orb => ORB_FADE,
            _ if self.has_orb(layout) => FOLD + ORB_FADE,
            _ => FADE,
        }
    }
}

#[derive(Default)]
enum Mode {
    #[default]
    Blank,
    Busy,
    Applied(Box<Flash>),
    Rewrite(Box<RewriteCard>, bool),
    /// Review's card with the orb on its corner.
    Review(Box<ReviewFace>),
    /// A notice, error, or Rewritten result capsule.
    Capsule {
        label: String,
        tone: Tone,
        has_orb: bool,
    },
    /// A surface folding back into the orb (then fading the orb) or fading out.
    Closing(Closing),
    /// Always-on found Corrections: one warm pulse, then the capsule.
    Found(String),
    Spelling(String, String),
}

#[derive(Clone, Copy)]
enum CardAction {
    ChangeRow(usize),
    Review(ReviewAction),
    Rewrite(RewriteAction),
}

#[derive(Clone, Copy, Default)]
struct CardClickState {
    /// Drawn card frame where the active primary pointer press went down.
    down_frame: Option<SurfaceFrame>,
    /// True once a click in the current `Drag::clicks` run has answered a card.
    run_answered: bool,
    /// True once pointer travel exceeded Rune's 4 pt click slop during the active press.
    moved: bool,
    /// Set by `on_drag(Up)` when Rune will immediately queue `Action::Press` in the same frame,
    /// so `on_press_tx` does not double-fire or bypass the same-frame/double-click check.
    up_handled: Option<bool>,
}

#[derive(Default)]
struct Visual {
    theme: SurfaceTheme,
    /// Registered macOS shortcuts for cards without key capture. None on Linux.
    review_shortcuts: Option<[Option<String>; 3]>,
    layout: Option<Layout>,
    mode: Mode,
    started: Option<Instant>,
    elapsed: f32,
    overlay: Weak<OverlayHandle<Self>>,
    on_drawn: Option<Box<dyn Fn(SurfaceFrame) + Send>>,
    on_change_row: Option<Box<dyn Fn(SurfaceFrame, usize) + Send>>,
    on_review_action: Option<Box<dyn Fn(SurfaceFrame, ReviewAction) + Send>>,
    on_rewrite_action: Option<Box<dyn Fn(SurfaceFrame, RewriteAction) + Send>>,
    last_drawn: Option<SurfaceFrame>,
    acted_card_frame: Option<SurfaceFrame>,
    card_click: CardClickState,
    /// When the Apply or Rewrite on screen appeared, to know its capsule from a new one.
    outcome: Option<Instant>,
    /// The preference on the last drawn frame, and the one Rune reports in the view.
    reduced_motion: bool,
    frame_reduced_motion: Cell<bool>,
    /// High contrast: solid card with clear borders and no shadow.
    high_contrast: bool,
    /// The visual check's backdrop: width, height, and style.
    backdrop: Option<(f32, f32, Backdrop)>,
    displays: Vec<Display>,
    screens: Arc<Mutex<Vec<platform::ScreenArea>>>,
    high_contrast_flag: Arc<AtomicBool>,
}

fn overlay_input_for(mode: &Mode) -> OverlayInput {
    match mode {
        Mode::Applied(flash) if flash.interactive_frame().is_some() => OverlayInput::Regions,
        Mode::Review(_) | Mode::Rewrite(..) => OverlayInput::Regions,
        _ => OverlayInput::None,
    }
}

/// What the animation clock does for the surface on screen.
#[derive(Debug, PartialEq)]
enum Pace {
    /// Draw the next frame.
    Animate,
    /// Only the resting orb changes.
    Ambient,
    /// Nothing changes until the next state.
    Rest,
}

impl Pace {
    fn interval(self) -> Option<Duration> {
        match self {
            Self::Animate => Some(FRAME),
            Self::Ambient => Some(REST_FRAME),
            Self::Rest => None,
        }
    }
}

/// Tells the core when a Review card or a Rewrite page has reached the screen. The core
/// answers keys only for what was drawn, so no key lands on a card the user cannot see yet.
#[derive(Default)]
struct DrawRenderer {
    last_traced_regions: Vec<[f32; 4]>,
}

impl Visual {
    fn set_theme(&mut self, theme: SurfaceTheme, tx: &mut Tx) -> bool {
        if self.theme == theme {
            return false;
        }
        // A resting capsule stopped requesting frames. Restart at the end of its
        // entrance so only the amber ring moves, without replaying the fade.
        if theme == SurfaceTheme::Graphite
            && matches!(self.mode, Mode::Found(_))
            && !self.motion_reduced()
            && self.elapsed >= ENTRANCE
        {
            self.elapsed = ENTRANCE;
            self.started = Some(Instant::now() - Duration::from_secs_f32(ENTRANCE));
            tx.wake_after(FRAME);
        }
        self.theme = theme;
        true
    }

    fn for_platform(is_macos: bool) -> Self {
        Self {
            // Mac Review fallback only advertises registered shortcuts. An invalid
            // startup file can prevent the first registration update entirely.
            review_shortcuts: is_macos.then_some([None, None, None]),
            ..Self::default()
        }
    }

    /// Refresh macOS screen work areas and high contrast on the UI thread.
    fn refresh_platform_state(&mut self) {
        self.high_contrast = platform::prefers_high_contrast();
        self.high_contrast_flag
            .store(self.high_contrast, Ordering::Relaxed);
        if platform::has_native_macos_displays(&self.displays) {
            let next = platform::current_screens(&self.displays);
            if !next.is_empty() {
                *self.screens.lock().unwrap() = next;
            }
        }
    }

    fn current_frame(&self) -> Option<SurfaceFrame> {
        match &self.mode {
            Mode::Applied(flash) => flash.preview.or_else(|| flash.interactive_frame()),
            Mode::Review(face) => Some(face.frame),
            Mode::Rewrite(card, _) => Some(card.frame),
            _ => None,
        }
    }

    /// The card now in `mode`, unless it was already reported or is still invisible on its
    /// first entrance frame.
    fn unreported(&self) -> Option<SurfaceFrame> {
        if matches!(&self.mode, Mode::Applied(_)) && self.entrance_opacity(self.elapsed) < 1.0 {
            return None;
        }
        if !self.motion_reduced()
            && matches!(self.mode, Mode::Review(_) | Mode::Rewrite(..))
            && self.entrance_opacity(self.elapsed) <= 0.0
        {
            return None;
        }
        self.on_drawn
            .as_ref()
            .and(self.current_frame())
            .filter(|frame| self.last_drawn != Some(*frame))
    }

    /// Report `frame` if it is still the card on screen and not yet reported.
    fn report(&mut self, frame: SurfaceFrame) {
        if self.last_drawn != Some(frame)
            && self.current_frame() == Some(frame)
            && let Some(callback) = &self.on_drawn
        {
            self.last_drawn = Some(frame);
            callback(frame);
        }
    }

    fn is_card_frame_ready(&self, frame: SurfaceFrame, action: CardAction) -> bool {
        let active_frame = match (&self.mode, action) {
            (Mode::Applied(flash), CardAction::ChangeRow(row)) if row < flash.rows.len() => {
                flash.interactive_frame()
            }
            (Mode::Review(face), CardAction::Review(_)) => Some(face.frame),
            // The selected tab still blocks click-through. It must not consume
            // the one answer allowed for this frame.
            (Mode::Rewrite(card, _), CardAction::Rewrite(RewriteAction::SelectTone(tone)))
                if card.tone == tone =>
            {
                None
            }
            (Mode::Rewrite(card, _), CardAction::Rewrite(_)) => Some(card.frame),
            _ => None,
        };
        active_frame == Some(frame)
            && self.last_drawn == Some(frame)
            && self.acted_card_frame != Some(frame)
    }

    /// Forward one answer for a drawn card. Ignore presses on old or closing cards.
    fn trigger_card_action(&mut self, frame: SurfaceFrame, action: CardAction) -> bool {
        if !self.is_card_frame_ready(frame, action) {
            return false;
        }
        self.acted_card_frame = Some(frame);
        match action {
            CardAction::ChangeRow(row) => {
                if let Some(callback) = &self.on_change_row {
                    callback(frame, row);
                }
            }
            CardAction::Review(action) => {
                if let Some(callback) = &self.on_review_action {
                    callback(frame, action);
                }
            }
            CardAction::Rewrite(action) => {
                if let Some(callback) = &self.on_rewrite_action {
                    callback(frame, action);
                }
            }
        }
        true
    }

    fn handle_card_button_drag(
        &mut self,
        frame: SurfaceFrame,
        action: CardAction,
        drag: &rune::Drag,
        tx: &mut Tx,
    ) {
        match drag.phase {
            rune::Phase::Down => {
                if drag.clicks <= 1 {
                    self.card_click.run_answered = false;
                }
                let can_arm =
                    !self.card_click.run_answered && self.is_card_frame_ready(frame, action);
                self.card_click.down_frame = can_arm.then_some(frame);
                self.card_click.moved = false;
                self.card_click.up_handled = None;
            }
            rune::Phase::Move => {
                self.card_click.moved |= drag.dx.abs() > 4.0 || drag.dy.abs() > 4.0;
            }
            rune::Phase::Up => {
                self.card_click.moved |= drag.dx.abs() > 4.0 || drag.dy.abs() > 4.0;
                let down_matches = self.card_click.down_frame.take() == Some(frame);
                let inside = drag.x >= 0.0 && drag.x <= drag.w && drag.y >= 0.0 && drag.y <= drag.h;
                let expect_press = !drag.cancelled() && !self.card_click.moved;
                let mut fired = false;
                if !drag.cancelled()
                    && inside
                    && down_matches
                    && self.trigger_card_action(frame, action)
                {
                    self.card_click.run_answered = true;
                    tx.instant();
                    fired = true;
                }
                self.card_click.up_handled = expect_press.then_some(fired || !down_matches);
            }
        }
    }

    fn handle_card_button_press(&mut self, frame: SurfaceFrame, action: CardAction, tx: &mut Tx) {
        let up = self.card_click.up_handled.take();
        if up == Some(true) {
            return;
        }
        if self.trigger_card_action(frame, action) {
            self.card_click.run_answered |= up.is_some();
            tx.instant();
        }
    }
}

impl Compositor<Visual> for DrawRenderer {
    fn render(&mut self, frame: &mut Frame<'_, Visual>) {
        frame.draw_ui();
        if let Some(interval) = frame.rt.state.finish_motion_frame()
            && let Some(overlay) = frame.rt.state.overlay.upgrade()
        {
            // A system preference change can redraw a sleeping overlay without
            // going through Shell::present. Restart its timer on the UI thread.
            overlay.update_if(move |_, tx| {
                tx.wake_after(interval);
                false
            });
        }
        if matches!(frame.rt.state.mode, Mode::Review(_))
            && std::env::var_os("GRAM_TRACE_SURFACES").is_some()
        {
            let regions = frame.rt.hit_regions();
            if !regions.is_empty() && regions != self.last_traced_regions.as_slice() {
                self.last_traced_regions = regions.to_vec();
                eprintln!("review-hit-regions: {regions:?}");
            }
        } else if !self.last_traced_regions.is_empty() {
            self.last_traced_regions.clear();
        }
        let Some(drawn) = frame.rt.state.unreported() else {
            return;
        };
        let Some(overlay) = frame.rt.state.overlay.upgrade() else {
            return;
        };
        let before = overlay.surface_stats().totals.presents;
        // Rune submits after render returns. Check the present count on the next UI turn,
        // so a queued update or a failed draw cannot confirm a card.
        overlay.update_if(move |visual, _| {
            if let Some(overlay) = visual.overlay.upgrade()
                && overlay.surface_stats().totals.presents > before
            {
                visual.report(drawn);
            }
            false
        });
    }
}

impl Visual {
    fn motion_reduced(&self) -> bool {
        // Keep the first frame after a change fully visible in both directions.
        self.reduced_motion || self.frame_reduced_motion.get()
    }

    fn finish_motion_frame(&mut self) -> Option<Duration> {
        let was_reduced = self.reduced_motion;
        self.reduced_motion = self.frame_reduced_motion.get();
        if !was_reduced
            || self.reduced_motion
            || matches!(self.mode, Mode::Blank | Mode::Closing(_))
        {
            return None;
        }
        // This surface already appeared at full opacity, even if its first
        // frame coincided with the system turning reduced motion off.
        let settled = if matches!(self.mode, Mode::Found(_)) {
            ENTRANCE + finish::HINT_DURATION
        } else {
            ENTRANCE
        };
        self.elapsed = self.elapsed.max(settled);
        self.pace().interval()
    }

    fn pace(&self) -> Pace {
        let has_orb = self
            .layout
            .as_ref()
            .is_some_and(|layout| layout.orb.is_some());
        match self.mode {
            Mode::Closing(_) => Pace::Animate,
            Mode::Spelling(..) | Mode::Blank => Pace::Rest,
            _ if self.motion_reduced() => Pace::Rest,
            Mode::Busy => Pace::Animate,
            _ if self.elapsed < ENTRANCE => Pace::Animate,
            Mode::Found(_)
                if self.theme == SurfaceTheme::Graphite
                    && self.elapsed < ENTRANCE + finish::HINT_DURATION =>
            {
                Pace::Animate
            }
            Mode::Found(_) | Mode::Capsule { has_orb: false, .. } => Pace::Rest,
            _ if !has_orb => Pace::Rest,
            Mode::Rewrite(_, true) => Pace::Animate,
            _ => Pace::Ambient,
        }
    }

    /// The scale of a capsule or card `t` seconds into its entrance.
    fn entrance(&self, t: f32) -> f32 {
        if self.motion_reduced() {
            1.0
        } else {
            entrance_scale(t)
        }
    }

    /// The opacity of an opening capsule or card `t` seconds into its entrance.
    fn entrance_opacity(&self, t: f32) -> f32 {
        if self.motion_reduced() {
            1.0
        } else {
            (t / 0.06).clamp(0.0, 1.0)
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn update_review_shortcuts(&mut self, labels: [Option<String>; 3]) -> bool {
        if self.review_shortcuts.as_ref() == Some(&labels) {
            return false;
        }
        self.review_shortcuts = Some(labels.clone());
        if let Mode::Review(face) = &mut self.mode
            && face.use_shortcuts
        {
            // Preserve the frame, action guard, click state and animation.
            face.keys = labels;
            return true;
        }
        false
    }

    /// Put `mode` on screen. Returns true when it opens anew.
    fn show(&mut self, outcome: Option<Instant>, mut mode: Mode) -> bool {
        if let Mode::Review(face) = &mut mode {
            if let Some(labels) = &self.review_shortcuts
                && face.use_shortcuts
            {
                face.keys.clone_from(labels);
            } else {
                let mac = self.review_shortcuts.is_some();
                face.keys = face.keys.each_ref().map(|key| {
                    key.as_deref()
                        .map(|label| platform::format_key_hint_for(label, mac))
                });
            }
        }
        let same_outcome = outcome.is_some() && self.outcome == outcome;
        self.outcome = outcome;
        match (&mut self.mode, mode) {
            // A later Always-on check only changes the count: no second pulse.
            (Mode::Found(shown), Mode::Found(label)) => *shown = label,
            // The next Review step swaps the card's text without opening it again.
            (Mode::Review(shown), Mode::Review(next)) => *shown = next,
            // Checking a row should not replay the entrance animation.
            (Mode::Applied(shown), Mode::Applied(next))
                if shown.checked.is_some() && next.checked.is_some() =>
            {
                *shown = next
            }
            // The undo cue joins or leaves the capsule already there.
            (shown @ (Mode::Applied(_) | Mode::Capsule { .. }), next) if same_outcome => {
                *shown = next;
            }
            (_, mode) => {
                self.set_mode(mode);
                return true;
            }
        }
        false
    }

    fn sync_input(&self) {
        if let Some(overlay) = self.overlay.upgrade() {
            overlay.set_input(overlay_input_for(&self.mode));
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        let old_input = overlay_input_for(&self.mode);
        let updating_rewrite =
            matches!(self.mode, Mode::Rewrite(..)) && matches!(mode, Mode::Rewrite(..));
        self.mode = mode;
        if overlay_input_for(&self.mode) != old_input {
            if matches!(old_input, OverlayInput::Regions) {
                self.card_click = CardClickState::default();
            }
            self.sync_input();
        }
        if updating_rewrite {
            return;
        }
        self.started = Some(Instant::now());
        self.elapsed = 0.0;
    }

    fn dismiss(&mut self, tx: &mut Tx) -> bool {
        let Some(wake) = self.leave() else {
            return false;
        };
        tx.instant();
        tx.wake_after(wake);
        true
    }

    /// Take the visible surface away. Returns when to wake next, or `None` if nothing
    /// was on screen.
    fn leave(&mut self) -> Option<Duration> {
        if matches!(overlay_input_for(&self.mode), OverlayInput::Regions) {
            self.card_click = CardClickState::default();
            if let Some(overlay) = self.overlay.upgrade() {
                overlay.set_input(OverlayInput::None);
            }
        }
        let has_orb = self.layout.as_ref().is_some_and(|l| l.orb.is_some());
        let wake = match std::mem::take(&mut self.mode) {
            Mode::Spelling(..) => {
                self.set_mode(Mode::Blank);
                KEEP_WARM
            }
            // Reduced motion: no fold or fade, the surface and orb go at once.
            Mode::Applied(_)
            | Mode::Review(_)
            | Mode::Rewrite(..)
            | Mode::Capsule { .. }
            | Mode::Busy
            | Mode::Found(_)
                if self.motion_reduced() =>
            {
                self.set_mode(Mode::Blank);
                KEEP_WARM
            }
            Mode::Applied(flash) => {
                self.set_mode(Mode::Closing(Closing::Applied(flash)));
                FRAME
            }
            Mode::Review(face) => {
                self.set_mode(Mode::Closing(Closing::Review(face)));
                FRAME
            }
            Mode::Rewrite(card, streaming) => {
                self.set_mode(Mode::Closing(Closing::Rewrite(card, streaming)));
                FRAME
            }
            Mode::Capsule {
                label,
                tone,
                has_orb,
            } => {
                self.set_mode(Mode::Closing(Closing::Capsule {
                    label,
                    tone,
                    has_orb,
                }));
                FRAME
            }
            Mode::Found(label) => {
                self.set_mode(Mode::Closing(Closing::Capsule {
                    label,
                    tone: Tone::Warm(0.0),
                    has_orb: false,
                }));
                FRAME
            }
            Mode::Busy if has_orb => {
                self.set_mode(Mode::Closing(Closing::Orb));
                FRAME
            }
            Mode::Busy => {
                self.set_mode(Mode::Blank);
                KEEP_WARM
            }
            mode => {
                self.mode = mode;
                return None;
            }
        };
        Some(wake)
    }
}

fn animate(visual: &mut Visual, _: f64, tx: &mut Tx) -> bool {
    let Some(started) = visual.started else {
        return false;
    };
    tx.instant();
    let elapsed = started.elapsed();
    let seconds = elapsed.as_secs_f32();
    match &visual.mode {
        Mode::Blank if elapsed >= KEEP_WARM => {
            if let Some(overlay) = visual.overlay.upgrade() {
                overlay.hide();
            }
            visual.started = None;
            false
        }
        Mode::Blank => {
            tx.wake_after(KEEP_WARM - elapsed);
            false
        }
        Mode::Closing(closing) if seconds >= closing.duration(visual.layout.as_ref()) => {
            // Keep the transparent layer mapped, including its swapchain, until idle.
            visual.set_mode(Mode::Blank);
            tx.wake_after(KEEP_WARM);
            true
        }
        _ => {
            let Some(interval) = visual.pace().interval() else {
                return false;
            };
            visual.elapsed = seconds.max(visual.elapsed);
            tx.wake_after(interval);
            true
        }
    }
}

fn view(visual: &Visual, cx: &mut Cx<Visual>) -> El {
    let reduced = platform::reduce_motion(
        platform::prefers_reduced_motion(),
        cx.system_reduced_motion(),
    );
    view_with_motion(visual, cx, reduced)
}

fn view_with_motion(visual: &Visual, cx: &Cx<Visual>, reduced: bool) -> El {
    visual.frame_reduced_motion.set(reduced);
    let reduced_motion = visual.motion_reduced();
    let high_contrast = match platform::high_contrast_env_override() {
        Some(overridden) => overridden,
        None => visual.high_contrast || cx.system_increased_contrast(),
    };
    let Some((width, height, backdrop)) = visual.backdrop else {
        return surfaces(visual, reduced_motion, high_contrast);
    };
    el().child(backdrop_el(width, height, backdrop)).child(
        surfaces(visual, reduced_motion, high_contrast)
            .absolute(0.0, 0.0)
            .size(width, height),
    )
}

/// Backdrop style for the `surfaces` visual fixture.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backdrop {
    White,
    Black,
    Busy,
}

fn backdrop_el(width: f32, height: f32, backdrop: Backdrop) -> El {
    match backdrop {
        Backdrop::White => el()
            .absolute(0.0, 0.0)
            .size(width, height)
            .fill(rgb(255, 255, 255, 1.0)),
        Backdrop::Black => el()
            .absolute(0.0, 0.0)
            .size(width, height)
            .fill(rgb(0, 0, 0, 1.0)),
        Backdrop::Busy => busy_backdrop(width, height),
    }
}

fn busy_backdrop(width: f32, height: f32) -> El {
    let step = 12.0 * std::f32::consts::SQRT_2;
    let period = 2.0 * step;
    let mut stripes = rune::Shape::new();
    let mut d = 0.0;
    while d < width + height + period {
        let band = |start: f32, end: f32| {
            vec![
                [start, 0.0],
                [end, 0.0],
                [end - height, height],
                [start - height, height],
            ]
        };
        stripes = stripes
            .fill(band(d, d + step), rgb(255, 255, 255, 0.18))
            .fill(band(d + step, d + period), rgb(15, 23, 42, 0.07));
        d += period;
    }

    let blob = |center: [f32; 2], radius_frac: f32, color: (u8, u8, u8, f32)| {
        el().absolute(0.0, 0.0).size(width, height).radial_gradient(
            center,
            [width * radius_frac, height * radius_frac],
            [
                (0.0, rgb(color.0, color.1, color.2, color.3)),
                (1.0, rgb(color.0, color.1, color.2, 0.0)),
            ],
        )
    };

    el().absolute(0.0, 0.0)
        .size(width, height)
        .clip_rounded(0.0)
        .linear_gradient(
            125.0_f32.to_radians(),
            [
                (0.0, rgb(253, 230, 138, 1.0)),
                (0.34, rgb(252, 165, 165, 1.0)),
                (0.68, rgb(147, 197, 253, 1.0)),
                (1.0, rgb(134, 239, 172, 1.0)),
            ],
        )
        .child(el().absolute(0.0, 0.0).size(width, height).shape(stripes))
        .child(blob([0.14, 0.22], 0.42, (255, 107, 139, 0.60)))
        .child(blob([0.86, 0.18], 0.44, (56, 189, 248, 0.65)))
        .child(blob([0.72, 0.84], 0.46, (250, 204, 21, 0.67)))
        .child(blob([0.24, 0.86], 0.44, (168, 85, 247, 0.60)))
}

/// What gram draws for the mode on screen.
#[derive(Clone, Copy)]
struct Pose {
    scale: f32,
    pop_opacity: f32,
    orb_opacity: f32,
    elapsed: f32,
    reduced_motion: bool,
    finish: Finish,
}

fn surfaces(visual: &Visual, reduced_motion: bool, high_contrast: bool) -> El {
    let finish = Finish {
        theme: visual.theme,
        high_contrast,
    };
    let Some(layout) = &visual.layout else {
        return el();
    };
    let t = visual.elapsed;
    let pose = Pose {
        scale: if reduced_motion {
            1.0
        } else {
            visual.entrance(t)
        },
        pop_opacity: if reduced_motion {
            1.0
        } else {
            visual.entrance_opacity(t)
        },
        orb_opacity: 1.0,
        elapsed: t,
        reduced_motion,
        finish,
    };
    match &visual.mode {
        Mode::Blank => el(),
        Mode::Busy => match orb_frame(&visual.mode, layout) {
            Some((rect, kind)) => el().children([finish.orb(rect, kind, t, reduced_motion)]),
            None => el(),
        },
        Mode::Applied(flash) => flash_view(layout, flash, pose, true),
        Mode::Rewrite(card, streaming) => rewrite_view(layout, card, *streaming, pose, true),
        Mode::Capsule {
            label,
            tone,
            has_orb,
        } => capsule_view(layout, label, *tone, *has_orb, pose),
        Mode::Spelling(original, replacement) => {
            let rect = layout.capsule;
            let ink = finish.ink();
            let accent = if finish.high_contrast { ink } else { warm() };
            el().child(
                glass_surface(
                    rect,
                    rect.height as f32 / 2.0,
                    GlassSpec {
                        above: layout.above,
                        cast_shadow: true,
                        orb_glow: false,
                        finish,
                    },
                )
                .child(
                    row()
                        .absolute(0.0, 0.0)
                        .size(rect.width as f32, rect.height as f32)
                        .items_center()
                        .justify_center()
                        .gap(6.0)
                        .child(text(original).font(TextStyle::new(13.0, 500.0)).color(ink))
                        .child(text("→").font(TextStyle::new(13.0, 500.0)).color(accent))
                        .child(
                            text(replacement)
                                .font(TextStyle::new(13.0, 650.0))
                                .color(accent),
                        ),
                ),
            )
        }
        Mode::Found(label) => {
            let pulse = finish.hint_pulse((t - ENTRANCE).max(0.0), reduced_motion);
            capsule_view(layout, label, Tone::Warm(pulse), false, pose)
        }
        Mode::Review(face) => review_view(layout, face, pose, true),
        Mode::Closing(_) if reduced_motion => el(),
        Mode::Closing(closing) => closing_view(layout, closing, t, reduced_motion, finish),
    }
}

fn closing_view(
    layout: &Layout,
    closing: &Closing,
    t: f32,
    reduced_motion: bool,
    finish: Finish,
) -> El {
    if matches!(closing, Closing::Orb) {
        let Some(rect) = layout.orb else {
            return el();
        };
        let p = (t / ORB_FADE).clamp(0.0, 1.0);
        return el().child(
            finish
                .orb(rect, OrbKind::Steady, 0.0, reduced_motion)
                .origin(0.5, 0.5)
                .scale(1.0 - 0.28 * p)
                .opacity(1.0 - p),
        );
    }
    if closing.has_orb(Some(layout)) {
        if t >= FOLD {
            let Some(rect) = layout.orb else {
                return el();
            };
            let p = ((t - FOLD) / ORB_FADE).clamp(0.0, 1.0);
            return el().child(
                finish
                    .orb(rect, OrbKind::Steady, 0.0, reduced_motion)
                    .origin(0.5, 0.5)
                    .scale(1.0 - 0.28 * p)
                    .opacity(1.0 - p),
            );
        }
        let p = (t / FOLD).clamp(0.0, 1.0);
        let pose = Pose {
            scale: 1.0 - 0.76 * p,
            pop_opacity: 1.0 - p,
            orb_opacity: 1.0,
            elapsed: 0.0,
            reduced_motion,
            finish,
        };
        return match closing {
            Closing::Applied(flash) => flash_view(layout, flash, pose, false),
            Closing::Review(face) => review_view(layout, face, pose, false),
            Closing::Rewrite(card, streaming) => {
                rewrite_view(layout, card, *streaming, pose, false)
            }
            Closing::Capsule {
                label,
                tone,
                has_orb,
            } => capsule_view(layout, label, *tone, *has_orb, pose),
            Closing::Orb => el(),
        };
    }
    let opacity = (1.0 - t / FADE).clamp(0.0, 1.0);
    let pose = Pose {
        scale: 1.0,
        pop_opacity: opacity,
        orb_opacity: opacity,
        elapsed: 0.0,
        reduced_motion,
        finish,
    };
    match closing {
        Closing::Applied(flash) => flash_view(layout, flash, pose, false),
        Closing::Review(face) => review_view(layout, face, pose, false),
        Closing::Rewrite(card, streaming) => rewrite_view(layout, card, *streaming, pose, false),
        Closing::Capsule {
            label,
            tone,
            has_orb,
        } => capsule_view(layout, label, *tone, *has_orb, pose),
        Closing::Orb => el(),
    }
}

fn origin_toward(rect: ScreenRect, orb: Option<ScreenRect>, fallback_above: bool) -> (f32, f32) {
    match orb {
        Some(orb) => {
            let cx = orb.x + orb.width / 2.0;
            let cy = orb.y + orb.height / 2.0;
            let ox = ((cx - rect.x) / rect.width.max(1.0)).clamp(0.0, 1.0) as f32;
            let oy = ((cy - rect.y) / rect.height.max(1.0)).clamp(0.0, 1.0) as f32;
            (ox, oy)
        }
        None => (1.0, if fallback_above { 1.0 } else { 0.0 }),
    }
}

fn rewrite_view(
    layout: &Layout,
    card: &RewriteCard,
    streaming: bool,
    pose: Pose,
    interactive: bool,
) -> El {
    let opens_upward = layout.above;
    let card_el = layout.card.map(|rect| {
        let (ox, oy) = origin_toward(rect, layout.orb, opens_upward);
        rewrite_card::view(
            rect,
            card,
            streaming,
            opens_upward,
            layout.orb.is_some(),
            pose.finish,
            interactive,
        )
        .origin(ox, oy)
        .scale(pose.scale)
        .opacity(pose.pop_opacity)
    });
    let status = match layout.orb {
        Some(rect) => {
            let kind = if streaming {
                OrbKind::Streaming
            } else {
                OrbKind::Steady
            };
            pose.finish
                .orb(rect, kind, pose.elapsed, pose.reduced_motion)
                .opacity(pose.orb_opacity)
        }
        None => capsule(
            layout.capsule,
            "Rewrite",
            Some(Tone::Blue),
            false,
            layout.above,
            true,
            pose.finish,
        )
        .scale(pose.scale)
        .opacity(pose.pop_opacity),
    };
    el().children(card_el).child(status)
}

fn capsule_view(layout: &Layout, label: &str, tone: Tone, has_orb: bool, pose: Pose) -> El {
    let orb_rect = has_orb.then_some(layout.orb).flatten();
    let (ox, oy) = origin_toward(layout.capsule, orb_rect, layout.above);
    el().child(
        capsule(
            layout.capsule,
            label,
            Some(tone),
            orb_rect.is_some(),
            layout.above,
            true,
            pose.finish,
        )
        .origin(ox, oy)
        .scale(pose.scale)
        .opacity(pose.pop_opacity),
    )
    .children(orb_rect.map(|rect| {
        pose.finish
            .orb(rect, OrbKind::Steady, pose.elapsed, pose.reduced_motion)
            .opacity(pose.orb_opacity)
    }))
}

/// Review's card with the orb on its corner.
fn review_view(layout: &Layout, face: &ReviewFace, pose: Pose, interactive: bool) -> El {
    let opens_upward = layout.above;
    el().children(layout.card.map(|rect| {
        let (ox, oy) = origin_toward(rect, layout.orb, opens_upward);
        review_card(
            rect,
            face,
            opens_upward,
            layout.orb.is_some(),
            pose.finish,
            interactive,
        )
        .origin(ox, oy)
        .scale(pose.scale)
        .opacity(pose.pop_opacity)
    }))
    .children(layout.orb.map(|rect| {
        pose.finish
            .orb(rect, OrbKind::Steady, pose.elapsed, pose.reduced_motion)
            .opacity(pose.orb_opacity)
    }))
}

/// Header, "from → to", context, progress dots and action buttons, with room for the corner orb.
fn review_card(
    rect: ScreenRect,
    face: &ReviewFace,
    above: bool,
    has_orb: bool,
    finish: Finish,
    interactive: bool,
) -> El {
    const PAD: f32 = 10.0;
    const DOT: f32 = 6.0;
    const PITCH: f32 = 12.0;
    let width = rect.width as f32;
    let inner = width - 2.0 * PAD;
    let (x, mut y) = (PAD, 6.0);
    let ink = finish.ink();
    let dim = finish.muted();

    let header_w = if !above && has_orb {
        (inner - 20.0).max(0.0)
    } else {
        inner
    };
    let header = match face.label.strip_prefix("Review ") {
        Some(step) => row()
            .absolute(x, y)
            .size(header_w, 18.0)
            .items_center()
            .gap(6.0)
            .child(text("Review").font(TextStyle::new(11.0, 600.0)).color(ink))
            .child(el().size(3.0, 3.0).radius(1.5).fill(rgb(
                250,
                245,
                235,
                if finish.high_contrast { 0.85 } else { 0.55 },
            )))
            .child(
                text(step)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(dim)
                    .truncate()
                    .max_w((header_w - 56.0).max(0.0)),
            ),
        None => row()
            .absolute(x, y)
            .size(header_w, 18.0)
            .items_center()
            .child(
                text(&face.label)
                    .font(TextStyle::new(11.0, 600.0))
                    .color(ink)
                    .truncate()
                    .max_w(header_w),
            ),
    };
    y += 20.0;

    let half = (inner - 24.0) / 2.0;
    let change = row()
        .absolute(x, y)
        .size(inner, 24.0)
        .items_center()
        .gap(6.0)
        .child(
            text(if face.from.is_empty() {
                "\u{2205}"
            } else {
                &face.from
            })
            .font(TextStyle::new(13.0, 400.0))
            .color(dim)
            .truncate()
            .max_w(half),
        )
        .child(
            text("\u{2192}")
                .font(TextStyle::new(13.0, 400.0))
                .color(warm()),
        )
        .child(
            text(&face.to)
                .font(TextStyle::new(13.0, 600.0))
                .color(ink)
                .truncate()
                .max_w(half),
        );
    y += 26.0;

    let side = (inner / 3.0).max(0.0);
    let context = row()
        .absolute(x, y)
        .size(inner, 18.0)
        .items_center()
        .child(
            text(&face.before)
                .font(TextStyle::new(11.0, 400.0))
                .color(dim)
                .truncate()
                .max_w(side),
        )
        .child(
            text(if face.from.is_empty() {
                "|"
            } else {
                &face.from
            })
            .font(TextStyle::new(11.0, 600.0))
            .color(warm())
            .truncate()
            .max_w(side),
        )
        .child(
            text(&face.after)
                .font(TextStyle::new(11.0, 400.0))
                .color(dim)
                .truncate()
                .max_w(side),
        );
    y += 22.0;

    // One dot per step. Past what fits, the strip shows the steps around the current one.
    let fit = (((inner - DOT) / PITCH).floor() as usize + 1).max(1);
    let first = face
        .current
        .saturating_sub(fit / 2)
        .min(face.marks.len().saturating_sub(fit));
    let dots_y = y;
    let dots = face
        .marks
        .iter()
        .enumerate()
        .skip(first)
        .take(fit)
        .map(|(index, mark)| {
            let color = match mark {
                ReviewMark::Accepted => green(),
                ReviewMark::Skipped => rgb(
                    205,
                    212,
                    224,
                    if finish.high_contrast { 0.70 } else { 0.45 },
                ),
                ReviewMark::Pending => rgb(
                    250,
                    245,
                    235,
                    if finish.high_contrast { 0.42 } else { 0.22 },
                ),
            };
            let size = if index == face.current {
                DOT + 2.0
            } else {
                DOT
            };
            el().absolute(
                x + (index - first) as f32 * PITCH + (DOT - size) / 2.0,
                dots_y + (DOT + 2.0 - size) / 2.0,
            )
            .size(size, size)
            .radius(size / 2.0)
            .fill(if index == face.current { warm() } else { color })
        });
    y += 16.0;

    let actions_w = if above && has_orb {
        (inner - 20.0).max(0.0)
    } else {
        inner
    };
    let [accept_hint, skip_hint, close_hint] =
        fit_review_shortcuts(face.keys.each_ref().map(Option::as_deref), actions_w);
    // Room for a stacked button; a one-line button stays where a 26 px row would put it.
    let actions = row()
        .absolute(x, y - 2.0)
        .size(actions_w, 30.0)
        .items_center()
        .gap(6.0)
        .child(card_button(
            "review-accept",
            "Accept",
            accept_hint,
            true,
            finish,
            interactive,
            face.frame,
            CardAction::Review(ReviewAction::Accept),
        ))
        .child(card_button(
            "review-skip",
            "Skip",
            skip_hint,
            false,
            finish,
            interactive,
            face.frame,
            CardAction::Review(ReviewAction::Skip),
        ))
        .child(el().grow(1.0))
        .child(card_button(
            "review-close",
            "Close",
            close_hint,
            false,
            finish,
            interactive,
            face.frame,
            CardAction::Review(ReviewAction::Close),
        ));

    glass_surface(
        rect,
        10.0,
        GlassSpec {
            above,
            cast_shadow: true,
            orb_glow: has_orb,
            finish,
        },
    )
    .child(header)
    .child(change)
    .child(context)
    .children(dots)
    .child(actions)
}

#[derive(Clone, Copy)]
struct ReviewButtonPalette {
    fill: Color,
    hover: Color,
    press: Color,
    border: Option<(f32, Color)>,
    label_ink: Color,
    key_ink: Color,
}

fn review_button_palette(primary: bool, finish: Finish) -> ReviewButtonPalette {
    match (primary, finish.high_contrast) {
        (true, false) => ReviewButtonPalette {
            fill: finish.action(),
            hover: rgb(255, 255, 255, 0.36),
            press: rgb(20, 38, 72, 0.24),
            border: None,
            label_ink: rgb(17, 21, 29, 1.0),
            key_ink: rgb(17, 21, 29, 0.88),
        },
        (true, true) => ReviewButtonPalette {
            fill: rgb(219, 236, 255, 1.0),
            hover: rgb(255, 255, 255, 0.55),
            press: rgb(20, 38, 72, 0.16),
            border: Some((1.0, rgb(255, 255, 255, 1.0))),
            label_ink: rgb(8, 12, 18, 1.0),
            key_ink: rgb(8, 12, 18, 1.0),
        },
        (false, false) => ReviewButtonPalette {
            fill: rgb(255, 255, 255, 0.0),
            hover: rgb(179, 199, 230, 0.14),
            press: rgb(6, 9, 16, 0.72),
            border: None,
            label_ink: finish.ink(),
            key_ink: rgb(222, 228, 238, 1.0),
        },
        (false, true) => ReviewButtonPalette {
            fill: rgb(25, 31, 43, 1.0),
            hover: rgb(255, 255, 255, 0.16),
            press: rgb(100, 130, 175, 0.35),
            border: Some((1.5, rgb(255, 255, 255, 0.90))),
            label_ink: primary_ink(true),
            key_ink: muted_ink(true),
        },
    }
}

#[derive(Clone, Copy)]
struct FittedShortcut<'a> {
    text: &'a str,
    max_w: Option<f32>,
    /// Drawn under the button's label instead of beside it.
    under: bool,
}

/// The shortcuts the three buttons can show on their one line.
fn fit_review_shortcuts<'a>(
    slots: [Option<&'a str>; 3],
    actions_w: f32,
) -> [Option<FittedShortcut<'a>>; 3] {
    // Base widths of the three buttons without shortcuts ("Accept", "Skip", "Close") + 3 row gaps
    // (the spacer between Skip and Close adds a third gap), including small rounding headroom.
    const BASE_ROW_W: f32 = 180.0;
    const KEY_GAP: f32 = 6.0;
    const MIN_KEY_W: f32 = 18.0;
    // The widths of the button labels.
    const ACCEPT_W: f32 = 41.0;
    const SKIP_W: f32 = 23.0;
    const CLOSE_W: f32 = 33.0;

    let key_est = |s: &str| s.chars().count() as f32 * 5.5 + 2.0;
    let layout_for = |slots: [Option<&'a str>; 3]| -> Option<[Option<FittedShortcut<'a>>; 3]> {
        let count = slots.iter().filter(|s| s.is_some()).count();
        let avail = actions_w - BASE_ROW_W - count as f32 * KEY_GAP;
        if count == 0 {
            return Some([None, None, None]);
        }
        if avail < count as f32 * MIN_KEY_W {
            return None;
        }
        let widths = slots.map(|s| s.map(key_est));
        let needed: f32 = widths.iter().flatten().sum();
        if needed <= avail {
            return Some(slots.map(|s| {
                s.map(|text| FittedShortcut {
                    text,
                    max_w: None,
                    under: false,
                })
            }));
        }
        // Keep short shortcuts untruncated and share any remaining budget across longer ones.
        let mut remaining = avail;
        let mut caps: [Option<f32>; 3] = [None, None, None];
        let mut long_indices = Vec::new();
        let fair = avail / count as f32;
        for (idx, w) in widths.iter().enumerate() {
            if let Some(w) = w {
                if *w <= fair {
                    remaining -= *w;
                } else {
                    long_indices.push(idx);
                }
            }
        }
        if !long_indices.is_empty() {
            let per_long = (remaining / long_indices.len() as f32)
                .floor()
                .max(MIN_KEY_W);
            for idx in long_indices {
                caps[idx] = Some(per_long);
            }
        }
        Some([
            slots[0].map(|text| FittedShortcut {
                text,
                max_w: caps[0],
                under: false,
            }),
            slots[1].map(|text| FittedShortcut {
                text,
                max_w: caps[1],
                under: false,
            }),
            slots[2].map(|text| FittedShortcut {
                text,
                max_w: caps[2],
                under: false,
            }),
        ])
    };

    let [Some(accept), Some(skip), stop] = slots else {
        return layout_for(slots).unwrap_or([None, None, None]);
    };
    let without_stop =
        || layout_for([Some(accept), Some(skip), None]).unwrap_or([None, None, None]);
    // Where gram cannot catch keys, Close's shortcut is a chord like the other two. Three do not
    // fit on one line, and a cut chord names no key, so it goes under "Close". Longer chords,
    // such as macOS's, or a narrower card put all three under their labels.
    if let Some(stop) = stop.filter(|stop| key_est(stop) > CLOSE_W) {
        let line = actions_w - BASE_ROW_W;
        let beside = key_est(accept) + key_est(skip);
        if beside + key_est(stop) > line - 3.0 * KEY_GAP {
            // Under a label, only the part wider than the label takes room on the line.
            let wider = |key: &str, label: f32| (key_est(key) - label).max(0.0);
            let close_only = beside + wider(stop, CLOSE_W) <= line - 2.0 * KEY_GAP;
            let all = wider(accept, ACCEPT_W) + wider(skip, SKIP_W) + wider(stop, CLOSE_W);
            if !close_only && all > line {
                return without_stop();
            }
            let whole = |text, under| {
                Some(FittedShortcut {
                    text,
                    max_w: None,
                    under,
                })
            };
            return [
                whole(accept, !close_only),
                whole(skip, !close_only),
                whole(stop, true),
            ];
        }
    }

    layout_for([Some(accept), Some(skip), stop])
        .or_else(|| stop.map(|_| without_stop()))
        .unwrap_or([None, None, None])
}

fn bind_card_action(
    button: El,
    frame: SurfaceFrame,
    action: CardAction,
    palette: ReviewButtonPalette,
) -> El {
    button
        .hit()
        .hover(palette.hover)
        .press(palette.press)
        .cursor(Cursor::Pointer)
        .on_drag(move |visual: &mut Visual, drag, tx| {
            visual.handle_card_button_drag(frame, action, drag, tx);
        })
        .on_press_tx(move |visual: &mut Visual, tx: &mut Tx| {
            visual.handle_card_button_press(frame, action, tx);
        })
}

#[allow(clippy::too_many_arguments)]
fn card_button(
    key: &'static str,
    label: &'static str,
    shortcut: Option<FittedShortcut<'_>>,
    primary: bool,
    finish: Finish,
    interactive: bool,
    frame: SurfaceFrame,
    action: CardAction,
) -> El {
    let palette = review_button_palette(primary, finish);
    let under = shortcut.is_some_and(|shortcut| shortcut.under);
    let mut btn = if under { col() } else { row() }
        .key(key)
        .role("button")
        .label(label)
        .focusable(false)
        .preserve_focus_on_press(true)
        .h(if under { 30.0 } else { 26.0 })
        .px(if primary { 10.0 } else { 8.0 })
        .radius(7.0)
        .items_center()
        .gap(if under { 0.0 } else { 6.0 })
        .fill(palette.fill);
    if under {
        btn = btn.justify_center();
    }
    if interactive {
        btn = bind_card_action(btn, frame, action, palette).press_scale(0.97);
    }
    if let Some((width, color)) = palette.border {
        btn = btn.border(width, color);
    }
    btn.child(
        text(label)
            .font(TextStyle::new(12.0, if primary { 600.0 } else { 540.0 }))
            .color(palette.label_ink)
            .a11y_hidden(),
    )
    .children(shortcut.map(|shortcut| {
        let size = if shortcut.under { 9.5 } else { 10.5 };
        let mut el = text(shortcut.text)
            .font(TextStyle::new(size, 500.0))
            .color(palette.key_ink)
            .a11y_hidden();
        if let Some(max_w) = shortcut.max_w {
            el = el.truncate().max_w(max_w);
        }
        el
    }))
}

fn entrance_scale(t: f32) -> f32 {
    if t < ENTRANCE {
        Spring::new(ENTRANCE, 0.04).sample(0.24, 0.0, 1.0, t).0
    } else {
        1.0
    }
}

/// The result capsule with the orb at its end, and the change card when shown.
fn flash_view(layout: &Layout, flash: &Flash, pose: Pose, interactive: bool) -> El {
    let opens_upward = layout.above;
    let has_card = layout.card.is_some();
    let (cap_ox, cap_oy) = origin_toward(layout.capsule, layout.orb, opens_upward);
    el().child(
        capsule(
            layout.capsule,
            &flash.label,
            Some(if flash.preview.is_some() {
                Tone::Warm(0.0)
            } else {
                Tone::Notice
            }),
            layout.orb.is_some(),
            opens_upward,
            !has_card,
            pose.finish,
        )
        .origin(cap_ox, cap_oy)
        .scale(pose.scale)
        .opacity(pose.pop_opacity),
    )
    .children(layout.card.map(|rect| {
        let (ox, oy) = origin_toward(rect, layout.orb, opens_upward);
        card(rect, flash, opens_upward, pose.finish, interactive)
            .origin(ox, oy)
            .scale(pose.scale)
            .opacity(pose.pop_opacity)
    }))
    .children(layout.orb.map(|rect| {
        pose.finish
            .orb(rect, OrbKind::Steady, pose.elapsed, pose.reduced_motion)
            .opacity(pose.orb_opacity)
    }))
}

/// Shared plate options for capsules and cards.
#[derive(Clone, Copy)]
pub(crate) struct GlassSpec {
    pub(crate) above: bool,
    pub(crate) cast_shadow: bool,
    pub(crate) orb_glow: bool,
    pub(crate) finish: Finish,
}

fn glass_grain() -> &'static rune::Pixels {
    static GRAIN: std::sync::OnceLock<rune::Pixels> = std::sync::OnceLock::new();
    GRAIN.get_or_init(|| {
        const SIDE: u32 = 384;
        let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
        let mut state: u64 = 0x517c_c1b7_2722_0a95;
        for _ in 0..(SIDE * SIDE) {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let light = (state & 1) == 0;
            let val = if light { 255u8 } else { 10u8 };
            let alpha = if light {
                ((state >> 8) % 7) as u8
            } else {
                ((state >> 8) % 6) as u8
            };
            rgba.extend_from_slice(&[val, val, val, alpha]);
        }
        let pixels = rune::Pixels::new();
        pixels.set(SIDE, SIDE, rgba);
        pixels
    })
}

/// A matte plate or Cobalt glass, with the same placement and text bounds.
/// In high contrast: solid card with clear double borders and no shadow.
pub(crate) fn glass_surface(rect: ScreenRect, radius: f32, spec: GlassSpec) -> El {
    let (width, height) = (rect.width as f32, rect.height as f32);
    if spec.finish.high_contrast {
        let inner_w = (width - 2.0).max(0.0);
        let inner_h = (height - 2.0).max(0.0);
        let inner_r = (radius - 1.0).max(0.0);
        return el()
            .absolute(rect.x as f32, rect.y as f32)
            .size(width, height)
            .radius(radius)
            .fill(rgb(17, 21, 29, 1.0))
            .border(1.0, rgb(0, 0, 0, 1.0))
            .child(
                el().absolute(1.0, 1.0)
                    .size(inner_w, inner_h)
                    .radius(inner_r)
                    .border(1.5, rgb(255, 255, 255, 1.0)),
            );
    }
    if let Some((top, body, rule)) = spec.finish.matte() {
        // Keep the cap within the header on tall cards and scale it down on capsules.
        let cap = (28.0 / height).min(0.38);
        let plate = el()
            .absolute(rect.x as f32, rect.y as f32)
            .size(width, height)
            .radius(radius)
            .fill(body);
        let plate = if spec.finish.theme == SurfaceTheme::Ember {
            plate.linear_gradient(
                std::f32::consts::PI,
                [(0.0, top), (cap, top), (cap, body), (1.0, body)],
            )
        } else {
            plate.gradient(top, body)
        };
        return plate.border(1.0, rgb(255, 255, 255, 0.16)).child(
            el().absolute(radius, 0.0)
                .size((width - 2.0 * radius).max(0.0), 1.0)
                .fill(rule),
        );
    }
    let mut plate = el()
        .absolute(rect.x as f32, rect.y as f32)
        .size(width, height)
        .radius(radius)
        .fill(rgb(24, 30, 42, 0.87))
        .radial_gradient(
            [0.5, 0.5],
            [width * 0.56, height * 0.60],
            [
                (0.0, rgb(18, 23, 33, 0.90)),
                (0.58, rgb(20, 26, 37, 0.76)),
                (0.86, rgb(24, 30, 42, 0.34)),
                (1.0, rgb(24, 30, 42, 0.0)),
            ],
        );
    if spec.cast_shadow {
        plate = plate.box_shadow(Shadow {
            x: 0.0,
            y: if spec.above { -5.0 } else { 5.0 },
            blur: 8.0,
            spread: -1.0,
            color: rgb(8, 18, 36, 0.25),
            inset: false,
        });
    }
    let sheen = el()
        .absolute(0.0, 0.0)
        .size(width, height.min(48.0))
        .linear_gradient(
            166.0_f32.to_radians(),
            [
                (0.0, rgb(255, 255, 255, 0.11)),
                (0.36, rgb(255, 255, 255, 0.025)),
                (0.62, rgb(255, 255, 255, 0.0)),
            ],
        );
    let top_rim = el()
        .absolute(0.0, 0.0)
        .size(width, height)
        .radius(radius)
        .box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 0.0,
            spread: 0.0,
            color: rgb(255, 255, 255, 0.22),
            inset: true,
        });
    let orb_tint = spec.orb_glow.then(|| {
        el().absolute(0.0, 0.0).size(width, height).radial_gradient(
            [0.94, if spec.above { 1.0 } else { 0.0 }],
            [width * 0.44, height * 0.80],
            [
                (0.0, rgb(116, 176, 255, 0.16)),
                (1.0, rgb(116, 176, 255, 0.0)),
            ],
        )
    });
    let grain = el()
        .absolute(0.0, 0.0)
        .size(width, height)
        .pixels_fit(glass_grain(), rune::SurfaceFit::Fill);
    let border = el()
        .absolute(0.0, 0.0)
        .size(width, height)
        .radius(radius)
        .border_gradient(1.0, rgb(255, 255, 255, 0.34), rgb(255, 255, 255, 0.14));
    plate.child(
        el().absolute(0.0, 0.0)
            .size(width, height)
            .clip_rounded(radius)
            .child(sheen)
            .child(top_rim)
            .children(orb_tint)
            .child(grain)
            .child(border),
    )
}

/// A capsule with its label. `has_orb` reserves space at the right end for the attached orb
/// instead of showing a left dot; otherwise `tone` picks the dot.
fn capsule(
    rect: ScreenRect,
    label: &str,
    tone: Option<Tone>,
    has_orb: bool,
    above: bool,
    cast_shadow: bool,
    finish: Finish,
) -> El {
    let radius = rect.height as f32 / 2.0;
    let plate = glass_surface(
        rect,
        radius,
        GlassSpec {
            above,
            cast_shadow,
            orb_glow: has_orb,
            finish,
        },
    );
    let ink = finish.ink();
    if has_orb {
        return plate.child(
            row()
                .absolute(0.0, 0.0)
                .size(rect.width as f32, rect.height as f32)
                .items_center()
                .child(el().size(12.0, 1.0))
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, 500.0))
                        .color(ink)
                        .truncate()
                        .max_w((rect.width as f32 - 28.0).max(0.0)),
                ),
        );
    }
    let marker = tone.and_then(|tone| finish.marker(tone));
    let dot = match tone {
        Some(Tone::Error) => Some(rgb(232, 112, 104, 1.0)),
        Some(Tone::Notice) => Some(rgb(107, 213, 134, 1.0)),
        Some(Tone::Warm(_)) => Some(warm()),
        Some(Tone::Blue) => Some(finish.action()),
        Some(Tone::Plain) | None => None,
    };
    let padding = if marker.is_some() {
        34.0
    } else if dot.is_some() {
        25.0
    } else {
        12.0
    };
    let marker = marker.or_else(|| dot.map(|dot| el().size(7.0, 7.0).radius(3.5).fill(dot)));
    plate.child(
        row()
            .absolute(0.0, 0.0)
            .size(rect.width as f32, rect.height as f32)
            .items_center()
            .justify_center()
            .gap(6.0)
            .children(marker)
            .child(
                text(label)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(ink)
                    .truncate()
                    .max_w((rect.width as f32 - padding).max(0.0)),
            ),
    )
}

/// One line per change, "from → to", on the shared glass plate.
fn card(rect: ScreenRect, flash: &Flash, above: bool, finish: Finish, interactive: bool) -> El {
    const ROW: f32 = 24.0;
    const PAD: f32 = 8.0;
    let width = rect.width as f32;
    let frame = flash.interactive_frame();
    let text_width = if frame.is_some() {
        ChangeCard::interactive_column_width(rect.width)
    } else {
        ChangeCard::column_width(rect.width)
    } as f32;
    let line = |y: f32| {
        row()
            .absolute(PAD, y)
            .size(width - 2.0 * PAD, ROW)
            .items_center()
            .gap(6.0)
    };
    let from = |value: &str| {
        text(value)
            .font(TextStyle::new(12.0, 400.0))
            .color(finish.muted())
            .truncate()
            .max_w(text_width)
    };
    let to = |value: &str| {
        text(value)
            .font(TextStyle::new(12.0, 500.0))
            .color(finish.ink())
            .truncate()
            .max_w(text_width)
    };
    let arrow = || {
        text("\u{2192}")
            .font(TextStyle::new(12.0, 400.0))
            .color(rgb(107, 213, 134, 1.0))
    };
    let top = PAD;
    glass_surface(
        rect,
        10.0,
        GlassSpec {
            above,
            cast_shadow: true,
            orb_glow: false,
            finish,
        },
    )
    .children(
        flash
            .rows
            .iter()
            .enumerate()
            .map(|(index, (before, after))| {
                let mut row = line(top + index as f32 * ROW);
                if let Some(frame) = frame {
                    row = row
                        .key(format!("change-row-{index}"))
                        .focusable(false)
                        .preserve_focus_on_press(true)
                        .radius(4.0);
                    row = if let Some(checked) = &flash.checked {
                        let on = checked[index];
                        let mut mark = el()
                            .size(14.0, 14.0)
                            .radius(3.0)
                            .border(1.0, finish.ink())
                            .items_center()
                            .justify_center();
                        if on {
                            let palette = review_button_palette(true, finish);
                            mark = mark.fill(palette.fill).child(
                                text("✓")
                                    .font(TextStyle::new(12.0, 650.0))
                                    .color(palette.label_ink),
                            );
                        }
                        row.role("checkbox")
                            .label(format!("Include change {}", index + 1))
                            .checked(on)
                            .child(mark)
                    } else {
                        row.role("button")
                            .label(format!("Revert change {}", index + 1))
                            .child(
                                text("↶")
                                    .w(14.0)
                                    .font(TextStyle::new(14.0, 600.0))
                                    .color(finish.action()),
                            )
                    };
                    if interactive {
                        row = bind_card_action(
                            row,
                            frame,
                            CardAction::ChangeRow(index),
                            review_button_palette(false, finish),
                        );
                    }
                }
                row.children([from(before), arrow(), to(after)])
            }),
    )
    .children((flash.more > 0).then(|| {
        row()
            .absolute(PAD, top + flash.rows.len() as f32 * ROW)
            .size(width - 2.0 * PAD, ROW)
            .items_center()
            .child(
                text(format!("+{} more", flash.more))
                    .font(TextStyle::new(12.0, 400.0))
                    .color(finish.muted()),
            )
    }))
}

/// The status orb's state: a compact, calm indicator that reads on both white
/// and black fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrbKind {
    /// A Fix or Review check is running.
    Busy,
    /// A Rewrite is streaming.
    Streaming,
    /// Attached to an open pop-up, with only ambient motion.
    Steady,
}

/// A 5×5 pixel matrix inside the orb: `0` skips the outer corners so the grid sits inside
/// the sphere, `1` is the subtle CRT phosphor grid, `2` is the outer tips of the Pixel Orb
/// cross, `3` is the inner cross arms, and `4` is the bright core.
const ORB_GRID: [[u8; 5]; 5] = [
    [0, 1, 2, 1, 0],
    [1, 1, 3, 1, 1],
    [2, 3, 4, 3, 2],
    [1, 1, 3, 1, 1],
    [0, 1, 2, 1, 0],
];

fn cobalt_orb(
    rect: ScreenRect,
    kind: OrbKind,
    elapsed: f32,
    reduced_motion: bool,
    high_contrast: bool,
) -> El {
    let size = rect.width as f32;
    let glow = orb_glow(kind, elapsed, reduced_motion);
    let pulse = ((glow - 0.45) / 0.5).clamp(0.0, 1.0);

    // Move the reflection across the glass at rest. While working, chase
    // light around the four arms without moving or recoloring any pixels.
    let (reflection, chase) = if reduced_motion {
        ([0.41, 0.30], None)
    } else if kind == OrbKind::Steady {
        let drift = 0.085 * (std::f32::consts::TAU * elapsed / 6.0).sin();
        ([0.41 + drift, 0.30], None)
    } else {
        let period = if kind == OrbKind::Busy { 1.4 } else { 0.9 };
        let (sin, cos) = (std::f32::consts::TAU * elapsed / period).sin_cos();
        ([0.41 + 0.13 * cos, 0.30 + 0.10 * sin], Some((sin, cos)))
    };

    // Integer-aligned grid inside a 20 pt orb (`3, 6, 9, 12, 15`, 2 pt cells) stays crisp at
    // both 1× and 2× without half-pixel blur.
    let grid_len = ORB_GRID.len() as f32;
    let pitch = (size * 0.15).round().max(2.0);
    let pixel = (size * 0.10).round().max(1.0);
    let span = (grid_len - 1.0) * pitch + pixel;
    let inset = ((size - span) / 2.0).round();

    let base_fill = rgb(9, 42, 116, 1.0);
    let body_stops = [
        (0.01, rgb(151, 216, 255, 1.0)),
        (0.49, rgb(57, 143, 255, 1.0)),
        (0.75, rgb(20, 64, 176, 1.0)),
        (1.0, rgb(9, 42, 116, 1.0)),
    ];
    let bounce_stops = [
        (0.0, rgb(106, 231, 255, 0.92)),
        (0.58, rgb(59, 134, 254, 0.72)),
        (1.0, rgb(59, 134, 254, 0.0)),
    ];
    let halo_color = rgb(87, 153, 255, 0.46 + 0.26 * pulse);

    let pixels = ORB_GRID.iter().enumerate().flat_map(|(row, cells)| {
        cells.iter().enumerate().filter_map(move |(col, &mark)| {
            let glow = if let Some((sin, cos)) = chase {
                let along = (col as f32 - 2.0) * cos + (row as f32 - 2.0) * sin;
                (glow + 0.55 * along).clamp(0.0, 1.0)
            } else {
                glow
            };
            let color = match mark {
                0 => return None,
                1 => rgb(228, 246, 255, 0.14 + 0.10 * glow),
                2 => rgb(228, 246, 255, 0.34 + 0.22 * glow),
                3 => rgb(239, 252, 255, 0.72 + 0.22 * glow),
                _ => rgb(250, 245, 235, 0.85 + 0.15 * glow),
            };
            Some(
                el().absolute(inset + col as f32 * pitch, inset + row as f32 * pitch)
                    .size(pixel, pixel)
                    .fill(color),
            )
        })
    });

    let radius = size / 2.0;
    // Soft outer halo keeps the orb legible on white, black, and busy backdrops without a
    // hard dark disc.
    let body = el()
        .absolute(rect.x as f32, rect.y as f32)
        .size(size, size)
        .radius(radius)
        .fill(base_fill)
        .radial_gradient(reflection, size * 0.82, body_stops)
        .border(
            1.0,
            if high_contrast {
                rgb(255, 255, 255, 1.0)
            } else {
                rgb(228, 246, 255, 0.72)
            },
        )
        .box_shadow(Shadow {
            x: 0.0,
            y: -2.0,
            blur: 3.0,
            spread: 0.0,
            color: rgb(8, 25, 86, 0.44),
            inset: true,
        });
    let body = if high_contrast {
        body.child(
            el().absolute(1.0, 1.0)
                .size(size - 2.0, size - 2.0)
                .radius(radius - 1.0)
                .border(1.0, rgb(0, 0, 0, 1.0)),
        )
    } else {
        body.box_shadow(Shadow {
            x: 0.0,
            y: 0.0,
            blur: 3.1 + 0.6 * pulse,
            spread: 0.0,
            color: halo_color,
            inset: false,
        })
        .box_shadow(Shadow {
            x: 0.0,
            y: 0.0,
            blur: 3.4,
            spread: 0.0,
            color: rgb(255, 255, 255, 0.28 + 0.06 * pulse),
            inset: false,
        })
        .box_shadow(Shadow {
            x: 0.0,
            y: 1.0,
            blur: 3.5,
            spread: 0.0,
            color: rgb(8, 23, 54, 0.20),
            inset: false,
        })
    };
    body.child(
        el().size(size, size)
            .clip_rounded(radius)
            .child(el().size(size, size).radial_gradient(
                [0.58, 1.0],
                [size * 0.66, size * 0.38],
                bounce_stops,
            ))
            .children(pixels)
            .child(el().size(size, size).radial_gradient(
                [0.37, 0.21],
                [size * 0.46, size * 0.30],
                [
                    (0.0, rgb(255, 255, 255, 0.92)),
                    (0.24, rgb(255, 255, 255, 0.50)),
                    (0.83, rgb(255, 255, 255, 0.0)),
                ],
            )),
    )
}

/// The orb a standalone or streaming frame draws: its slot and state.
/// Pop-up modes that embed a steady orb (Applied, Rewritten, Review, settled Rewrite)
/// draw `OrbKind::Steady` directly in their views; Always-on (`Found`) never shows an orb.
fn orb_frame(mode: &Mode, layout: &Layout) -> Option<(ScreenRect, OrbKind)> {
    let slot = layout.orb?;
    match mode {
        Mode::Busy => Some((slot, OrbKind::Busy)),
        Mode::Rewrite(_, true) => Some((slot, OrbKind::Streaming)),
        _ => None,
    }
}

/// The orb's glow in `[0, 1]`. Busy breathes slowly and Streaming shimmers a touch quicker
/// so it reads as active. Steady and reduced motion hold every state at one steady glow.
fn orb_glow(kind: OrbKind, elapsed: f32, reduced_motion: bool) -> f32 {
    if reduced_motion || matches!(kind, OrbKind::Steady) {
        return STEADY_GLOW;
    }
    let wave = |period: f32| 0.7 + 0.25 * (elapsed / period * std::f32::consts::TAU).sin();
    match kind {
        OrbKind::Busy => wave(2.2),
        OrbKind::Streaming => wave(1.1),
        OrbKind::Steady => STEADY_GLOW,
    }
}

fn warm() -> Color {
    rgb(240, 184, 96, 1.0)
}

pub(crate) fn green() -> Color {
    rgb(107, 213, 134, 1.0)
}

pub(crate) fn blue() -> Color {
    rgb(179, 199, 230, 1.0)
}

pub(crate) fn primary_ink(high_contrast: bool) -> Color {
    if high_contrast {
        rgb(255, 255, 255, 1.0)
    } else {
        rgb(250, 245, 235, 1.0)
    }
}

pub(crate) fn muted_ink(high_contrast: bool) -> Color {
    if high_contrast {
        rgb(235, 240, 248, 1.0)
    } else {
        rgb(205, 212, 224, 1.0)
    }
}

/// An sRGB colour, as the design values are written. Rune colours are linear light, so each
/// channel is decoded; the raw value would draw too light.
pub(crate) fn rgb(r: u8, g: u8, b: u8, a: f32) -> Color {
    let channel = |value: u8| srgb_decode(f32::from(value) / 255.0);
    Color {
        r: channel(r),
        g: channel(g),
        b: channel(b),
        a,
    }
}

#[cfg(test)]
mod tests {
    use rune::color::srgb_encode;

    use super::*;
    use gram_core::CardSlot;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// What the screen shows for a Rune colour, as 0-255 sRGB channels.
    fn shown(color: rune::Color) -> [u8; 3] {
        [color.r, color.g, color.b].map(|channel| (srgb_encode(channel) * 255.0).round() as u8)
    }

    // The test runtime supplies the system preference, independent of the host desktop.
    fn fixture_view(visual: &Visual, cx: &mut Cx<Visual>) -> El {
        view_with_motion(visual, cx, cx.system_reduced_motion())
    }

    #[test]
    fn surface_colours_show_as_the_design_values() {
        // Rune colours are linear light, so the sRGB values of the design must be decoded.
        assert_eq!(shown(rgb(17, 17, 20, 1.0)), [17, 17, 20], "capsule");
        assert_eq!(
            shown(rgb(107, 213, 134, 1.0)),
            [107, 213, 134],
            "status light"
        );
        assert_eq!(shown(rgb(250, 245, 235, 1.0)), [250, 245, 235], "label");
        assert_eq!(
            shown(rgb(179, 199, 230, 1.0)),
            [179, 199, 230],
            "blue accent"
        );
    }

    #[test]
    fn the_orb_breathes_within_bounds_and_holds_still_with_reduced_motion() {
        // Every state stays within a calm, bounded glow range.
        for kind in [OrbKind::Busy, OrbKind::Streaming, OrbKind::Steady] {
            for t in [0.0, 0.4, 1.1, 2.5] {
                let glow = orb_glow(kind, t, false);
                assert!((0.0..=1.0).contains(&glow), "{kind:?} at {t}: {glow}");
                assert_eq!(orb_glow(kind, t, true), STEADY_GLOW, "{kind:?} at {t}");
            }
        }
        // Streaming shimmers quicker than Busy, so the two read as different states.
        assert_ne!(
            orb_glow(OrbKind::Busy, 0.3, false),
            orb_glow(OrbKind::Streaming, 0.3, false)
        );
    }

    #[test]
    fn reduced_motion_clears_a_closing_capsule_or_card_without_a_fade() {
        let applied = || {
            Mode::Applied(Box::new(Flash {
                preview: None,
                checked: None,
                label: "1 fixed".into(),
                card: None,
                rows: Vec::new(),
                more: 0,
            }))
        };
        let capsule = || Mode::Capsule {
            label: "Rewritten".into(),
            tone: Tone::Notice,
            has_orb: true,
        };
        let found = || Mode::Found("1 to fix".into());
        for mode in [applied(), capsule(), found()] {
            let mut visual = Visual {
                mode,
                reduced_motion: true,
                started: Some(Instant::now()),
                ..Visual::default()
            };
            assert_eq!(visual.leave(), Some(KEEP_WARM));
            assert!(matches!(visual.mode, Mode::Blank));
        }

        let mut moving = Visual {
            mode: applied(),
            layout: Some(Layout {
                capsule: rect(0.0, 0.0, 96.0, 22.0),
                orb: Some(rect(76.0, 1.0, 20.0, 20.0)),
                card: None,
                above: false,
            }),
            ..Visual::default()
        };
        assert_eq!(moving.leave(), Some(FRAME));
        let Mode::Closing(ref closing) = moving.mode else {
            panic!("expected closing transition");
        };
        assert!(closing.duration(moving.layout.as_ref()) < 0.25);
        const { assert!(ENTRANCE < 0.25) };
    }

    #[test]
    fn a_changed_undo_cue_does_not_open_the_capsule_again() {
        let shown_at = Instant::now();
        let capsule = |label: &str| Mode::Capsule {
            label: label.into(),
            tone: Tone::Notice,
            has_orb: true,
        };
        let mut visual = Visual::default();
        assert!(visual.show(Some(shown_at), capsule("Rewritten")));
        visual.elapsed = ENTRANCE;

        assert!(!visual.show(Some(shown_at), capsule("Rewritten · Ctrl+Z undo")));

        assert_eq!(visual.elapsed, ENTRANCE);
        assert!(matches!(&visual.mode, Mode::Capsule { label, .. } if label.ends_with("undo")));
        // The next outcome, and a notice after it, open as new capsules.
        assert!(visual.show(
            Some(shown_at + Duration::from_secs(1)),
            capsule("Rewritten")
        ));
        assert!(visual.show(
            None,
            Mode::Capsule {
                label: "Undo skipped. Text changed.".into(),
                tone: Tone::Plain,
                has_orb: false,
            }
        ));
    }

    #[test]
    fn entrances_are_full_size_with_reduced_motion() {
        let calm = Visual {
            reduced_motion: true,
            ..Visual::default()
        };
        assert_eq!(calm.entrance(0.0), 1.0);
        assert!(Visual::default().entrance(0.0) < 1.0);
    }

    #[test]
    fn a_spelling_suggestion_has_no_input_region_or_lingering_animation() {
        let mut visual = Visual::default();
        visual.show(None, Mode::Spelling("teh".into(), "the".into()));
        assert_eq!(overlay_input_for(&visual.mode), OverlayInput::None);
        assert_eq!(visual.pace(), Pace::Rest);
        assert_eq!(visual.leave(), Some(KEEP_WARM));
        assert!(matches!(visual.mode, Mode::Blank));
    }

    #[test]
    fn orb_motion_continues_after_entrance_only_with_a_visible_orb() {
        let mut visual = Visual {
            mode: Mode::Review(Box::new(review_face_with_keys(
                gram_core::ReviewKeys::captured(),
            ))),
            elapsed: ENTRANCE,
            started: Some(Instant::now() - Duration::from_secs(1)),
            layout: Some(Layout {
                capsule: rect(0.0, 0.0, 96.0, 22.0),
                orb: Some(rect(330.0, 0.0, 20.0, 20.0)),
                card: Some(rect(0.0, 0.0, 340.0, REVIEW_CARD_HEIGHT)),
                above: false,
            }),
            ..Visual::default()
        };
        assert_eq!(visual.pace(), Pace::Ambient);
        assert!(animate(&mut visual, 0.0, &mut Tx::default()));
        assert!(visual.elapsed >= 1.0);
        visual.layout.as_mut().unwrap().orb = None;
        assert!(!animate(&mut visual, 0.0, &mut Tx::default()));
    }

    #[test]
    fn orb_motion_system_preference_stops_overlay_wakes() {
        let mut rt = rune::Runtime::new(
            Visual {
                mode: Mode::Busy,
                started: Some(Instant::now()),
                ..Visual::default()
            },
            fixture_view,
            (28.0, 28.0),
            rune::Env::new(false, 1.0),
        );
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        assert_eq!(rt.state.finish_motion_frame(), None);
        assert!(!rt.update_if(|v, tx| animate(v, 0.0, tx)));
        assert_eq!(rt.wake_deadline(), None);
        rt.set_system_reduced_motion(false);
        rt.frame(0.0);
        assert_eq!(rt.state.finish_motion_frame(), Some(FRAME));
    }

    #[test]
    fn orb_motion_resumes_without_hiding_a_review_after_reduced_motion() {
        for after_idle in [false, true] {
            let face = review_face_with_keys(gram_core::ReviewKeys::captured());
            let frame = face.frame;
            let mut rt = rune::Runtime::new(
                Visual {
                    layout: Some(Layout {
                        capsule: rect(0.0, 0.0, 96.0, 22.0),
                        orb: Some(rect(330.0, 0.0, 20.0, 20.0)),
                        card: Some(rect(0.0, 0.0, 340.0, REVIEW_CARD_HEIGHT)),
                        above: false,
                    }),
                    on_drawn: Some(Box::new(|_| {})),
                    ..Visual::default()
                },
                fixture_view,
                (360.0, 150.0),
                rune::Env::new(false, 1.0),
            );
            if !after_idle {
                rt.state.show(None, Mode::Review(Box::new(face.clone())));
            }
            rt.set_system_reduced_motion(true);
            rt.frame(0.0);
            assert_eq!(rt.state.finish_motion_frame(), None);
            assert_eq!(rt.state.pace(), Pace::Rest);
            rt.set_system_reduced_motion(false);
            if after_idle {
                rt.update(|visual, _| {
                    visual.show(None, Mode::Review(Box::new(face)));
                });
            }
            rt.frame(0.0);
            assert_eq!(rt.state.entrance_opacity(rt.state.elapsed), 1.0);
            assert_eq!(rt.state.finish_motion_frame(), Some(REST_FRAME));
            assert_eq!(rt.state.finish_motion_frame(), None);
            assert_eq!(rt.state.unreported(), Some(frame));
            assert_eq!(rt.state.entrance_opacity(rt.state.elapsed), 1.0);
            assert_eq!(rt.state.pace(), Pace::Ambient);
            assert!(rt.update_if(|v, tx| animate(v, 0.0, tx)));
            assert_eq!(rt.state.entrance_opacity(rt.state.elapsed), 1.0);
        }
    }

    #[test]
    fn reduced_motion_skips_frames_that_only_animate_effects() {
        let calm = |mode| Visual {
            mode,
            reduced_motion: true,
            ..Visual::default()
        };
        for mode in [
            Mode::Busy,
            Mode::Found("1 to fix".into()),
            Mode::Capsule {
                label: "Rewritten".into(),
                tone: Tone::Notice,
                has_orb: true,
            },
        ] {
            assert_eq!(calm(mode).pace(), Pace::Rest);
        }
        let moving = Visual {
            mode: Mode::Busy,
            ..Visual::default()
        };
        assert_eq!(moving.pace(), Pace::Animate);
    }

    #[test]
    fn rewrite_uses_pointer_regions_with_or_without_pre_edit_keys() {
        let mut card = RewriteCard {
            frame: SurfaceFrame::new(),
            kind: gram_core::CardKind::Preview,
            rect: rect(0.0, 0.0, 188.0, 94.0),
            text: "Shorter".into(),
            page: 1,
            pages: 1,
            tone: gram_core::Tone::Concise,
            capped: false,
            catches_keys: true,
        };
        assert_eq!(
            overlay_input_for(&Mode::Rewrite(Box::new(card.clone()), false)),
            OverlayInput::Regions
        );
        card.catches_keys = false;
        assert_eq!(
            overlay_input_for(&Mode::Rewrite(Box::new(card), false)),
            OverlayInput::Regions
        );
    }

    #[test]
    fn rewrite_tones_and_buttons_keep_their_hit_regions_with_or_without_hints() {
        use gram_core::Tone;
        use rune::{Env, Runtime};

        for catches_keys in [true, false] {
            for (key, action) in [
                ("Concise", RewriteAction::SelectTone(Tone::Concise)),
                ("Friendly", RewriteAction::SelectTone(Tone::Friendly)),
                ("Formal", RewriteAction::SelectTone(Tone::Formal)),
                ("rewrite-primary", RewriteAction::Accept),
                ("rewrite-dismiss", RewriteAction::Dismiss),
            ] {
                let frame = SurfaceFrame::new();
                let rect = rect(0.0, 0.0, 188.0, 94.0);
                let card = RewriteCard {
                    frame,
                    kind: gram_core::CardKind::Preview,
                    rect,
                    text: "Shorter".into(),
                    page: 1,
                    pages: 1,
                    tone: if key == "Concise" {
                        Tone::Formal
                    } else {
                        Tone::Concise
                    },
                    capped: false,
                    catches_keys,
                };
                let sent = Arc::new(Mutex::new(Vec::new()));
                let tx = sent.clone();
                let visual = Visual {
                    layout: Some(Layout {
                        capsule: rect,
                        orb: None,
                        card: Some(rect),
                        above: false,
                    }),
                    mode: Mode::Rewrite(Box::new(card), false),
                    on_rewrite_action: Some(Box::new(move |frame, action| {
                        tx.lock().unwrap().push((frame, action));
                    })),
                    last_drawn: Some(frame),
                    reduced_motion: true,
                    ..Visual::default()
                };
                let mut rt = Runtime::new(visual, fixture_view, (188.0, 94.0), Env::new(true, 1.0));
                rt.frame(0.0);
                let tree = rt.accessibility_json().to_string();
                for hint in ["Tab", platform::ENTER_KEY_HINT, "Esc"] {
                    assert_eq!(tree.contains(hint), catches_keys, "{hint}: {tree}");
                }
                assert_eq!(rt.hit_regions().len(), 5);
                if key == "rewrite-primary" {
                    // The current tone still takes the click, but leaves Accept usable.
                    let (x, y) = rt.find("Concise").unwrap();
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                    rt.frame(0.60);
                    assert!(sent.lock().unwrap().is_empty());
                }
                let (x, y) = rt.find(key).unwrap();
                assert!(
                    rt.hit_regions()
                        .iter()
                        .any(|r| r[0] <= x && x <= r[2] && r[1] <= y && y <= r[3])
                );
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(1.0 / 60.0);
                assert_eq!(*sent.lock().unwrap(), [(frame, action)]);
            }
        }
    }

    #[test]
    fn rewrite_buttons_answer_only_the_drawn_card() {
        use rune::{Env, Runtime};

        let rect = rect(12.0, 0.0, 188.0, 94.0);
        let first = RewriteCard {
            frame: SurfaceFrame::new(),
            kind: gram_core::CardKind::Preview,
            rect,
            text: "First page".into(),
            page: 1,
            pages: 2,
            tone: gram_core::Tone::Concise,
            capped: true,
            catches_keys: false,
        };
        let last = RewriteCard {
            frame: SurfaceFrame::new(),
            page: 2,
            text: "Last page".into(),
            ..first.clone()
        };
        let sent = Arc::new(Mutex::new(Vec::new()));
        let tx = Arc::clone(&sent);
        let visual = Visual {
            layout: Some(Layout {
                capsule: rect,
                orb: None,
                card: Some(rect),
                above: false,
            }),
            mode: Mode::Rewrite(Box::new(first.clone()), false),
            on_rewrite_action: Some(Box::new(move |frame, action| {
                tx.lock().unwrap().push((frame, action));
            })),
            reduced_motion: true,
            ..Visual::default()
        };
        let mut rt = Runtime::new(visual, fixture_view, (212.0, 112.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let regions = rt.hit_regions();
        assert_eq!(regions.len(), 5);
        assert!(regions.iter().all(|r| r[0] >= 12.0
            && r[2] <= 200.0
            && ((r[1] >= 8.0 && r[3] <= 30.0) || (r[1] >= 69.0 && r[3] <= 94.0))));

        let (x, y) = rt.find("rewrite-primary").unwrap();
        let click = |rt: &mut Runtime<Visual>| {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        click(&mut rt);
        assert!(sent.lock().unwrap().is_empty(), "the page was not reported");

        rt.frame(0.60);
        rt.state.last_drawn = Some(first.frame);
        click(&mut rt);
        assert_eq!(
            *sent.lock().unwrap(),
            [(first.frame, RewriteAction::NextPage)]
        );

        rt.update(|visual, _| {
            visual.show(None, Mode::Rewrite(Box::new(last.clone()), false));
            visual.last_drawn = Some(last.frame);
        });
        rt.frame(0.10);
        click(&mut rt);
        assert_eq!(
            sent.lock().unwrap().len(),
            1,
            "double-click accepted the next page"
        );

        rt.frame(0.60);
        click(&mut rt);
        assert_eq!(
            *sent.lock().unwrap(),
            [
                (first.frame, RewriteAction::NextPage),
                (last.frame, RewriteAction::Accept)
            ]
        );

        let offer = SurfaceFrame::new();
        let progress = SurfaceFrame::new();
        for (frame, kind, button, action, regions) in [
            (
                offer,
                gram_core::CardKind::Offer(gram_core::DownloadOffer {
                    name: "Test model".into(),
                    bytes: 42_000_000,
                }),
                "rewrite-primary",
                RewriteAction::Download,
                2,
            ),
            (
                progress,
                gram_core::CardKind::Downloading(gram_core::DownloadProgress { done: 1, total: 2 }),
                "rewrite-dismiss",
                RewriteAction::Dismiss,
                1,
            ),
        ] {
            rt.update(|visual, _| {
                visual.show(
                    None,
                    Mode::Rewrite(
                        Box::new(RewriteCard {
                            kind,
                            frame,
                            ..last.clone()
                        }),
                        false,
                    ),
                );
                visual.last_drawn = Some(frame);
            });
            rt.frame(0.60);
            assert_eq!(rt.hit_regions().len(), regions);
            let (x, y) = rt.find(button).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            assert_eq!(sent.lock().unwrap().last(), Some(&(frame, action)));
        }

        rt.update(|visual, _| {
            visual.reduced_motion = false;
            visual.leave();
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.hit_regions().is_empty());
    }

    #[test]
    fn the_orb_frame_state_machine_maps_modes_to_orb_states() {
        use gram_core::{CardKind, RewriteCard};

        let slot = rect(10.0, 10.0, 20.0, 20.0);
        let capsule = rect(0.0, 0.0, 96.0, 22.0);
        let with_orb = Layout {
            capsule,
            orb: Some(slot),
            card: None,
            above: false,
        };
        let no_orb = Layout {
            capsule,
            orb: None,
            card: None,
            above: false,
        };
        let flash = Flash {
            preview: None,
            checked: None,
            label: String::new(),
            card: None,
            rows: Vec::new(),
            more: 0,
        };
        let card = RewriteCard {
            frame: SurfaceFrame::new(),
            kind: CardKind::Preview,
            rect: capsule,
            text: String::new(),
            page: 1,
            pages: 1,
            tone: gram_core::Tone::Concise,
            capped: false,
            catches_keys: true,
        };

        // Busy and streaming draw the animated orb; Found draws no orb at all.
        assert_eq!(
            orb_frame(&Mode::Busy, &with_orb),
            Some((slot, OrbKind::Busy))
        );
        assert_eq!(
            orb_frame(&Mode::Rewrite(Box::new(card.clone()), true), &with_orb),
            Some((slot, OrbKind::Streaming))
        );
        assert_eq!(orb_frame(&Mode::Found(String::new()), &with_orb), None);
        assert_eq!(
            orb_frame(&Mode::Applied(Box::new(flash.clone())), &with_orb),
            None
        );
        assert_eq!(
            orb_frame(
                &Mode::Capsule {
                    label: "Rewritten".into(),
                    tone: Tone::Notice,
                    has_orb: true,
                },
                &with_orb
            ),
            None
        );
        // A field too narrow for the orb has no slot, so Busy draws nothing either.
        assert_eq!(orb_frame(&Mode::Busy, &no_orb), None);
    }

    #[test]
    fn the_rewritten_capsule_is_as_wide_as_its_undo_label() {
        let area = rect(0.0, 0.0, 1000.0, 600.0);
        let orb = rect(876.0, 301.0, 20.0, 20.0);
        let placement = SurfacePlacement {
            work_area: area,
            inline_applied: false,
            orb: Some(orb),
            capsule: rect(800.0, 300.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 896.0,
                left: 0.0,
                above: false,
                from_y: 322.0,
                limit_y: 600.0,
            },
        };
        let state = SurfaceState::Rewritten {
            shown_at: std::time::Instant::now(),
            placement,
            undo_key: Some("Ctrl+Z".into()),
        };

        let drawn = outcome_placement(&state).unwrap();

        assert!(drawn.capsule.width >= capsule_width("Rewritten · Ctrl+Z undo", true) - 0.01);
        assert_eq!(
            drawn.capsule.right(),
            placement.capsule.right() - gram_core::ORB_RESERVE
        );
        let expected_orb = ScreenRect {
            x: drawn.capsule.right() - orb.width / 2.0,
            y: drawn.capsule.y + (drawn.capsule.height - orb.height) / 2.0,
            ..orb
        };
        assert_eq!(drawn.orb, Some(expected_orb));
        assert!(expected_orb.right() + ORB_HALO <= placement.capsule.right());
    }

    #[test]
    fn a_capsule_at_the_work_area_edge_keeps_its_full_width() {
        // A field at the work area's left edge has no room to widen leftward; the
        // full label (the undo cue) must still fit instead of being cut.
        let area = rect(0.0, 0.0, 600.0, 400.0);
        let placement = SurfacePlacement {
            work_area: area,
            inline_applied: false,
            orb: None,
            capsule: rect(0.0, 100.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 108.0,
                left: 0.0,
                above: false,
                from_y: 122.0,
                limit_y: 400.0,
            },
        };
        let label = "2 fixed · Ctrl+Z undo";
        let wide = placement.with_capsule_width(label_width(label));
        assert!(
            wide.capsule.width >= label_width(label) - 0.01,
            "label is not cut"
        );
        assert!(
            wide.capsule.width > 96.0,
            "the capsule widens past the default"
        );
        assert!(
            wide.capsule.x >= area.x,
            "the capsule stays inside the work area"
        );
    }

    #[test]
    fn switching_a_resting_hint_to_graphite_pulses_once_without_reopening() {
        let visual = Visual {
            mode: Mode::Found("2 to fix".into()),
            started: Some(Instant::now() - Duration::from_secs(30)),
            elapsed: ENTRANCE,
            ..Visual::default()
        };
        assert_eq!(visual.pace(), Pace::Rest);
        let mut rt = rune::Runtime::new(
            visual,
            fixture_view,
            (150.0, 40.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt.update(|visual, tx| assert!(visual.set_theme(SurfaceTheme::Graphite, tx)));
        rt.frame(0.0);
        assert_eq!(rt.wake_deadline(), Some(FRAME.as_secs_f64()));
        let visual = &mut rt.state;
        let start = visual.started;
        assert!(animate(visual, 0.0, &mut Tx::default()));
        assert_eq!(visual.entrance(visual.elapsed), 1.0);
        assert_eq!(visual.pace(), Pace::Animate);
        assert!(!visual.set_theme(SurfaceTheme::Graphite, &mut Tx::default()));
        assert!(!visual.show(None, Mode::Found("3 to fix".into())));
        assert_eq!(visual.started, start);
        visual.elapsed = ENTRANCE + finish::HINT_DURATION;
        assert_eq!(visual.pace(), Pace::Rest);
    }

    #[test]
    fn always_on_hint_shows_at_once_and_fades_without_an_orb() {
        let mut visual = Visual {
            layout: Some(Layout {
                capsule: rect(0.0, 0.0, 100.0, 22.0),
                orb: None,
                card: None,
                above: false,
            }),
            mode: Mode::Found("2 to fix · Super+.".into()),
            started: Some(Instant::now()),
            ..Visual::default()
        };
        assert_eq!(visual.pace(), Pace::Animate);
        visual.elapsed = ENTRANCE;
        assert_eq!(visual.pace(), Pace::Rest);
        assert_eq!(visual.leave(), Some(FRAME));
        assert!(matches!(
            visual.mode,
            Mode::Closing(Closing::Capsule { has_orb: false, .. })
        ));
    }

    #[test]
    fn the_apply_capsule_is_as_wide_as_its_longest_label() {
        let area = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1000.0,
            height: 600.0,
        };
        let capsule = ScreenRect {
            x: 800.0,
            y: 300.0,
            width: 96.0,
            height: 22.0,
        };
        let placement = SurfacePlacement {
            work_area: area,
            inline_applied: false,
            orb: None,
            capsule,
            card_slot: gram_core::CardSlot {
                right: 896.0,
                left: 0.0,
                above: false,
                from_y: 322.0,
                limit_y: 600.0,
            },
        };
        let label = "1 fixed · 1 skipped";
        let wide = placement.with_capsule_width(label_width(label));
        assert!(wide.capsule.width > label_width(label) - 0.01);
        assert!(wide.capsule.width > 96.0);
        assert_eq!(wide.capsule.right(), capsule.right(), "grows to the left");
    }

    #[test]
    fn an_update_notice_without_a_window_is_placed_on_the_primary_display() {
        let display = Display {
            id: None,
            name: None,
            position: (100, 40),
            size: (1600, 900),
            scale: 1.0,
            primary: true,
        };
        let label = "gram was updated. Press Super+. to finish";
        let placed = notice_placement(None, label, &[display]);
        assert_eq!(placed.work_area.x, 100.0);
        assert_eq!(placed.work_area.y, 40.0);
        assert_eq!(placed.work_area.width, 1600.0);
        assert!(placed.capsule.y >= placed.work_area.y);
        assert!(placed.capsule.bottom() <= placed.work_area.bottom());
        assert!(placed.capsule.right() <= placed.work_area.right());
        assert!(placed.capsule.width > 96.0);
    }

    #[test]
    fn the_display_is_the_one_the_work_area_starts_inside() {
        // Two displays side by side, the second under a 26 px bar.
        let origins = [[0.0, 0.0], [1536.0, 0.0]];
        assert_eq!(
            display_at(&origins, rect(0.0, 26.0, 1536.0, 838.0)),
            Some(0)
        );
        assert_eq!(
            display_at(&origins, rect(1536.0, 26.0, 1280.0, 694.0)),
            Some(1)
        );
    }

    #[test]
    fn stacked_displays_do_not_steal_each_others_surfaces() {
        let origins = [[0.0, 0.0], [0.0, 864.0]];
        assert_eq!(
            display_at(&origins, rect(0.0, 890.0, 1536.0, 838.0)),
            Some(1)
        );
        assert_eq!(
            display_at(&origins, rect(0.0, 26.0, 1536.0, 838.0)),
            Some(0)
        );
    }

    #[test]
    fn a_work_area_above_every_display_has_no_match() {
        assert_eq!(
            display_at(&[[0.0, 100.0]], rect(0.0, 0.0, 10.0, 10.0)),
            None
        );
        assert_eq!(display_at(&[], rect(0.0, 0.0, 10.0, 10.0)), None);
    }

    #[test]
    fn the_canvas_covers_fractional_placements_on_whole_pixels() {
        let placement = SurfacePlacement {
            work_area: rect(1536.0, 26.0, 1706.0, 934.0),
            inline_applied: false,
            orb: Some(rect(1707.5, 141.25, 20.0, 20.0)),
            capsule: rect(1648.0, 142.25, 96.0, 22.0),
            card_slot: CardSlot {
                right: 1744.0,
                left: 1536.0,
                above: true,
                from_y: 142.25,
                limit_y: 26.0,
            },
        };
        let (
            OverlayPlacement::Rect {
                x,
                y,
                width,
                height,
            },
            layout,
        ) = Layout::from_placement(placement, None, None)
        else {
            panic!("expected a rectangle");
        };
        // Offsets from the work area's corner, rounded out to whole pixels.
        assert_eq!((x, y, width, height), (112.0, 115.0, 96.0, 24.0));
        assert_eq!(layout.capsule, rect(0.0, 1.25, 96.0, 22.0));
        assert_eq!(layout.orb, Some(rect(59.5, 0.25, 20.0, 20.0)));
    }

    #[test]
    fn rewrite_without_orb_keeps_capsule_outside_tone_row() {
        for above in [false, true] {
            let placement = SurfacePlacement {
                work_area: rect(0.0, 0.0, 900.0, 600.0),
                inline_applied: false,
                orb: None,
                capsule: rect(100.0, if above { 300.0 } else { 100.0 }, 96.0, 22.0),
                card_slot: CardSlot {
                    right: 200.0,
                    left: 0.0,
                    above,
                    from_y: if above { 300.0 } else { 122.0 },
                    limit_y: if above { 0.0 } else { 600.0 },
                },
            };
            let raw = placement.rewrite_rect().unwrap();
            let card = rewrite_card_rect(placement, raw);
            assert_eq!(card, raw);
            assert!(card.bottom() <= placement.capsule.y || card.y >= placement.capsule.bottom());
        }
    }

    #[test]
    fn resting_glow_is_constant_and_review_card_anchors_to_corner_orb() {
        assert_eq!(orb_glow(OrbKind::Steady, 0.2, false), STEADY_GLOW);
        let below = SurfacePlacement {
            work_area: rect(0.0, 0.0, 900.0, 600.0),
            inline_applied: false,
            orb: Some(rect(428.0, 95.0, 20.0, 20.0)),
            capsule: rect(352.0, 94.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: false,
                from_y: 116.0,
                limit_y: 600.0,
            },
        };
        let card_below = review_card_rect(below, rect(80.0, 120.0, 380.0, 96.0));
        assert_eq!(card_below.y, below.capsule.y);
        let orb_rect = below.orb.unwrap();
        assert!(orb_rect.y >= card_below.y && orb_rect.bottom() <= card_below.bottom());

        let above = SurfacePlacement {
            work_area: rect(0.0, 0.0, 900.0, 600.0),
            inline_applied: false,
            orb: Some(rect(428.0, 295.0, 20.0, 20.0)),
            capsule: rect(352.0, 294.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: true,
                from_y: 294.0,
                limit_y: 0.0,
            },
        };
        let card_above = review_card_rect(above, rect(80.0, 194.0, 380.0, 96.0));
        assert_eq!(card_above.bottom(), above.capsule.bottom());
    }

    #[test]
    fn leaving_when_nothing_shows_changes_nothing() {
        let mut visual = Visual::default();
        assert_eq!(visual.leave(), None);
    }

    #[test]
    fn setup_shortcut_result_has_no_overlay_placement() {
        let placement = SurfacePlacement::for_work_area(rect(0.0, 0.0, 900.0, 600.0)).unwrap();
        for inline_applied in [false, true] {
            let state = SurfaceState::Applied {
                changes: vec![gram_core::AppliedCorrection {
                    before: "teh".into(),
                    after: "the".into(),
                }],
                skipped: 0,
                shown_at: Instant::now(),
                placement: Some(SurfacePlacement {
                    inline_applied,
                    ..placement
                }),
                card: None,
                partial: false,
                interrupted: false,
                undo_key: Some("Ctrl+Z".into()),
            };
            assert_eq!(outcome_placement(&state).is_none(), inline_applied);
            assert_eq!(state.label().as_deref(), Some("1 fixed"));
        }
    }

    #[test]
    fn caret_and_left_clamped_placements_keep_orb_at_end_or_corner() {
        let usable = rect(0.0, 26.0, 900.0, 600.0);
        // Caret near the right/middle (x=300) in a tall editor: Applied capsule widens leftward,
        // and the orb must move to the capsule's trailing end instead of staying centered at x=300.
        let caret_mid = SurfacePlacement::for_field(gram_core::platform::FieldGeometry {
            bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            visible_bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            caret: Some(rect(300.0, 200.0, 2.0, 18.0)),
            window: usable,
            work_area: usable,
        })
        .unwrap();
        let applied_mid = outcome_placement(&SurfaceState::Applied {
            changes: vec![gram_core::AppliedCorrection {
                before: "teh".into(),
                after: "the".into(),
            }],
            skipped: 0,
            shown_at: Instant::now(),
            placement: Some(caret_mid),
            card: None,
            partial: false,
            interrupted: false,
            undo_key: Some("Ctrl+Z".into()),
        })
        .unwrap();
        let mid_orb = applied_mid.orb.unwrap();
        assert_eq!(mid_orb.x + mid_orb.width / 2.0, applied_mid.capsule.right());
        assert!(mid_orb.right() + ORB_HALO <= caret_mid.capsule.right());
        assert!(mid_orb.y - ORB_HALO > 218.0);

        // Caret near the left edge (x=60): Review's card widens right to field.x + 380, shifts
        // left by ORB_RESERVE, and puts the orb centre on the card's right edge, clear of "1/3".
        let caret_left = SurfacePlacement::for_field(gram_core::platform::FieldGeometry {
            bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            visible_bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            caret: Some(rect(60.0, 200.0, 2.0, 18.0)),
            window: usable,
            work_area: usable,
        })
        .unwrap();
        let review_rect_below = review_card_rect(caret_left, caret_left.review_rect().unwrap());
        let rev_below = card_orb_placement(caret_left, review_rect_below);
        let orb_below = rev_below.orb.unwrap();
        assert_eq!(
            orb_below.x + orb_below.width / 2.0,
            review_rect_below.right()
        );
        assert_eq!(orb_below.y, review_rect_below.y + 4.0);
        assert!(orb_below.x > review_rect_below.x + 140.0);

        // Above-the-field Review puts the orb centre on the bottom-right edge, clear of the field.
        let caret_low = SurfacePlacement::for_field(gram_core::platform::FieldGeometry {
            bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            visible_bounds: Some(rect(20.0, 40.0, 860.0, 500.0)),
            caret: Some(rect(60.0, 510.0, 2.0, 18.0)),
            window: usable,
            work_area: usable,
        })
        .unwrap();
        assert!(caret_low.card_slot.above);
        let review_rect_above = review_card_rect(caret_low, caret_low.review_rect().unwrap());
        let rev_above = card_orb_placement(caret_low, review_rect_above);
        let orb_above = rev_above.orb.unwrap();
        assert_eq!(
            orb_above.x + orb_above.width / 2.0,
            review_rect_above.right()
        );
        assert_eq!(orb_above.bottom(), review_rect_above.bottom() - 4.0);

        // Left-clamped Applied capsule: capsule clamps at work_area.x and grows right; orb centre
        // sits on capsule.right() with halo inside work_area.
        let left_edge = SurfacePlacement {
            work_area: rect(0.0, 0.0, 600.0, 400.0),
            inline_applied: false,
            orb: Some(rect(76.0, 101.0, 20.0, 20.0)),
            capsule: rect(0.0, 100.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 108.0,
                left: 0.0,
                above: false,
                from_y: 122.0,
                limit_y: 400.0,
            },
        };
        let wide_left =
            left_edge.with_orb_capsule_width(capsule_width("2 fixed · Ctrl+Z undo", true));
        let left_orb = wide_left.orb.unwrap();
        assert_eq!(wide_left.capsule.x, 0.0);
        assert_eq!(left_orb.x + left_orb.width / 2.0, wide_left.capsule.right());
        assert!(left_orb.right() + ORB_HALO <= wide_left.work_area.right());

        // Rewrite card stretches vertically to its capsule so the corner orb touches it with no gap.
        let rw_card = rewrite_card_rect(caret_left, caret_left.rewrite_rect().unwrap());
        assert_eq!(rw_card.y, caret_left.capsule.y);
        let rw_orb = card_orb_placement(caret_left, rw_card).orb.unwrap();
        assert_eq!(rw_orb.x + rw_orb.width / 2.0, rw_card.right());
        assert_eq!(rw_orb.y, rw_card.y + 4.0);
    }

    #[test]
    fn above_field_busy_halo_pads_upward_without_crossing_onto_field() {
        let work = rect(0.0, 0.0, 900.0, 600.0);
        let above = SurfacePlacement {
            work_area: work,
            inline_applied: false,
            orb: Some(rect(428.0, 377.0, 20.0, 20.0)),
            capsule: rect(352.0, 376.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: true,
                from_y: 376.0,
                limit_y: 0.0,
            },
        };
        // Field sits at y=400. Even with Busy halo padding, the bottom stays at 398 (2 px clear).
        let (OverlayPlacement::Rect { y, height, .. }, _) =
            Layout::from_placement_at_with_halo(above, (0.0, 0.0), None, None, Halo::Busy, false)
        else {
            panic!("expected rect");
        };
        assert_eq!(y, 373.0);
        assert_eq!(y + height, 398.0);
    }

    #[test]
    fn shadow_margin_expands_only_the_three_non_field_sides_and_freezes_visible_rects() {
        let work = rect(0.0, 26.0, 1280.0, 800.0);
        let below = SurfacePlacement {
            work_area: work,
            inline_applied: false,
            orb: Some(rect(728.0, 257.0, 20.0, 20.0)),
            capsule: rect(560.0, 256.0, 174.0, 22.0),
            card_slot: CardSlot {
                right: 760.0,
                left: 0.0,
                above: false,
                from_y: 278.0,
                limit_y: 826.0,
            },
        };
        let card = Some(rect(380.0, 282.0, 380.0, 40.0));
        let (
            OverlayPlacement::Rect {
                x: tx,
                y: ty,
                width: tw,
                height: th,
            },
            tight,
        ) = Layout::from_placement_at_with_halo(below, (0.0, 26.0), card, None, Halo::Full, false)
        else {
            panic!("expected rect");
        };
        let (
            OverlayPlacement::Rect {
                x: sx,
                y: sy,
                width: sw,
                height: sh,
            },
            shadowed,
        ) = Layout::from_placement_at_with_halo(below, (0.0, 26.0), card, None, Halo::Full, true)
        else {
            panic!("expected rect");
        };
        assert_eq!(sx, tx - SHADOW_MARGIN_SIDE as f32);
        assert_eq!(
            sy, ty,
            "field-facing top edge must stay at the existing gap"
        );
        assert_eq!(sw, tw + 2.0 * SHADOW_MARGIN_SIDE as f32);
        assert_eq!(sh, th + SHADOW_MARGIN_AWAY as f32);

        // Visible rects keep identical screen coordinates.
        assert_eq!(
            (
                shadowed.capsule.x + f64::from(sx),
                shadowed.capsule.y + f64::from(sy)
            ),
            (
                tight.capsule.x + f64::from(tx),
                tight.capsule.y + f64::from(ty)
            )
        );
        assert_eq!(
            shadowed.card.unwrap().x + f64::from(sx),
            tight.card.unwrap().x + f64::from(tx)
        );
        assert_eq!(
            shadowed.card.unwrap().y + f64::from(sy),
            tight.card.unwrap().y + f64::from(ty)
        );

        // Above the field: shadow expands upward only, leaving bottom edge at the existing gap.
        let above = SurfacePlacement {
            work_area: work,
            inline_applied: false,
            orb: Some(rect(146.0, 467.0, 20.0, 20.0)),
            capsule: rect(16.0, 466.0, 174.0, 22.0),
            card_slot: CardSlot {
                right: 425.0,
                left: 0.0,
                above: true,
                from_y: 466.0,
                limit_y: 26.0,
            },
        };
        let above_card = Some(rect(45.0, 422.0, 380.0, 40.0));
        let (
            OverlayPlacement::Rect {
                y: aty,
                height: ath,
                ..
            },
            _,
        ) = Layout::from_placement_at_with_halo(
            above,
            (0.0, 26.0),
            above_card,
            None,
            Halo::Full,
            false,
        )
        else {
            panic!("expected rect");
        };
        let (
            OverlayPlacement::Rect {
                x: asx,
                y: asy,
                height: ash,
                ..
            },
            _,
        ) = Layout::from_placement_at_with_halo(
            above,
            (0.0, 26.0),
            above_card,
            None,
            Halo::Full,
            true,
        )
        else {
            panic!("expected rect");
        };
        assert_eq!(asx, 16.0 - SHADOW_MARGIN_SIDE as f32);
        assert_eq!(asy, aty - SHADOW_MARGIN_AWAY as f32);
        assert_eq!(
            asy + ash,
            aty + ath,
            "field-facing bottom edge must not grow"
        );
    }

    #[test]
    fn change_rows_use_only_drawn_hit_regions_in_every_theme() {
        use rune::{Env, Runtime};

        for theme in SurfaceTheme::ALL {
            for (high_contrast, reduced_motion) in [(false, false), (true, true)] {
                for checklist in [true, false] {
                    let frame = SurfaceFrame::new();
                    let bounds = rect(0.0, 26.0, 300.0, 64.0);
                    let card = ChangeCard {
                        rect: bounds,
                        rows: 2,
                        more: 0,
                        revert: (!checklist).then_some(frame),
                    };
                    let changes = ["teh", "hte"].map(|before| gram_core::AppliedCorrection {
                        before: before.into(),
                        after: "the".into(),
                    });
                    let flash = if checklist {
                        let mut preview = Flash::preview(frame, "1 to fix".into(), &changes, card);
                        preview.checked = Some(vec![true, false]);
                        preview
                    } else {
                        Flash::new("2 fixed".into(), &changes, Some(card))
                    };
                    let sent = Arc::new(Mutex::new(Vec::new()));
                    let tx = sent.clone();
                    let visual = Visual {
                        theme,
                        high_contrast,
                        reduced_motion,
                        layout: Some(Layout {
                            capsule: rect(0.0, 0.0, 180.0, 22.0),
                            orb: None,
                            card: Some(bounds),
                            above: false,
                        }),
                        mode: Mode::Applied(Box::new(flash)),
                        elapsed: ENTRANCE,
                        on_drawn: Some(Box::new(|_| {})),
                        on_change_row: Some(Box::new(move |frame, row| {
                            tx.lock().unwrap().push((frame, row));
                        })),
                        ..Visual::default()
                    };
                    assert_eq!(overlay_input_for(&visual.mode), OverlayInput::Regions);
                    let mut rt =
                        Runtime::new(visual, fixture_view, (300.0, 90.0), Env::new(true, 1.0));
                    rt.frame(0.0);
                    assert_eq!(rt.hit_regions().len(), 2);
                    let (x, y) = rt.find("change-row-1").unwrap();
                    assert!(y > 58.0 && y < 82.0);
                    assert!(
                        !rt.state
                            .trigger_card_action(frame, CardAction::ChangeRow(1))
                    );
                    rt.state.report(frame);
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                    rt.frame(0.01);
                    assert_eq!(*sent.lock().unwrap(), [(frame, 1)]);
                    assert!(
                        !rt.state
                            .trigger_card_action(frame, CardAction::ChangeRow(0))
                    );
                    rt.update(|visual, _| {
                        visual.leave();
                    });
                    rt.frame(0.0);
                    assert_eq!(overlay_input_for(&rt.state.mode), OverlayInput::None);
                    assert!(rt.hit_regions().is_empty());
                }
            }
        }
    }

    #[test]
    fn peek_reports_only_a_visible_batch_once_and_takes_no_clicks() {
        let frame = SurfaceFrame::new();
        let flash = Flash::preview(
            frame,
            "Preview".into(),
            &[
                gram_core::AppliedCorrection {
                    before: "  ".into(),
                    after: " ".into(),
                },
                gram_core::AppliedCorrection {
                    before: String::new(),
                    after: ",".into(),
                },
            ],
            ChangeCard {
                revert: None,
                rect: rect(0.0, 0.0, 380.0, 64.0),
                rows: 2,
                more: 0,
            },
        );
        assert_eq!(
            flash.rows,
            [("··".into(), "·".into()), ("∅".into(), ",".into())]
        );
        let mut visual = Visual {
            mode: Mode::Applied(Box::new(flash)),
            on_drawn: Some(Box::new(move |drawn| assert_eq!(frame, drawn))),
            ..Visual::default()
        };
        assert_eq!(overlay_input_for(&visual.mode), OverlayInput::None);
        assert_eq!(visual.unreported(), None);
        visual.elapsed = 0.02;
        assert_eq!(visual.unreported(), None);
        visual.elapsed = 0.1;
        assert_eq!(visual.unreported(), Some(frame));
        visual.report(frame);
        assert_eq!(visual.unreported(), None);
        visual.mode = Mode::Applied(Box::new(Flash::new("Applied".into(), &[], None)));
        assert_eq!(visual.current_frame(), None);
    }

    #[test]
    fn invisible_first_review_frame_is_not_reported_until_opaque() {
        let placement = SurfacePlacement {
            work_area: rect(0.0, 0.0, 900.0, 600.0),
            inline_applied: false,
            orb: Some(rect(428.0, 95.0, 20.0, 20.0)),
            capsule: rect(352.0, 94.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: false,
                from_y: 116.0,
                limit_y: 600.0,
            },
        };
        let face = ReviewFace::new(
            "Review 1/2".into(),
            &gram_core::ReviewCard {
                frame: gram_core::SurfaceFrame::new(),
                index: 0,
                total: 2,
                from: "teh".into(),
                to: "the".into(),
                context: gram_core::ReviewContext {
                    before: String::new(),
                    after: " dog".into(),
                },
                marks: vec![gram_core::ReviewMark::Pending],
                rect: rect(80.0, 120.0, 380.0, 96.0),
                keys: gram_core::ReviewKeys::captured(),
            },
            placement,
        );
        let mut visual = Visual {
            mode: Mode::Review(Box::new(face.clone())),
            on_drawn: Some(Box::new(|_| {})),
            ..Visual::default()
        };
        assert_eq!(visual.unreported(), None);
        visual.elapsed = 0.02;
        assert_eq!(visual.unreported(), Some(face.frame));

        let mut calm = Visual {
            mode: Mode::Review(Box::new(face.clone())),
            reduced_motion: true,
            on_drawn: Some(Box::new(|_| {})),
            ..Visual::default()
        };
        assert_eq!(calm.unreported(), Some(face.frame));

        let sent = Arc::new(Mutex::new(Vec::new()));
        let tx = Arc::clone(&sent);
        calm.on_review_action = Some(Box::new(move |frame, action| {
            tx.lock().unwrap().push((frame, action));
        }));
        // Clicks before the card is reported drawn do nothing and do not lock out later clicks.
        assert!(!calm.trigger_card_action(face.frame, CardAction::Review(ReviewAction::Accept)));
        calm.report(face.frame);
        assert!(calm.trigger_card_action(face.frame, CardAction::Review(ReviewAction::Accept)));
        assert!(!calm.trigger_card_action(face.frame, CardAction::Review(ReviewAction::Accept)));
        assert!(
            !calm.trigger_card_action(SurfaceFrame::new(), CardAction::Review(ReviewAction::Skip))
        );
        assert_eq!(
            sent.lock().unwrap().as_slice(),
            &[(face.frame, ReviewAction::Accept)]
        );
        calm.leave();
        assert!(!calm.trigger_card_action(face.frame, CardAction::Review(ReviewAction::Close)));
    }

    #[test]
    fn all_surface_themes_meet_wcag_aa_on_white() {
        let luminance = |color: rune::Color| 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b;
        let contrast = |a: rune::Color, b: rune::Color| {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        };
        // Over-white composite matching sRGB alpha blending at the edge of the glass card
        // under the top sheen (worst-case bright corner behind row 1 muted "from" text).
        let base_srgb = [24.0_f32, 30.0, 42.0].map(|c| c * 0.87 + 255.0 * 0.13);
        let sheen_srgb = base_srgb.map(|c| c * (1.0 - 0.11) + 255.0 * 0.11);
        let glass_edge = rgb(
            sheen_srgb[0].round() as u8,
            sheen_srgb[1].round() as u8,
            sheen_srgb[2].round() as u8,
            1.0,
        );
        assert!(
            contrast(muted_ink(false), glass_edge) >= 4.5,
            "muted ink under top sheen over white must meet 4.5:1"
        );
        assert!(
            contrast(primary_ink(false), glass_edge) >= 4.5,
            "primary ink under top sheen over white must meet 4.5:1"
        );
        let hc_bg = rgb(17, 21, 29, 1.0);
        assert!(contrast(muted_ink(true), hc_bg) >= 4.5);
        assert!(contrast(primary_ink(true), hc_bg) >= 4.5);

        // Rune composites overlays in sRGB (`srgb_blend = true` by default).
        let over_srgb = |fg: rune::Color, bg: rune::Color| {
            let mix = |a: f32, b: f32| {
                let sa = srgb_encode(a);
                let sb = srgb_encode(b);
                srgb_decode(sa * fg.a + sb * (1.0 - fg.a))
            };
            rune::Color {
                r: mix(fg.r, bg.r),
                g: mix(fg.g, bg.g),
                b: mix(fg.b, bg.b),
                a: 1.0,
            }
        };
        let glass_bottom_srgb = [24.0_f32, 30.0, 42.0].map(|c| c * 0.87 + 255.0 * 0.13);
        let glass_bottom = rgb(
            glass_bottom_srgb[0].round() as u8,
            glass_bottom_srgb[1].round() as u8,
            glass_bottom_srgb[2].round() as u8,
            1.0,
        );
        for theme in SurfaceTheme::ALL {
            for high_contrast in [false, true] {
                let finish = Finish {
                    theme,
                    high_contrast,
                };
                let card_bg = if high_contrast {
                    hc_bg
                } else {
                    finish.matte().map_or(glass_bottom, |(_, body, _)| body)
                };
                for ink in [finish.ink(), finish.muted(), warm(), green()] {
                    assert!(contrast(ink, card_bg) >= 4.5, "{theme:?} text on card");
                }
                for primary in [true, false] {
                    let p = review_button_palette(primary, finish);
                    let rest_bg = over_srgb(p.fill, card_bg);
                    let hover_bg = over_srgb(p.hover, rest_bg);
                    let press_bg = over_srgb(p.press, hover_bg);
                    for (state_name, bg) in [
                        ("resting", rest_bg),
                        ("hover", hover_bg),
                        ("pressed", press_bg),
                    ] {
                        assert!(
                            contrast(p.label_ink, bg) >= 4.5,
                            "button label contrast failed ({state_name}, primary={primary}, hc={high_contrast})"
                        );
                        assert!(
                            contrast(over_srgb(p.key_ink, bg), bg) >= 4.5,
                            "button shortcut contrast failed ({state_name}, primary={primary}, hc={high_contrast})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_finish_renders_a_solid_high_contrast_card_and_stops_with_reduced_motion() {
        for theme in SurfaceTheme::ALL {
            let face = review_face_with_keys(gram_core::ReviewKeys::captured());
            let visual = Visual {
                theme,
                mode: Mode::Review(Box::new(face)),
                layout: Some(Layout {
                    capsule: rect(0.0, 0.0, 96.0, 22.0),
                    orb: Some(rect(330.0, 0.0, 20.0, 20.0)),
                    card: Some(rect(0.0, 0.0, 340.0, REVIEW_CARD_HEIGHT)),
                    above: false,
                }),
                reduced_motion: true,
                high_contrast: true,
                ..Visual::default()
            };
            assert_eq!(visual.pace(), Pace::Rest);
            assert_eq!(visual.entrance(0.0), 1.0);
            let mut rt = rune::Runtime::new(
                visual,
                |v, _| surfaces(v, true, true),
                (360.0, 150.0),
                rune::Env::new(true, 1.0),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.fill == rgb(17, 21, 29, 1.0) && e.rect[2] == 340.0)
            );
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Review")
                        && e.text_color == Some(Color::WHITE))
            );
            assert_eq!(rt.state.leave(), Some(KEEP_WARM));
            for mode in [Mode::Busy, Mode::Found("2 to fix".into())] {
                rt.state.set_mode(mode);
                assert_eq!(rt.state.pace(), Pace::Rest);
            }
        }
    }

    fn review_face_with_keys(keys: gram_core::ReviewKeys) -> ReviewFace {
        let placement = SurfacePlacement {
            work_area: rect(0.0, 0.0, 900.0, 600.0),
            inline_applied: false,
            orb: Some(rect(428.0, 95.0, 20.0, 20.0)),
            capsule: rect(352.0, 94.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: false,
                from_y: 116.0,
                limit_y: 600.0,
            },
        };
        let card = gram_core::ReviewCard {
            frame: gram_core::SurfaceFrame::new(),
            index: 0,
            total: 2,
            from: "teh".into(),
            to: "the".into(),
            context: gram_core::ReviewContext {
                before: String::new(),
                after: " dog".into(),
            },
            marks: vec![
                gram_core::ReviewMark::Pending,
                gram_core::ReviewMark::Pending,
            ],
            rect: rect(80.0, 120.0, 380.0, REVIEW_CARD_HEIGHT),
            keys,
        };
        ReviewFace::new("Review 1/2".into(), &card, placement)
    }

    #[test]
    fn pending_review_never_shows_captured_or_fallback_shortcuts() {
        let mut visual = Visual::for_platform(true);
        visual.update_review_shortcuts(MAC_POLICY.default_chords.map(|key| Some(key.to_owned())));
        let face = review_face_with_keys(gram_core::ReviewKeys::default());
        visual.show(None, Mode::Review(Box::new(face)));
        assert!(matches!(&visual.mode, Mode::Review(face) if face.keys == [None, None, None]));
        assert!(!visual.update_review_shortcuts([Some("Ctrl+V".into()), None, None]));
        assert!(matches!(&visual.mode, Mode::Review(face) if face.keys == [None, None, None]));
    }

    #[test]
    fn mac_review_keeps_captured_keys_when_global_shortcuts_change() {
        let mut visual = Visual::for_platform(true);
        visual.update_review_shortcuts(MAC_POLICY.default_chords.map(|key| Some(key.to_owned())));
        let face = review_face_with_keys(gram_core::ReviewKeys::captured());
        visual.show(None, Mode::Review(Box::new(face)));
        let expected = ["Return", "Shift+Return", "Esc"].map(|key| Some(key.to_owned()));
        assert!(matches!(&visual.mode, Mode::Review(face) if face.keys == expected));
        assert!(!visual.update_review_shortcuts([None, None, None]));
        assert!(matches!(&visual.mode, Mode::Review(face) if face.keys == expected));
    }

    #[test]
    fn review_layout_change_updates_the_open_card_and_the_next_step() {
        let card = || {
            review_face_with_keys(gram_core::ReviewKeys {
                captured: false,
                accept: "Ctrl+.".into(),
                skip: "Ctrl+Shift+.".into(),
                stop: Some("Ctrl+,".into()),
            })
        };
        let mut visual = Visual::for_platform(true);
        let us = MAC_POLICY.default_chords.map(|key| Some(key.to_owned()));
        let dvorak = ["Ctrl+V", "Ctrl+Shift+V", "Ctrl+W"].map(|key| Some(key.to_owned()));
        assert!(!visual.update_review_shortcuts(us.clone()));
        let first = card();
        let frame = first.frame;
        visual.show(None, Mode::Review(Box::new(first)));
        assert!(matches!(&visual.mode, Mode::Review(face) if face.keys == us));
        assert!(visual.update_review_shortcuts(dvorak.clone()));
        let Mode::Review(face) = &visual.mode else {
            panic!()
        };
        assert_eq!(face.frame, frame);
        assert_eq!(face.keys, dvorak);
        assert!(!visual.update_review_shortcuts(dvorak.clone()));
        visual.show(None, Mode::Review(Box::new(card())));
        let Mode::Review(face) = &visual.mode else {
            panic!()
        };
        assert_eq!(face.keys, dvorak);
        // A saved Cmd+E is unavailable on Dvorak, even on an already open card.
        let mut custom = dvorak;
        custom[0] = None;
        assert!(visual.update_review_shortcuts(custom.clone()));
        let Mode::Review(face) = &visual.mode else {
            panic!()
        };
        assert_eq!(face.keys, custom);
        let hints = fit_review_shortcuts(face.keys.each_ref().map(Option::as_deref), 340.0);
        assert!(hints[0].is_none());
        assert_eq!(hints[1].unwrap().text, "Ctrl+Shift+V");
        assert_eq!(hints[2].unwrap().text, "Ctrl+W");
        assert!(visual.update_review_shortcuts(us.clone()));
        let Mode::Review(face) = &visual.mode else {
            panic!()
        };
        assert_eq!(face.keys, us);
    }

    #[test]
    fn review_face_shows_current_field_shortcuts_and_omits_stop_when_uncatchable() {
        let show = |keys| {
            let mut visual = Visual::for_platform(false);
            visual.show(None, Mode::Review(Box::new(review_face_with_keys(keys))));
            let Mode::Review(face) = visual.mode else {
                panic!()
            };
            face
        };
        let caught = show(gram_core::ReviewKeys::captured());
        assert_eq!(caught.rect.height, REVIEW_CARD_HEIGHT);
        assert_eq!(caught.keys[0].as_deref().unwrap(), "Enter");
        assert_eq!(caught.keys[1].as_deref().unwrap(), "Shift+Enter");
        assert_eq!(caught.keys[2].as_deref(), Some("Esc"));

        let fallback = show(gram_core::ReviewKeys {
            captured: false,
            accept: "Super+.".into(),
            skip: "Super+Shift+.".into(),
            stop: None,
        });
        assert_eq!(fallback.keys[0].as_deref().unwrap(), "Super+.");
        assert_eq!(fallback.keys[1].as_deref().unwrap(), "Super+Shift+.");
        assert_eq!(fallback.keys[2], None);
    }

    #[test]
    fn review_input_regions_cover_only_the_buttons_and_clear_on_close_or_fold() {
        check_review_buttons(
            Visual::for_platform(false),
            gram_core::ReviewKeys::captured(),
            ["Enter", "Shift+Enter", "Esc"].map(|key| Some(key.to_owned())),
        );
    }

    #[test]
    fn mac_cli_review_after_rejected_shortcuts_keeps_buttons_without_hints() {
        check_mac_cli_review("Cmd+.", [None, None, None]);
    }

    #[test]
    fn mac_cli_review_shows_registered_startup_shortcuts() {
        check_mac_cli_review(
            "Ctrl+R",
            ["Ctrl+R", "Ctrl+Shift+.", "Ctrl+,"].map(|key| Some(key.into())),
        );
    }

    fn check_mac_cli_review(fix: &str, expected: [Option<String>; 3]) {
        let mut visual = Visual::for_platform(true);
        let mut keys = MAC_POLICY.defaults();
        keys.set(
            gram_core::Trigger::Fix,
            gram_core::Chord::parse(fix).unwrap(),
        );
        // A rejected startup file bypasses registration entirely. CLI Review
        // still supplies the core's fallback labels for Accept and Skip.
        if MAC_POLICY.validate(&keys).is_ok() {
            let mut bindings = mac_shortcuts::Bindings::new(keys, MAC_POLICY);
            bindings.refresh(
                |key| platform::mac_chord_label(key, key.key()),
                |trigger, _| Some(trigger),
                |_| unreachable!(),
            );
            visual.update_review_shortcuts(bindings.review_labels);
        }
        check_review_buttons(
            visual,
            gram_core::ReviewKeys {
                captured: false,
                accept: "Ctrl+.".into(),
                skip: "Ctrl+Shift+.".into(),
                stop: None,
            },
            expected,
        );
    }

    fn check_review_buttons(
        mut visual: Visual,
        keys: gram_core::ReviewKeys,
        expected: [Option<String>; 3],
    ) {
        use rune::{Env, Runtime};

        let area = rect(0.0, 0.0, 900.0, 600.0);
        let placement = SurfacePlacement {
            work_area: area,
            inline_applied: false,
            orb: Some(rect(428.0, 95.0, 20.0, 20.0)),
            capsule: rect(352.0, 94.0, 96.0, 22.0),
            card_slot: CardSlot {
                right: 460.0,
                left: 0.0,
                above: false,
                from_y: 116.0,
                limit_y: 600.0,
            },
        };
        let card = gram_core::ReviewCard {
            frame: gram_core::SurfaceFrame::new(),
            index: 0,
            total: 2,
            from: "teh".into(),
            to: "the".into(),
            context: gram_core::ReviewContext {
                before: String::new(),
                after: " dog".into(),
            },
            marks: vec![
                gram_core::ReviewMark::Pending,
                gram_core::ReviewMark::Pending,
            ],
            rect: placement.review_rect().unwrap(),
            keys,
        };
        let face = ReviewFace::new("Review 1/2".into(), &card, placement);
        let orb_placement = card_orb_placement(placement, face.rect);
        let (OverlayPlacement::Rect { width, height, .. }, layout) =
            Layout::from_placement_at_with_halo(
                orb_placement,
                (0.0, 0.0),
                Some(face.rect),
                None,
                Halo::Full,
                true,
            )
        else {
            panic!("expected rect placement");
        };
        let card_local = layout.card.unwrap();
        let orb_local = layout.orb.unwrap();

        let sent = Arc::new(Mutex::new(Vec::new()));
        let tx = Arc::clone(&sent);
        visual.layout = Some(layout);
        visual.show(None, Mode::Review(Box::new(face.clone())));
        visual.elapsed = ENTRANCE;
        visual.last_drawn = Some(face.frame);
        visual.on_review_action = Some(Box::new(move |frame, action| {
            tx.lock().unwrap().push((frame, action));
        }));
        assert!(matches!(
            overlay_input_for(&visual.mode),
            OverlayInput::Regions
        ));

        let mut rt = Runtime::new(visual, fixture_view, (width, height), Env::new(true, 1.0));
        rt.frame(0.0);

        let Mode::Review(shown) = &rt.state.mode else {
            panic!("expected Review")
        };
        assert_eq!(shown.keys, expected);

        let regions = rt.hit_regions().to_vec();
        assert_eq!(regions.len(), 3, "only Accept, Skip, and Close take input");
        for r in &regions {
            assert!(
                f64::from(r[0]) >= card_local.x && f64::from(r[2]) <= card_local.right(),
                "hit region {r:?} escaped card horizontal bounds {card_local:?}"
            );
            assert!(
                f64::from(r[1]) >= card_local.y + 88.0 && f64::from(r[3]) <= card_local.bottom(),
                "hit region {r:?} covered card body or shadow outside button row {card_local:?}"
            );
            // Must not overlap the corner orb either.
            let overlaps_orb = f64::from(r[0]) < orb_local.right()
                && f64::from(r[2]) > orb_local.x
                && f64::from(r[1]) < orb_local.bottom()
                && f64::from(r[3]) > orb_local.y;
            assert!(
                !overlaps_orb,
                "hit region {r:?} overlapped orb {orb_local:?}"
            );
        }

        // Clicking outside the buttons (card header, orb, shadow margin) does not fire.
        for (px, py) in [
            (card_local.x as f32 + 20.0, card_local.y as f32 + 12.0),
            (orb_local.x as f32 + 10.0, orb_local.y as f32 + 10.0),
            (2.0, height - 2.0),
        ] {
            rt.pointer_down(px, py);
            rt.pointer_up(px, py);
            rt.frame(1.0 / 60.0);
        }
        assert!(sent.lock().unwrap().is_empty());

        // Clicking each button emits the corresponding action once per card identity.
        for (key, expected) in [
            ("review-accept", ReviewAction::Accept),
            ("review-skip", ReviewAction::Skip),
            ("review-close", ReviewAction::Close),
        ] {
            rt.state.acted_card_frame = None;
            rt.state.card_click = CardClickState::default();
            let (bx, by) = rt.find(key).unwrap();
            rt.pointer_down(bx, by);
            rt.pointer_up(bx, by);
            rt.frame(1.0 / 60.0);
            assert_eq!(sent.lock().unwrap().last(), Some(&(face.frame, expected)));
        }

        // Leaving (folding/closing) immediately clears all hit regions.
        rt.update(|visual, tx| {
            visual.dismiss(tx);
        });
        assert!(matches!(rt.state.mode, Mode::Closing(Closing::Review(_))));
        assert!(matches!(
            overlay_input_for(&rt.state.mode),
            OverlayInput::None
        ));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.hit_regions().is_empty(),
            "closing card must clear all hit regions immediately"
        );

        // Other modes (Busy, Applied) also take no input regions.
        rt.update(|visual, _| {
            visual.set_mode(Mode::Busy);
        });
        rt.frame(1.0 / 60.0);
        assert!(matches!(
            overlay_input_for(&rt.state.mode),
            OverlayInput::None
        ));
        assert!(rt.hit_regions().is_empty());
    }

    #[test]
    fn double_click_and_cross_card_release_never_answer_swapped_card() {
        use gram_core::platform::FieldGeometry;
        use rune::{Env, Runtime};

        let area = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1200.0,
            height: 800.0,
        };
        let field = rect(100.0, 200.0, 420.0, 28.0);
        let placement = SurfacePlacement::for_field(FieldGeometry {
            bounds: Some(field),
            visible_bounds: Some(field),
            caret: None,
            window: rect(40.0, 40.0, 700.0, 500.0),
            work_area: area,
        })
        .unwrap();
        let make_face = |index| {
            ReviewFace::new(
                format!("Review · {}/2", index + 1),
                &gram_core::ReviewCard {
                    frame: SurfaceFrame::new(),
                    rect: placement.review_rect().unwrap(),
                    index,
                    total: 2,
                    from: "teh".into(),
                    to: "the".into(),
                    context: gram_core::ReviewContext {
                        before: "".into(),
                        after: " dog".into(),
                    },
                    marks: vec![ReviewMark::Pending, ReviewMark::Pending],
                    keys: gram_core::ReviewKeys::captured(),
                },
                placement,
            )
        };

        let face1 = make_face(0);
        let face2 = make_face(1);
        let orb_placement = card_orb_placement(placement, face1.rect);
        let OverlayPlacement::Rect { width, height, .. } = Layout::from_placement_at_with_halo(
            orb_placement,
            (0.0, 0.0),
            Some(face1.rect),
            None,
            Halo::Full,
            true,
        )
        .0
        else {
            panic!("expected rect placement");
        };
        let layout = Layout::from_placement_at_with_halo(
            orb_placement,
            (0.0, 0.0),
            Some(face1.rect),
            None,
            Halo::Full,
            true,
        )
        .1;

        let sent = Arc::new(Mutex::new(Vec::new()));
        let tx = Arc::clone(&sent);
        let visual = Visual {
            layout: Some(layout),
            mode: Mode::Review(Box::new(face1.clone())),
            elapsed: ENTRANCE,
            reduced_motion: true,
            last_drawn: Some(face1.frame),
            on_review_action: Some(Box::new(move |frame, action| {
                tx.lock().unwrap().push((frame, action));
            })),
            ..Visual::default()
        };
        let mut rt = Runtime::new(visual, fixture_view, (width, height), Env::new(true, 1.0));
        rt.frame(0.0);

        // 1. Double-clicking Skip across a card swap must not answer card 2 within 0.5 s.
        let (sx, sy) = rt.find("review-skip").unwrap();
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().as_slice(),
            &[(face1.frame, ReviewAction::Skip)]
        );

        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face2.clone())));
            visual.last_drawn = Some(face2.frame);
        });
        rt.frame(0.10);
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().len(),
            1,
            "second click of double-click after card swap must not answer card 2"
        );

        // After the 0.5 s double-click interval passes, a deliberate click answers card 2.
        rt.frame(0.60);
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().as_slice(),
            &[
                (face1.frame, ReviewAction::Skip),
                (face2.frame, ReviewAction::Skip),
            ]
        );

        // 2. Clicking before a newly swapped card is reported drawn neither fires nor locks out
        //    later clicks once drawn.
        let face3 = make_face(0);
        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face3.clone())));
        });
        rt.frame(0.60);
        let (ax, ay) = rt.find("review-accept").unwrap();
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        rt.frame(1.0 / 60.0);
        assert_eq!(sent.lock().unwrap().len(), 2);

        rt.update(|visual, _| {
            visual.last_drawn = Some(face3.frame);
        });
        rt.frame(0.60);
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().as_slice(),
            &[
                (face1.frame, ReviewAction::Skip),
                (face2.frame, ReviewAction::Skip),
                (face3.frame, ReviewAction::Accept),
            ]
        );

        // 3. Pointer goes down on face4, face5 swaps in before release: release must not fire.
        let face4 = make_face(0);
        let face5 = make_face(1);
        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face4.clone())));
            visual.last_drawn = Some(face4.frame);
        });
        rt.frame(0.60);
        let (ax, ay) = rt.find("review-accept").unwrap();
        rt.pointer_down(ax, ay);
        rt.frame(1.0 / 60.0);
        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face5.clone())));
            visual.last_drawn = Some(face5.frame);
        });
        rt.frame(1.0 / 60.0);
        rt.pointer_up(ax, ay);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().len(),
            3,
            "releasing a press started on an earlier card must not answer the swapped card"
        );

        // 4. Edge-pixel clicks (0.4 px inside the unscaled left edge, held across 6 frames while
        //    press_scale shrinks the hit box) still fire on a single deliberate click, ignore a
        //    fast double click across a card swap, and ignore a press-and-swap release.
        let skip_rect = rt.hit_regions()[1];
        let edge_x = skip_rect[0] + 0.4;
        let edge_y = (skip_rect[1] + skip_rect[3]) / 2.0;

        let face6 = make_face(0);
        let face7 = make_face(1);
        let face8 = make_face(0);
        let face9 = make_face(1);
        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face6.clone())));
            visual.last_drawn = Some(face6.frame);
        });
        rt.frame(0.60);
        rt.pointer_down(edge_x, edge_y);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(edge_x, edge_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().as_slice(),
            &[
                (face1.frame, ReviewAction::Skip),
                (face2.frame, ReviewAction::Skip),
                (face3.frame, ReviewAction::Accept),
                (face6.frame, ReviewAction::Skip),
            ],
            "single edge click held across press_scale animation must still fire"
        );

        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face7.clone())));
            visual.last_drawn = Some(face7.frame);
        });
        rt.frame(0.05);
        rt.pointer_down(edge_x, edge_y);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(edge_x, edge_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().len(),
            4,
            "edge double click across card swap must not answer card 2"
        );

        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face8.clone())));
            visual.last_drawn = Some(face8.frame);
        });
        rt.frame(0.60);
        rt.pointer_down(edge_x, edge_y);
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|visual, _| {
            visual.show(None, Mode::Review(Box::new(face9.clone())));
            visual.last_drawn = Some(face9.frame);
        });
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        rt.pointer_up(edge_x, edge_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            sent.lock().unwrap().len(),
            4,
            "edge release after card swap must not answer swapped card"
        );
    }

    #[test]
    fn review_buttons_keep_long_shortcuts_inside_orb_margin_and_show_keys_on_narrow_cards() {
        use gram_core::platform::FieldGeometry;
        use rune::{Env, Runtime};

        let area = ScreenRect {
            x: 0.0,
            y: 0.0,
            width: 1200.0,
            height: 800.0,
        };
        // Place the field near the bottom so Review opens upward and puts the orb on bottom-right.
        let field = rect(100.0, 620.0, 380.0, 28.0);
        let placement = SurfacePlacement::for_field(FieldGeometry {
            bounds: Some(field),
            visible_bounds: Some(field),
            caret: None,
            window: rect(40.0, 40.0, 700.0, 700.0),
            work_area: area,
        })
        .unwrap();
        let face = ReviewFace::new(
            "Review · 1/2".into(),
            &gram_core::ReviewCard {
                frame: SurfaceFrame::new(),
                rect: placement.review_rect().unwrap(),
                index: 0,
                total: 2,
                from: "teh".into(),
                to: "the".into(),
                context: gram_core::ReviewContext {
                    before: "".into(),
                    after: " dog".into(),
                },
                marks: vec![ReviewMark::Pending, ReviewMark::Pending],
                keys: gram_core::ReviewKeys {
                    captured: false,
                    accept: "Ctrl+Alt+Space".into(),
                    skip: "Ctrl+Alt+Shift+Space".into(),
                    stop: None,
                },
            },
            placement,
        );
        let orb_placement = card_orb_placement(placement, face.rect);
        let (OverlayPlacement::Rect { width, height, .. }, layout) =
            Layout::from_placement_at_with_halo(
                orb_placement,
                (0.0, 0.0),
                Some(face.rect),
                None,
                Halo::Full,
                true,
            )
        else {
            panic!("expected rect placement");
        };
        assert!(layout.above, "bottom field should open card upward");
        let card_local = layout.card.unwrap();
        let orb_local = layout.orb.unwrap();
        let rt = Runtime::new(
            Visual {
                layout: Some(layout),
                mode: Mode::Review(Box::new(face)),
                elapsed: ENTRANCE,
                reduced_motion: true,
                ..Visual::default()
            },
            fixture_view,
            (width, height),
            Env::new(true, 1.0),
        );
        let mut rt = rt;
        rt.frame(0.0);

        let regions = rt.hit_regions().to_vec();
        assert_eq!(regions.len(), 3);
        let right_limit = card_local.right() - 10.0 - 20.0;
        for r in &regions {
            assert!(
                f64::from(r[2]) <= right_limit + 0.5,
                "button {r:?} overflowed upward orb reserve limit {right_limit}"
            );
            let overlaps_orb = f64::from(r[0]) < orb_local.right()
                && f64::from(r[2]) > orb_local.x
                && f64::from(r[1]) < orb_local.bottom()
                && f64::from(r[3]) > orb_local.y;
            assert!(!overlaps_orb, "button {r:?} overlapped orb {orb_local:?}");
        }

        // A 310 px narrow card (below or above with 20 px orb reserve) still shows all shortcuts.
        let fitted_below =
            fit_review_shortcuts(["Enter", "Shift+Enter", "Esc"].map(Some), 310.0 - 20.0);
        assert!(
            fitted_below[0].is_some() && fitted_below[1].is_some() && fitted_below[2].is_some()
        );
        let fitted_above =
            fit_review_shortcuts(["Enter", "Shift+Enter", "Esc"].map(Some), 330.0 - 40.0);
        assert!(
            fitted_above[0].is_some() && fitted_above[1].is_some() && fitted_above[2].is_some()
        );
    }

    #[test]
    fn a_close_chord_that_does_not_fit_the_line_goes_under_close_and_cuts_nothing() {
        let whole = |fitted: Option<FittedShortcut<'_>>| {
            fitted
                .filter(|shortcut| shortcut.max_w.is_none())
                .map(|shortcut| shortcut.text.to_owned())
        };
        // The default shortcuts, on a full card with and without the orb's reserve.
        for actions_w in [340.0, 360.0] {
            let keys = fit_review_shortcuts(
                ["Super+.", "Super+Shift+.", "Super+Alt+."].map(Some),
                actions_w,
            );
            assert_eq!(
                keys.map(|key| key.is_some_and(|key| key.under)),
                [false, false, true]
            );
            assert_eq!(
                keys.map(whole),
                ["Super+.", "Super+Shift+.", "Super+Alt+."].map(|key| Some(key.to_owned()))
            );
        }
        // No room even with every shortcut under its label: Close's goes, and Accept and
        // Skip keep theirs.
        let keys = fit_review_shortcuts(
            ["Super+.", "Super+Shift+.", "Super+Ctrl+Alt+Shift+PageDown"].map(Some),
            340.0,
        );
        assert_eq!(
            keys.map(whole),
            [Some("Super+.".into()), Some("Super+Shift+.".into()), None]
        );
        // Long custom Mac shortcuts fit under their labels without clipping.
        let mac = ["Ctrl+Alt+.", "Ctrl+Alt+Shift+.", "Ctrl+Alt+,"]
            .map(|chord| platform::format_key_hint_for(chord, true));
        let narrow = ["Super+.", "Super+Shift+.", "Super+Alt+."].map(String::from);
        for (labels, actions_w) in [(&mac, 340.0), (&mac, 360.0), (&narrow, 310.0)] {
            let keys =
                fit_review_shortcuts(labels.each_ref().map(|key| Some(key.as_str())), actions_w);
            assert_eq!(keys.map(|key| key.is_some_and(|key| key.under)), [true; 3]);
            assert_eq!(keys.map(whole), labels.clone().map(Some));
        }
        // `Esc` is as short as the word above it: nothing changes where keys are caught.
        let keys = fit_review_shortcuts(["Enter", "Shift+Enter", "Esc"].map(Some), 290.0);
        assert!(!keys[2].expect("Esc is shown").under);
    }
}
