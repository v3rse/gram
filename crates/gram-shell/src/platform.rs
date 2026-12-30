//! Platform-specific display geometry, reduced motion, and key/UI wording for `gram-shell`.
//!
//! Pure placement math and string formatters stay portable so every branch can be unit-tested
//! on Linux as well as on the `macos-15` CI runner.

use gram_core::{Chord, ChordError, Notice, SurfaceState, platform::ScreenRect};
use rune::{Display, DisplayTarget, NativeDisplayId};

/// Full frame and usable work area for one display in global logical top-down coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ScreenArea {
    pub(crate) id: Option<rune::DisplayId>,
    pub(crate) native_macos_id: Option<u32>,
    pub(crate) frame: ScreenRect,
    pub(crate) work_area: ScreenRect,
    pub(crate) primary: bool,
}

/// Convert an AppKit bottom-up global rectangle `[x, y, width, height]` into global top-down
/// points using the primary screen's height (`NSScreen.screens[0].frame.size.height`).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) fn flip_appkit_rect(primary_height: f64, rect: [f64; 4]) -> ScreenRect {
    // One conversion for the shell and the macOS adapter, so surfaces and field geometry
    // always agree.
    ScreenRect::from_appkit(primary_height, rect)
}

/// Build portable [`ScreenArea`] entries from Rune's startup [`Display`] slice.
pub(crate) fn screens_from_displays(displays: &[Display]) -> Vec<ScreenArea> {
    displays
        .iter()
        .map(|display| {
            let [x, y, width, height] = display.native_bounds();
            let frame = ScreenRect {
                x,
                y,
                width,
                height,
            };
            let native_macos_id = match display.native_id() {
                Some(NativeDisplayId::MacOS(id)) => Some(id),
                _ => None,
            };
            ScreenArea {
                id: display.id.clone(),
                native_macos_id,
                frame,
                work_area: frame,
                primary: display.primary,
            }
        })
        .collect()
}

/// Query live per-screen frames and work areas (`NSScreen::visibleFrame` on macOS, or
/// Rune's startup `Display` list elsewhere and in headless runs).
pub(crate) fn current_screens(displays: &[Display]) -> Vec<ScreenArea> {
    #[cfg(target_os = "macos")]
    if displays
        .iter()
        .any(|display| matches!(display.native_id(), Some(NativeDisplayId::MacOS(_))))
    {
        let native = macos::query_screens(displays);
        if !native.is_empty() {
            return native;
        }
    }
    screens_from_displays(displays)
}

/// Returns `true` when `displays` carries native macOS display IDs (as opposed to headless
/// virtual displays).
pub(crate) fn has_native_macos_displays(displays: &[Display]) -> bool {
    cfg!(target_os = "macos")
        && displays
            .iter()
            .any(|display| matches!(display.native_id(), Some(NativeDisplayId::MacOS(_))))
}

/// The display whose origin is nearest above and left of `area`'s corner.
/// Reserved bars only push the corner a little inside its display.
pub(crate) fn display_at(origins: &[[f64; 2]], area: ScreenRect) -> Option<usize> {
    origins
        .iter()
        .enumerate()
        .filter(|(_, [x, y])| *x <= area.x && *y <= area.y)
        .min_by(|(_, a), (_, b)| {
            let distance = |[x, y]: &[f64; 2]| (area.x - x) + (area.y - y);
            distance(a).total_cmp(&distance(b))
        })
        .map(|(index, _)| index)
}

/// Pick the screen holding `area`: largest positive intersection with `frame`, falling back
/// to `display_at` on screen frame origins when `area` has zero overlap.
pub(crate) fn match_screen(screens: &[ScreenArea], area: ScreenRect) -> Option<usize> {
    let best_overlap = screens
        .iter()
        .enumerate()
        .filter_map(|(index, screen)| {
            let overlap = screen.frame.intersection(area)?;
            let extent = overlap.width * overlap.height;
            (extent > 0.0).then_some((index, extent))
        })
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index);
    if best_overlap.is_some() {
        return best_overlap;
    }
    let origins: Vec<[f64; 2]> = screens
        .iter()
        .map(|screen| [screen.frame.x, screen.frame.y])
        .collect();
    display_at(&origins, area)
}

/// Resolve the Rune [`DisplayTarget`] and the origin `(x, y)` that `OverlayPlacement::Rect`
/// offsets must be subtracted from.
///
/// On Linux (Wayland layer-shell with `exclusive_zone = 0`), offsets are relative to
/// `work_area`. On macOS, Rune's `overlay_rect_on` offsets from the selected `NSScreen`'s
/// full `frame`, so subtracting `work_area` would shift surfaces too high by the menu bar (or
/// left by a left Dock); subtracting `screen.frame` keeps global top-down coordinates exact.
pub(crate) fn resolve_overlay_target(
    displays: &[Display],
    screens: &[ScreenArea],
    work_area: ScreenRect,
    is_macos: bool,
) -> (DisplayTarget, (f64, f64)) {
    if is_macos {
        if let Some(screen) = match_screen(screens, work_area).map(|index| &screens[index]) {
            let target = if let Some(id) = screen.id.clone() {
                DisplayTarget::Id(id)
            } else if let Some(cg_id) = screen.native_macos_id {
                DisplayTarget::Native(NativeDisplayId::MacOS(cg_id))
            } else {
                DisplayTarget::Primary
            };
            return (target, (screen.frame.x, screen.frame.y));
        }
        return (DisplayTarget::Primary, (work_area.x, work_area.y));
    }

    // Rune reports a display's position in physical units of its whole-number
    // scale and its size as the unrotated mode, so its bounds are wrong at
    // fractional scale or rotation. The position still gives the logical
    // origin exactly, so choose the display by where it starts.
    let origins: Vec<_> = displays
        .iter()
        .map(|display| {
            [
                f64::from(display.position.0) / display.scale,
                f64::from(display.position.1) / display.scale,
            ]
        })
        .collect();
    let display = display_at(&origins, work_area).map(|index| &displays[index]);
    let target = if let Some(id) = display.and_then(|display| display.id.clone()) {
        DisplayTarget::Id(id)
    } else {
        DisplayTarget::Primary
    };
    (target, (work_area.x, work_area.y))
}

/// Primary display work area for notices anchored without a focused window.
pub(crate) fn primary_area_for(
    displays: &[Display],
    screens: &[ScreenArea],
    is_macos: bool,
) -> ScreenRect {
    if is_macos
        && let Some(screen) = screens
            .iter()
            .find(|screen| screen.primary)
            .or_else(|| screens.first())
        && screen.work_area.width > 0.0
        && screen.work_area.height > 0.0
    {
        return screen.work_area;
    }

    let display = displays
        .iter()
        .find(|display| display.primary)
        .or_else(|| displays.first());
    if let Some(display) = display {
        let [x, y, width, height] = display.native_bounds();
        if width > 0.0 && height > 0.0 {
            return ScreenRect {
                x,
                y,
                width,
                height,
            };
        }
    }
    ScreenRect {
        x: 0.0,
        y: 0.0,
        width: 1280.0,
        height: 800.0,
    }
}

/// Checks `GRAM_REDUCED_MOTION`, then the OS setting (`NSWorkspace` on macOS, GTK `settings.ini`
/// on Linux).
pub(crate) fn prefers_reduced_motion() -> bool {
    if let Some(overridden) = reduced_motion_env_override() {
        return overridden;
    }
    #[cfg(target_os = "macos")]
    {
        macos::reduced_motion()
    }
    #[cfg(not(target_os = "macos"))]
    {
        linux::gtk_reduced_motion()
    }
}

/// Resolve the same environment override and native preferences in both windows.
pub(crate) fn reduce_motion(native: bool, rune_reduced: bool) -> bool {
    // The native preference already includes the environment override.
    native || (reduced_motion_env_override().is_none() && rune_reduced)
}

/// `Some(bool)` when `GRAM_REDUCED_MOTION` is set in the environment, `None` otherwise.
pub(crate) fn reduced_motion_env_override() -> Option<bool> {
    static ENV: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| parse_env_bool("GRAM_REDUCED_MOTION"))
}

/// Checks `GRAM_HIGH_CONTRAST` / `RUNE_INCREASE_CONTRAST`, then the OS setting (`NSWorkspace`
/// on macOS, GTK `HighContrast` theme on Linux).
pub(crate) fn prefers_high_contrast() -> bool {
    if let Some(overridden) = high_contrast_env_override() {
        return overridden;
    }
    #[cfg(target_os = "macos")]
    {
        macos::increased_contrast()
    }
    #[cfg(not(target_os = "macos"))]
    {
        linux::gtk_high_contrast()
    }
}

/// `Some(bool)` when `GRAM_HIGH_CONTRAST` (or `RUNE_INCREASE_CONTRAST`) is set, `None` otherwise.
pub(crate) fn high_contrast_env_override() -> Option<bool> {
    static ENV: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *ENV.get_or_init(|| {
        parse_env_bool("GRAM_HIGH_CONTRAST").or_else(|| parse_env_bool("RUNE_INCREASE_CONTRAST"))
    })
}

fn parse_env_bool(name: &str) -> Option<bool> {
    std::env::var(name)
        .ok()
        .map(|val| matches!(val.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

pub(crate) fn format_chord(chord: &Chord) -> String {
    format_chord_for(chord, cfg!(target_os = "macos"))
}

pub(crate) fn format_chord_for(chord: &Chord, is_macos: bool) -> String {
    if !is_macos {
        return chord.to_string();
    }
    // Global shortcuts follow hardware positions. Rune translates printable
    // keycaps on the UI thread, including layouts that change under Command.
    if chord.key().len() == 1
        && let Ok(shortcut) = chord.to_string().parse::<rune::Shortcut>()
        && let Some(key) = shortcut.keycaps().pop()
    {
        return mac_chord_label(chord, &key);
    }
    mac_chord_label(chord, chord.key())
}

pub(crate) fn mac_chord_label(chord: &Chord, key: &str) -> String {
    let mut out = String::new();
    for (held, name) in [
        (chord.super_key(), "Cmd+"),
        (chord.ctrl(), "Ctrl+"),
        (chord.alt(), "Option+"),
        (chord.shift(), "Shift+"),
    ] {
        if held {
            out.push_str(name);
        }
    }
    out.push_str(key);
    out
}

/// A physical shortcut can also take a reserved app command on this layout.
pub(crate) fn check_shortcut(
    policy: gram_core::HotkeyPolicy,
    chord: &Chord,
    label: &str,
) -> Result<(), ChordError> {
    policy.check(chord)?;
    if let Ok(displayed) = Chord::parse(label)
        && displayed != *chord
    {
        policy.check(&displayed)?;
    }
    Ok(())
}

pub(crate) fn format_key_hint(label: &str) -> String {
    format_key_hint_for(label, cfg!(target_os = "macos"))
}

pub(crate) fn format_key_hint_for(label: &str, is_macos: bool) -> String {
    if !is_macos || label == "Esc" {
        return label.to_owned();
    }
    if let Ok(chord) = Chord::parse(label) {
        return format_chord_for(&chord, true);
    }
    match label {
        "Enter" => "Return".to_owned(),
        "Shift+Enter" => "Shift+Return".to_owned(),
        _ => label.to_owned(),
    }
}

pub(crate) fn format_chord_error(chord: &Chord, error: ChordError) -> String {
    format_chord_error_for(chord, error, cfg!(target_os = "macos"))
}

pub(crate) fn format_chord_error_for(chord: &Chord, error: ChordError, is_macos: bool) -> String {
    let label = format_chord_for(chord, is_macos);
    match (is_macos, error) {
        (true, ChordError::NeedsModifier) => {
            format!("{label}: hold Cmd, Ctrl or Option with the key.")
        }
        _ => format!("{label}: {error}."),
    }
}

pub(crate) fn surface_label(state: &SurfaceState) -> Option<String> {
    surface_label_for(state, cfg!(target_os = "macos"))
}

pub(crate) fn surface_label_for(state: &SurfaceState, is_macos: bool) -> Option<String> {
    if !is_macos {
        return state.label().map(|label| label.into_owned());
    }
    Some(match state {
        SurfaceState::ToFix { count, hotkey, .. } => {
            format!("{count} to fix · {}", format_key_hint_for(hotkey, true))
        }
        SurfaceState::Notice {
            notice: Notice::Updated(hotkey),
            ..
        } => format!(
            "gram was updated. Press {} to finish",
            format_key_hint_for(hotkey, true)
        ),
        _ => return state.label().map(|label| label.into_owned()),
    })
}

pub(crate) fn surface_capsule_label(state: &SurfaceState) -> Option<String> {
    surface_capsule_label_for(state, cfg!(target_os = "macos"))
}

pub(crate) fn surface_capsule_label_for(state: &SurfaceState, is_macos: bool) -> Option<String> {
    if !is_macos {
        return state.capsule_label().map(|label| label.into_owned());
    }
    let label = surface_label_for(state, true)?;
    Some(match state {
        SurfaceState::Peek { hotkey, escape, .. } => {
            let dismiss = if *escape { "Esc" } else { "type to dismiss" };
            format!(
                "{label} · {} apply · {dismiss}",
                format_key_hint_for(hotkey, true)
            )
        }
        SurfaceState::Error {
            hotkey: Some(hotkey),
            ..
        } => format!("{label} · {} retry", format_key_hint_for(hotkey, true)),
        // The Undo tap follows the logical Command-Z equivalent, not a physical position.
        SurfaceState::Applied {
            undo_key: Some(key),
            ..
        }
        | SurfaceState::Rewritten {
            undo_key: Some(key),
            ..
        } => format!("{label} · {key} undo"),
        _ => label,
    })
}

pub(crate) const HOTKEY_RECORDING_PROMPT: &str = if cfg!(target_os = "macos") {
    "Hold Cmd, Ctrl or Option and press a key. Esc cancels."
} else {
    "Hold Super, Ctrl or Alt and press a key. Esc cancels."
};

pub(crate) const HOTKEYS_UNREADABLE: &str = if cfg!(target_os = "macos") {
    "gram cannot check which shortcuts are registered on your Mac."
} else {
    "gram cannot ask Hyprland which shortcuts are bound. Check that Hyprland is running, then open Settings again."
};

pub(crate) const HOTKEYS_PENDING: &str = if cfg!(target_os = "macos") {
    "Restart gram to register saved shortcuts. If a shortcut is in use, choose another chord."
} else {
    "Your system does not use these shortcuts yet. Apply rewrites gram's own Hyprland file (hypr/gram.lua) and reloads Hyprland."
};

pub(crate) const APPLY_HOTKEYS_LABEL: &str = if cfg!(target_os = "macos") {
    "Apply shortcuts"
} else {
    "Apply to Hyprland"
};

/// What a user types to build a report. On macOS, gram is inside its app bundle.
pub(crate) const REPORT_COMMAND: &str = if cfg!(target_os = "macos") {
    "/Applications/gram.app/Contents/MacOS/gram report"
} else {
    "gram report"
};

pub(crate) const APP_ID_PLACEHOLDER: &str = if cfg!(target_os = "macos") {
    "Bundle ID, such as com.apple.Notes"
} else {
    "App class, such as org.keepassxc.KeePassXC"
};

pub(crate) const APP_ID_EMPTY: &str = if cfg!(target_os = "macos") {
    "A bundle ID cannot be empty."
} else {
    "An app class cannot be empty."
};

pub(crate) const APP_ID_MULTILINE: &str = if cfg!(target_os = "macos") {
    "A bundle ID is one line of text."
} else {
    "An app class is one line of text."
};

#[cfg(not(feature = "local-only"))]
pub(crate) const NO_SECRET_STORE_PROMPT: &str = if cfg!(target_os = "macos") {
    "No system Keychain is available. Save this key in a file only you can read?"
} else {
    "No system keyring is available. Save this key in a file only you can read?"
};

pub(crate) const REWRITE_NEXT_HINT: &str = if cfg!(target_os = "macos") {
    "Shift+Return next  ·  Tab Tone  ·  Esc"
} else {
    "Shift+Enter next  ·  Tab Tone  ·  Esc"
};

pub(crate) const REWRITE_STREAMING_HINT: &str = "Tab next Tone  ·  Esc close";

pub(crate) const REWRITE_READY_HINT: &str = if cfg!(target_os = "macos") {
    "Return replace  ·  Tab Tone  ·  Esc"
} else {
    "Enter replace  ·  Tab Tone  ·  Esc"
};

pub(crate) const CONSENT_DOWNLOAD_HINT: &str = if cfg!(target_os = "macos") {
    "Return download  ·  Esc cancel"
} else {
    "Enter download  ·  Esc cancel"
};

pub(crate) const ENTER_KEY_HINT: &str = if cfg!(target_os = "macos") {
    "Return"
} else {
    "Enter"
};

pub(crate) const UNDO_KEY_HINT: &str = if cfg!(target_os = "macos") {
    "Cmd+Z"
} else {
    "Ctrl+Z"
};

#[cfg(not(target_os = "macos"))]
mod linux {
    use std::sync::OnceLock;

    fn any_gtk_setting(mut check: impl FnMut(&str, &str) -> bool) -> bool {
        let Some(home) = std::env::var_os("HOME") else {
            return false;
        };
        let config_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(home).join(".config"));
        for sub in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(content) = std::fs::read_to_string(config_dir.join(sub))
                && content.lines().any(|line| {
                    line.trim()
                        .split_once('=')
                        .is_some_and(|(key, val)| check(key.trim(), val.trim()))
                })
            {
                return true;
            }
        }
        false
    }

    pub(super) fn gtk_reduced_motion() -> bool {
        static REDUCED: OnceLock<bool> = OnceLock::new();
        *REDUCED.get_or_init(|| {
            any_gtk_setting(|key, val| {
                key == "gtk-enable-animations" && (val == "0" || val.eq_ignore_ascii_case("false"))
            })
        })
    }

    pub(super) fn gtk_high_contrast() -> bool {
        static HIGH_CONTRAST: OnceLock<bool> = OnceLock::new();
        *HIGH_CONTRAST.get_or_init(|| {
            any_gtk_setting(|key, val| {
                key == "gtk-theme-name" && val.to_ascii_lowercase().contains("highcontrast")
            })
        })
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2::{MainThreadMarker, class, msg_send, runtime::AnyObject};
    use objc2_app_kit::NSScreen;
    use objc2_foundation::{NSRect, NSString};
    use rune::{Display, NativeDisplayId};

    use super::{ScreenArea, flip_appkit_rect};

    fn rect_array(rect: NSRect) -> [f64; 4] {
        [
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        ]
    }

    fn screen_id(screen: &NSScreen) -> u32 {
        // SAFETY: `screen` is a live `NSScreen` on the AppKit main thread; `deviceDescription`
        // returns an `NSDictionary`, and messaging a possibly-nil `NSNumber` with
        // `unsignedIntValue` returns 0 in Objective-C.
        unsafe {
            let description: *mut AnyObject = msg_send![screen, deviceDescription];
            let key = NSString::from_str("NSScreenNumber");
            let number: *mut AnyObject = msg_send![description, objectForKey: &*key];
            msg_send![number, unsignedIntValue]
        }
    }

    /// Snapshot every `NSScreen`'s full frame and `visibleFrame` work area in top-down points.
    pub(super) fn query_screens(displays: &[Display]) -> Vec<ScreenArea> {
        let Some(mtm) = MainThreadMarker::new() else {
            return Vec::new();
        };
        let screens = NSScreen::screens(mtm);
        let Some(primary) = screens.iter().next() else {
            return Vec::new();
        };
        let primary_height = primary.frame().size.height;
        screens
            .iter()
            .enumerate()
            .map(|(index, screen)| {
                let cg_id = screen_id(&screen);
                let frame = flip_appkit_rect(primary_height, rect_array(screen.frame()));
                let flipped_visible =
                    flip_appkit_rect(primary_height, rect_array(screen.visibleFrame()));
                let work_area = if flipped_visible.width > 0.0 && flipped_visible.height > 0.0 {
                    flipped_visible
                } else {
                    frame
                };
                let matched = (cg_id != 0).then(|| {
                    displays
                        .iter()
                        .find(|display| display.native_id() == Some(NativeDisplayId::MacOS(cg_id)))
                });
                let id = matched.flatten().and_then(|display| display.id.clone());
                ScreenArea {
                    id,
                    native_macos_id: (cg_id != 0).then_some(cg_id),
                    frame,
                    work_area,
                    primary: index == 0,
                }
            })
            .collect()
    }

    /// Reads `[NSWorkspace sharedWorkspace].accessibilityDisplayShouldReduceMotion`.
    pub(super) fn reduced_motion() -> bool {
        // SAFETY: `NSWorkspace`'s shared instance lives for the process and
        // `accessibilityDisplayShouldReduceMotion` returns an Objective-C `BOOL`.
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let reduced: objc2::runtime::Bool =
                msg_send![workspace, accessibilityDisplayShouldReduceMotion];
            reduced.as_bool()
        }
    }

    /// Reads `[NSWorkspace sharedWorkspace].accessibilityDisplayShouldIncreaseContrast`.
    pub(super) fn increased_contrast() -> bool {
        // SAFETY: `NSWorkspace`'s shared instance lives for the process and
        // `accessibilityDisplayShouldIncreaseContrast` returns an Objective-C `BOOL`.
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let increased: objc2::runtime::Bool =
                msg_send![workspace, accessibilityDisplayShouldIncreaseContrast];
            increased.as_bool()
        }
    }
}

#[cfg(test)]
mod tests {
    use gram_core::{
        CardKind, Chord, CorrectionError, RewriteCard, SurfaceError, SurfaceFrame, SurfacePlacement,
    };
    use rune::Display;

    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn appkit_rects_flip_across_primary_stacked_and_side_displays() {
        let primary_height = 982.0;

        // Primary MacBook display: 38 pt notch menu bar, 80 pt bottom Dock.
        let primary_frame = flip_appkit_rect(primary_height, [0.0, 0.0, 1512.0, 982.0]);
        let primary_work = flip_appkit_rect(primary_height, [0.0, 80.0, 1512.0, 864.0]);
        assert_eq!(primary_frame, rect(0.0, 0.0, 1512.0, 982.0));
        assert_eq!(primary_work, rect(0.0, 38.0, 1512.0, 864.0));

        // Left-side Dock (70 pt wide) and 25 pt menu bar.
        let left_dock_work = flip_appkit_rect(primary_height, [70.0, 0.0, 1442.0, 957.0]);
        assert_eq!(left_dock_work, rect(70.0, 25.0, 1442.0, 957.0));

        // Secondary display to the right, aligned higher by 100 pt, with a 25 pt menu bar.
        let right_frame = flip_appkit_rect(primary_height, [1512.0, 2.0, 1920.0, 1080.0]);
        let right_work = flip_appkit_rect(primary_height, [1512.0, 2.0, 1920.0, 1055.0]);
        assert_eq!(right_frame, rect(1512.0, -100.0, 1920.0, 1080.0));
        assert_eq!(right_work, rect(1512.0, -75.0, 1920.0, 1055.0));

        // Secondary display stacked below primary (AppKit y = -1080).
        let below_frame = flip_appkit_rect(primary_height, [0.0, -1080.0, 1920.0, 1080.0]);
        let below_work = flip_appkit_rect(primary_height, [0.0, -1080.0, 1920.0, 1055.0]);
        assert_eq!(below_frame, rect(0.0, 982.0, 1920.0, 1080.0));
        assert_eq!(below_work, rect(0.0, 1007.0, 1920.0, 1055.0));

        // Secondary display stacked above primary (AppKit y = 982) and left (AppKit x = -1920).
        let above_left_frame = flip_appkit_rect(primary_height, [-1920.0, 982.0, 1920.0, 1080.0]);
        assert_eq!(above_left_frame, rect(-1920.0, -1080.0, 1920.0, 1080.0));
    }

    #[test]
    fn macos_overlay_origin_accounts_for_menu_bar_dock_and_multiple_screens() {
        let screens = [
            ScreenArea {
                id: None,
                native_macos_id: Some(1),
                frame: rect(0.0, 0.0, 1512.0, 982.0),
                work_area: rect(70.0, 38.0, 1442.0, 864.0),
                primary: true,
            },
            ScreenArea {
                id: None,
                native_macos_id: Some(2),
                frame: rect(1512.0, -100.0, 1920.0, 1080.0),
                work_area: rect(1512.0, -75.0, 1920.0, 1055.0),
                primary: false,
            },
        ];

        // Primary display with menu bar + left Dock: origin must be the full screen frame (0, 0),
        // not work_area (70, 38), because Rune's overlay_rect_on offsets from screen.frame().
        let (target, origin) = resolve_overlay_target(&[], &screens, screens[0].work_area, true);
        assert_eq!(target, DisplayTarget::Native(NativeDisplayId::MacOS(1)));
        assert_eq!(origin, (0.0, 0.0));

        // Secondary display with negative top-down y: origin is (1512, -100), not (1512, -75).
        let (target, origin) = resolve_overlay_target(&[], &screens, screens[1].work_area, true);
        assert_eq!(target, DisplayTarget::Native(NativeDisplayId::MacOS(2)));
        assert_eq!(origin, (1512.0, -100.0));

        // Verify the round-trip back to AppKit coordinates matches Rune's overlay_rect_on formula.
        let primary_height = 982.0;
        let appkit_screen2_origin_y = primary_height - (-100.0) - 1080.0; // 2.0
        let global_surface_y = -75.0; // right below screen 2's 25 pt menu bar
        let surface_h = 22.0;
        let local_y = (global_surface_y - origin.1) as f32; // 25.0
        let appkit_ns_y = appkit_screen2_origin_y + 1080.0 - f64::from(local_y) - surface_h;
        assert_eq!(appkit_ns_y + surface_h, primary_height - global_surface_y);
    }

    #[test]
    fn linux_overlay_origin_stays_anchored_to_work_area() {
        let displays = [
            Display {
                id: None,
                name: None,
                position: (0, 0),
                size: (1536, 864),
                scale: 1.0,
                primary: true,
            },
            Display {
                id: None,
                name: None,
                position: (1536, 0),
                size: (1920, 1080),
                scale: 1.0,
                primary: false,
            },
        ];
        let work_area = rect(1536.0, 26.0, 1920.0, 1054.0);
        let (_, origin) = resolve_overlay_target(&displays, &[], work_area, false);
        assert_eq!(origin, (1536.0, 26.0));
    }

    #[test]
    fn primary_area_uses_macos_work_area_when_available() {
        let displays = [Display {
            id: None,
            name: None,
            position: (0, 0),
            size: (1512, 982),
            scale: 1.0,
            primary: true,
        }];
        let screens = [ScreenArea {
            id: None,
            native_macos_id: Some(1),
            frame: rect(0.0, 0.0, 1512.0, 982.0),
            work_area: rect(0.0, 38.0, 1512.0, 864.0),
            primary: true,
        }];

        assert_eq!(
            primary_area_for(&displays, &screens, true),
            rect(0.0, 38.0, 1512.0, 864.0)
        );
        assert_eq!(
            primary_area_for(&displays, &screens, false),
            rect(0.0, 0.0, 1512.0, 982.0)
        );
    }

    #[test]
    fn mac_layout_labels_keep_the_physical_chord_and_protect_cancel() {
        let period = Chord::parse("Ctrl+.").unwrap();
        assert_eq!(mac_chord_label(&period, "V"), "Ctrl+V");
        assert_eq!(period.to_string(), "Ctrl+.");

        // On Dvorak, the key at the US E position types a period.
        for (physical, keycap) in [("Cmd+E", "."), ("Cmd+.", "V")] {
            let chord = Chord::parse(physical).unwrap();
            let label = mac_chord_label(&chord, keycap);
            assert_eq!(
                check_shortcut(crate::MAC_POLICY, &chord, &label),
                Err(ChordError::Reserved("cancelling"))
            );
        }
    }

    #[test]
    fn macos_string_helpers_format_chords_and_hints_without_changing_linux() {
        let chord = Chord::parse("Super+Alt+.").unwrap();
        assert_eq!(format_chord_for(&chord, true), "Cmd+Option+.");
        assert_eq!(format_chord_for(&chord, false), "Super+Alt+.");

        assert_eq!(format_key_hint_for("Enter", true), "Return");
        assert_eq!(format_key_hint_for("Esc", true), "Esc");
        assert_eq!(format_key_hint_for("Shift+Enter", true), "Shift+Return");
        assert_eq!(format_key_hint_for("Ctrl+Alt+.", true), "Ctrl+Option+.");
        assert_eq!(format_key_hint_for("Enter", false), "Enter");
        assert_eq!(format_key_hint_for("Super+Code:60", true), "Super+Code:60");

        let plain = Chord::parse("A").unwrap();
        assert_eq!(
            format_chord_error_for(&plain, ChordError::NeedsModifier, true),
            "A: hold Cmd, Ctrl or Option with the key."
        );
        assert_eq!(
            format_chord_error_for(&plain, ChordError::NeedsModifier, false),
            "A: hold Super, Ctrl or Alt with the key."
        );

        let placement = SurfacePlacement::for_work_area(rect(0.0, 38.0, 1512.0, 864.0)).unwrap();
        let error_state = SurfaceState::Error {
            error: SurfaceError::Correction(CorrectionError::Unavailable),
            hotkey: Some("Ctrl+Alt+.".into()),
            placement: Some(placement),
        };
        assert_eq!(
            surface_capsule_label_for(&error_state, true).as_deref(),
            Some("Correction engine unavailable · Ctrl+Option+. retry")
        );
        assert_eq!(
            surface_capsule_label_for(&error_state, false).as_deref(),
            Some("Correction engine unavailable · Ctrl+Alt+. retry")
        );

        // Keep RewriteCard referenced so unused-import lints stay happy across cfgs.
        let _ = RewriteCard {
            frame: SurfaceFrame::new(),
            kind: CardKind::Preview,
            rect: rect(0.0, 0.0, 100.0, 100.0),
            text: String::new(),
            page: 1,
            pages: 1,
            tone: gram_core::Tone::Concise,
            capped: false,
            catches_keys: true,
        };
    }
}
