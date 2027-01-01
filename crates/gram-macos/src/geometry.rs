//! Field geometry, display work areas and the notice anchor, in the coordinates gram's
//! surfaces use.
//!
//! gram places surfaces in global points with the origin at the top left of the primary
//! screen and y growing down. Accessibility (`AXPosition`, `AXSize`, `AXBoundsForRange`)
//! and the window server (`CGWindowListCopyWindowInfo`) already report rectangles that
//! way. AppKit's `NSScreen.frame` and `visibleFrame` put the origin at the bottom left with
//! y growing up, so screens go through [`ScreenRect::from_appkit`], the same conversion
//! `gram-shell` uses. Points do not change with a display's backing scale, so a Retina
//! screen next to a 1x screen needs no scale factor here.
//!
//! The math is pure so every case runs in unit tests on Linux and on the `macos-15`
//! runner. [`locate`] and [`notice_anchor`] measure through the [`AxBackend`] seam.

use gram_core::platform::{
    FieldGeometry, FieldId, LocateTarget, PlatformError, PlatformResult, ScreenRect,
};

use crate::{
    adapter::{AttrResult, AxBackend, MacAdapter, Utf16Range},
    offsets,
};

/// One `NSScreen` as AppKit reports it: `[x, y, width, height]`, bottom-up points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AppKitScreen {
    pub frame: [f64; 4],
    pub visible_frame: [f64; 4],
}

/// One display in gram's coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub frame: ScreenRect,
    /// `frame` without the menu bar and the Dock (`NSScreen.visibleFrame`).
    pub work_area: ScreenRect,
}

/// The display layout. `screens[0]` is the primary display, whose top left corner is the
/// origin.
#[derive(Clone, Debug, PartialEq)]
pub struct Displays {
    pub screens: Vec<Screen>,
    /// The screen that holds keyboard focus (`NSScreen.mainScreen`).
    pub focused: usize,
}

impl Displays {
    /// Convert `NSScreen.screens` (primary first) and the index of `NSScreen.mainScreen`.
    /// `None` when there is no screen with a size.
    pub fn from_appkit(screens: &[AppKitScreen], focused: Option<usize>) -> Option<Self> {
        let primary_height = screens.first()?.frame[3];
        // Keep `focused` pointing at the same screen when broken ones are dropped.
        let mut kept_focused = None;
        let mut kept = Vec::new();
        for (index, screen) in screens.iter().enumerate() {
            let Some(frame) = usable(ScreenRect::from_appkit(primary_height, screen.frame)) else {
                continue;
            };
            // A screen with no visible frame still holds surfaces in its frame.
            let work_area = usable(ScreenRect::from_appkit(
                primary_height,
                screen.visible_frame,
            ))
            .and_then(|visible| visible.intersection(frame))
            .unwrap_or(frame);
            if focused == Some(index) {
                kept_focused = Some(kept.len());
            }
            kept.push(Screen { frame, work_area });
        }
        Self::new(kept, kept_focused)
    }

    /// Display frames from Core Graphics (`CGDisplayBounds`, already top-down), primary
    /// first. Without AppKit the menu bar and the Dock are unknown, so each work area is
    /// the whole frame.
    pub fn from_frames(frames: &[ScreenRect]) -> Option<Self> {
        let screens = frames
            .iter()
            .filter_map(|frame| usable(*frame))
            .map(|frame| Screen {
                frame,
                work_area: frame,
            })
            .collect();
        Self::new(screens, None)
    }

    fn new(screens: Vec<Screen>, focused: Option<usize>) -> Option<Self> {
        if screens.is_empty() {
            return None;
        }
        let focused = focused.filter(|index| *index < screens.len()).unwrap_or(0);
        Some(Self { screens, focused })
    }

    /// The screen whose work area holds most of `anchor`. Without an anchor on any work
    /// area, the screen holding most of `window`, then the focused screen.
    fn screen_for(&self, anchor: Option<ScreenRect>, window: ScreenRect) -> Screen {
        let most = |rect: Option<ScreenRect>, area: fn(&Screen) -> ScreenRect| {
            let overlap = |screen: &Screen| {
                rect.and_then(|rect| rect.intersection(area(screen)))
                    .map_or(0.0, |part| part.width * part.height)
            };
            self.screens
                .iter()
                .filter(|screen| overlap(screen) > 0.0)
                .max_by(|a, b| overlap(a).total_cmp(&overlap(b)))
                .copied()
        };
        most(anchor, |screen| screen.work_area)
            .or_else(|| most(Some(window), |screen| screen.frame))
            .unwrap_or(self.screens[self.focused])
    }
}

/// What locate measured, in gram's coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub window: ScreenRect,
    pub bounds: Option<ScreenRect>,
    pub caret: Option<ScreenRect>,
}

/// Build the geometry gram places surfaces against.
///
/// `visible_bounds` is the part of the field (or of the caret without field bounds) inside
/// its window and its screen's work area, and `None` when none of it is. With neither, it
/// is the window's visible part, so a visible field still has something to anchor to.
pub fn resolve(measured: Measured, displays: &Displays) -> FieldGeometry {
    let anchor = measured.bounds.or(measured.caret);
    let clipped = anchor
        .unwrap_or(measured.window)
        .intersection(measured.window);
    let screen = displays.screen_for(anchor.and(clipped), measured.window);
    FieldGeometry {
        bounds: measured.bounds,
        visible_bounds: clipped.and_then(|rect| rect.intersection(screen.work_area)),
        caret: measured.caret,
        window: measured.window,
        work_area: screen.work_area,
    }
}

/// The focused window and the work area of the screen holding most of it. With no window,
/// the focused screen's work area for both.
pub fn anchor_for(window: Option<ScreenRect>, displays: &Displays) -> (ScreenRect, ScreenRect) {
    match window {
        Some(window) => (window, displays.screen_for(None, window).work_area),
        None => {
            let area = displays.screens[displays.focused].work_area;
            (area, area)
        }
    }
}

/// Some apps answer with an empty or nonsense rectangle instead of an error.
pub fn usable(rect: ScreenRect) -> Option<ScreenRect> {
    let finite = [rect.x, rect.y, rect.width, rect.height]
        .iter()
        .all(|value| value.is_finite());
    (finite && rect.width > 0.0 && rect.height > 0.0).then_some(rect)
}

/// A 1 point wide caret at `x` on `line`. Empty ranges often come back zero wide, and some
/// apps make them as wide as a character.
pub fn caret_at(x: f64, line: ScreenRect) -> Option<ScreenRect> {
    let caret = ScreenRect {
        x,
        y: line.y,
        width: 1.0,
        height: line.height,
    };
    usable(caret)
}

/// A tall editor may leave no room beside its bounds, so the core wants its caret too.
/// The same rule the Linux adapter uses for native toolkits.
pub fn wants_caret(bounds: ScreenRect, window: ScreenRect) -> bool {
    bounds.height * 3.0 >= window.height
}

fn rect_result(result: AttrResult<ScreenRect>) -> PlatformResult<Option<ScreenRect>> {
    match result {
        AttrResult::Value(rect) => Ok(usable(rect)),
        AttrResult::Missing | AttrResult::Error => Ok(None),
        AttrResult::Denied => Err(PlatformError::AccessDenied),
    }
}

/// Measure `field` only while it is focused, editable and not secure.
///
/// Reads geometry attributes only, except for [`LocateTarget::Range`], which reads the
/// text to turn its UTF-8 range into the UTF-16 range Accessibility expects, and the caret,
/// which reads the selection. Focus is checked again after measuring, so a field that lost
/// focus meanwhile reports [`PlatformError::Changed`].
pub(crate) fn locate<B: AxBackend>(
    adapter: &MacAdapter<B>,
    field: &FieldId,
    requested: LocateTarget,
) -> PlatformResult<FieldGeometry> {
    let backend = adapter.backend();
    let target = adapter.target_for(field)?;
    let verified = adapter.verify_writable(&target)?;
    let element = verified.element;

    let window = match backend.window(element) {
        AttrResult::Value(window) => rect_result(backend.frame(&window))?,
        AttrResult::Missing | AttrResult::Error => None,
        AttrResult::Denied => return Err(PlatformError::AccessDenied),
    }
    .or_else(|| backend.front_window_bounds(target.pid).and_then(usable))
    .ok_or(PlatformError::Unavailable)?;

    let range_fallback = verified.web_editor && matches!(&requested, LocateTarget::Range(_));
    let (mut bounds, wants_caret_for_bounds) = match requested {
        LocateTarget::Field => {
            let bounds = rect_result(backend.frame(element))?;
            (bounds, bounds.is_some_and(|b| wants_caret(b, window)))
        }
        LocateTarget::Range(range) => {
            let text = match backend.value_string(element) {
                AttrResult::Value(text) => text,
                AttrResult::Missing => String::new(),
                AttrResult::Denied => return Err(PlatformError::AccessDenied),
                AttrResult::Error => return Err(PlatformError::Unavailable),
            };
            let (location, length) = offsets::bytes_to_cf_range(&text, range)?;
            let bounds =
                rect_result(backend.bounds_for_range(element, Utf16Range { location, length }))?;
            (bounds, false)
        }
    };
    let caret = if bounds.is_none() || wants_caret_for_bounds {
        measure_caret(backend, element, bounds)?
    } else {
        None
    };
    if range_fallback && bounds.is_none() && caret.is_none() {
        // A web editor can have a valid frame but no range or caret geometry.
        bounds = rect_result(backend.frame(element))?;
    }

    let displays = backend.displays().ok_or(PlatformError::Unavailable)?;
    let geometry = resolve(
        Measured {
            window,
            bounds,
            caret,
        },
        &displays,
    );
    adapter.verify_writable(&target)?;
    Ok(geometry)
}

/// The caret at the end of the selection, from `AXBoundsForRange`. Apps differ on empty
/// ranges, so try the empty range, then the character after the caret (its left edge),
/// then the character before it (its right edge).
fn measure_caret<B: AxBackend>(
    backend: &B,
    element: &B::Element,
    field: Option<ScreenRect>,
) -> PlatformResult<Option<ScreenRect>> {
    let selection = match backend.selected_text_range(element) {
        AttrResult::Value(selection) => selection,
        AttrResult::Missing | AttrResult::Error => return Ok(None),
        AttrResult::Denied => return Err(PlatformError::AccessDenied),
    };
    let Some(at) = selection
        .location
        .checked_add(selection.length)
        .filter(|at| *at >= 0)
    else {
        return Ok(None);
    };
    let measure = |location: isize, length: isize| match backend
        .bounds_for_range(element, Utf16Range { location, length })
    {
        AttrResult::Value(rect) => Ok(Some(rect)),
        AttrResult::Missing | AttrResult::Error => Ok(None),
        AttrResult::Denied => Err(PlatformError::AccessDenied),
    };
    if let Some(caret) = measure(at, 0)?.and_then(|line| caret_at(line.x, line)) {
        // AX can put a first-line insertion point immediately above the
        // editor. Use the preceding glyph only when its right edge confirms
        // the same insertion point on the top line, without guessing an offset.
        if selection.length == 0
            && at > 0
            && let Some(field) = field
            && caret.bottom() == field.y
            && caret.right() <= field.right()
            && let Some(previous) = measure(at - 1, 1)?.and_then(usable)
            && previous.x >= field.x
            && previous.right() == caret.x
            && previous.y == field.y
            && previous.height == caret.height
            && previous.bottom() <= field.bottom()
        {
            return Ok(caret_at(previous.right(), previous));
        }
        return Ok(Some(caret));
    }
    if let Some(next) = measure(at, 1)?.and_then(usable) {
        return Ok(caret_at(next.x, next));
    }
    if at > 0
        && let Some(previous) = measure(at - 1, 1)?.and_then(usable)
    {
        return Ok(caret_at(previous.right(), previous));
    }
    Ok(None)
}

/// The frontmost app's front window and its screen's work area, from the window server.
///
/// Makes no Accessibility call, so a notice for a Blocklisted app never talks to it.
pub(crate) fn notice_anchor<B: AxBackend>(
    adapter: &MacAdapter<B>,
) -> PlatformResult<(ScreenRect, ScreenRect)> {
    let backend = adapter.backend();
    let displays = backend.displays().ok_or(PlatformError::Unavailable)?;
    let window = backend
        .frontmost_app()
        .filter(|app| app.pid > 0)
        .and_then(|app| backend.front_window_bounds(app.pid))
        .and_then(usable);
    Ok(anchor_for(window, &displays))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    /// A 1512x982 point Retina laptop (2x backing scale) as the primary display, with a
    /// 37 point menu bar and an 80 point Dock at the bottom, and a 1920x1080 point external
    /// display (1x backing scale) to its right whose top sits 100 points higher. AppKit
    /// reports both bottom-up.
    fn laptop_and_external() -> Vec<AppKitScreen> {
        vec![
            AppKitScreen {
                frame: [0.0, 0.0, 1512.0, 982.0],
                visible_frame: [0.0, 80.0, 1512.0, 865.0],
            },
            AppKitScreen {
                // Top at AppKit y = 2 + 1080 = 1082, which is 100 points above 982.
                frame: [1512.0, 2.0, 1920.0, 1080.0],
                // A menu bar on every display (25 points here).
                visible_frame: [1512.0, 2.0, 1920.0, 1055.0],
            },
        ]
    }

    fn displays() -> Displays {
        Displays::from_appkit(&laptop_and_external(), Some(0)).unwrap()
    }

    #[test]
    fn appkit_screens_flip_into_top_down_points_with_menu_bar_and_dock_removed() {
        let displays = displays();
        let [laptop, external] = displays.screens[..] else {
            panic!("two screens");
        };
        assert_eq!(laptop.frame, rect(0.0, 0.0, 1512.0, 982.0));
        // Below the 37 point menu bar and above the 80 point Dock.
        assert_eq!(laptop.work_area, rect(0.0, 37.0, 1512.0, 865.0));
        assert_eq!(laptop.work_area.bottom(), 982.0 - 80.0);
        // The external display starts 100 points above the primary: negative y.
        assert_eq!(external.frame, rect(1512.0, -100.0, 1920.0, 1080.0));
        assert_eq!(external.work_area, rect(1512.0, -75.0, 1920.0, 1055.0));
    }

    #[test]
    fn displays_above_left_and_below_the_primary_flip_around_the_primary_height() {
        let screens = [
            AppKitScreen {
                frame: [0.0, 0.0, 1512.0, 982.0],
                visible_frame: [0.0, 0.0, 1512.0, 945.0],
            },
            // Directly above the primary.
            AppKitScreen {
                frame: [0.0, 982.0, 2560.0, 1440.0],
                visible_frame: [0.0, 982.0, 2560.0, 1415.0],
            },
            // Left of the primary, Dock on its left edge.
            AppKitScreen {
                frame: [-1920.0, 0.0, 1920.0, 1080.0],
                visible_frame: [-1850.0, 0.0, 1850.0, 1055.0],
            },
            // Below the primary.
            AppKitScreen {
                frame: [0.0, -1080.0, 1920.0, 1080.0],
                visible_frame: [0.0, -1080.0, 1920.0, 1055.0],
            },
        ];
        let displays = Displays::from_appkit(&screens, None).unwrap();
        let frames: Vec<_> = displays.screens.iter().map(|s| s.frame).collect();
        assert_eq!(
            frames,
            [
                rect(0.0, 0.0, 1512.0, 982.0),
                rect(0.0, -1440.0, 2560.0, 1440.0),
                rect(-1920.0, -98.0, 1920.0, 1080.0),
                rect(0.0, 982.0, 1920.0, 1080.0),
            ]
        );
        assert_eq!(
            displays.screens[2].work_area,
            rect(-1850.0, -73.0, 1850.0, 1055.0)
        );
        // No focused screen given: the primary.
        assert_eq!(displays.focused, 0);
    }

    #[test]
    fn empty_or_broken_screens_are_dropped_and_a_missing_visible_frame_uses_the_frame() {
        assert_eq!(Displays::from_appkit(&[], None), None);
        let screens = [
            AppKitScreen {
                frame: [0.0, 0.0, 1440.0, 900.0],
                visible_frame: [0.0, 0.0, 0.0, 0.0],
            },
            AppKitScreen {
                frame: [1440.0, 0.0, f64::NAN, 900.0],
                visible_frame: [1440.0, 0.0, 1440.0, 900.0],
            },
        ];
        let displays = Displays::from_appkit(&screens, Some(7)).unwrap();
        assert_eq!(displays.screens.len(), 1);
        assert_eq!(displays.screens[0].work_area, rect(0.0, 0.0, 1440.0, 900.0));
        assert_eq!(displays.focused, 0);
    }

    #[test]
    fn the_focused_screen_survives_dropping_a_broken_screen_before_it() {
        let mut screens = laptop_and_external();
        screens.insert(
            1,
            AppKitScreen {
                frame: [0.0, 0.0, f64::NAN, 10.0],
                visible_frame: [0.0, 0.0, 0.0, 0.0],
            },
        );
        // `NSScreen.mainScreen` is the external display, third in AppKit's list.
        let displays = Displays::from_appkit(&screens, Some(2)).unwrap();
        assert_eq!(displays.screens.len(), 2);
        assert_eq!(displays.focused, 1);
        assert_eq!(
            displays.screens[1].frame,
            rect(1512.0, -100.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn core_graphics_frames_are_already_top_down_and_fill_their_work_area() {
        let displays = Displays::from_frames(&[
            rect(0.0, 0.0, 1512.0, 982.0),
            rect(1512.0, -100.0, 1920.0, 1080.0),
        ])
        .unwrap();
        assert_eq!(
            displays.screens[1].frame,
            rect(1512.0, -100.0, 1920.0, 1080.0)
        );
        assert_eq!(displays.screens[1].work_area, displays.screens[1].frame);
        assert_eq!(Displays::from_frames(&[]), None);
    }

    #[test]
    fn a_field_on_the_1x_external_display_keeps_its_points_and_gets_that_work_area() {
        // Accessibility reports top-down points on every display; no scale is applied.
        let window = rect(1600.0, -60.0, 1200.0, 800.0);
        let bounds = rect(1700.0, 600.0, 600.0, 30.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: Some(bounds),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(geometry.bounds, Some(bounds));
        assert_eq!(geometry.visible_bounds, Some(bounds));
        assert_eq!(geometry.window, window);
        assert_eq!(geometry.work_area, rect(1512.0, -75.0, 1920.0, 1055.0));
    }

    #[test]
    fn a_field_on_the_retina_primary_gets_the_work_area_between_menu_bar_and_dock() {
        let window = rect(100.0, 37.0, 1000.0, 700.0);
        let bounds = rect(120.0, 650.0, 900.0, 60.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: Some(bounds),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(geometry.work_area, rect(0.0, 37.0, 1512.0, 865.0));
        assert_eq!(geometry.visible_bounds, Some(bounds));
    }

    #[test]
    fn a_window_across_two_displays_places_surfaces_on_the_one_holding_most_of_the_field() {
        // The window is mostly on the laptop, the field mostly on the external display.
        let window = rect(400.0, 100.0, 1400.0, 600.0);
        let bounds = rect(1400.0, 400.0, 300.0, 30.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: Some(bounds),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(geometry.work_area, displays().screens[1].work_area);
        // The part on that display, as on Linux.
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(1512.0, 400.0, 188.0, 30.0))
        );
    }

    #[test]
    fn a_field_under_the_menu_bar_or_dock_reports_only_its_part_in_the_work_area() {
        // A full-height window: its bottom field runs under the Dock.
        let window = rect(0.0, 0.0, 1512.0, 982.0);
        let bounds = rect(10.0, 880.0, 500.0, 60.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: Some(bounds),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(geometry.bounds, Some(bounds));
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(10.0, 880.0, 500.0, 22.0))
        );

        // Wholly under the Dock: hidden.
        let hidden = resolve(
            Measured {
                window,
                bounds: Some(rect(10.0, 920.0, 500.0, 40.0)),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(hidden.visible_bounds, None);
        assert_eq!(hidden.work_area, displays().screens[0].work_area);
    }

    #[test]
    fn a_field_scrolled_out_of_its_window_is_hidden() {
        let window = rect(100.0, 100.0, 800.0, 400.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: Some(rect(120.0, 700.0, 300.0, 30.0)),
                caret: None,
            },
            &displays(),
        );
        assert_eq!(geometry.visible_bounds, None);
        assert_eq!(geometry.work_area, displays().screens[0].work_area);
    }

    #[test]
    fn without_bounds_the_caret_anchors_and_without_either_the_window_does() {
        let window = rect(100.0, 100.0, 800.0, 400.0);
        let caret = rect(300.0, 200.0, 1.0, 18.0);
        let geometry = resolve(
            Measured {
                window,
                bounds: None,
                caret: Some(caret),
            },
            &displays(),
        );
        assert_eq!(geometry.visible_bounds, Some(caret));
        assert_eq!(geometry.caret, Some(caret));

        let neither = resolve(
            Measured {
                window,
                bounds: None,
                caret: None,
            },
            &displays(),
        );
        assert_eq!(neither.visible_bounds, Some(window));
    }

    #[test]
    fn notice_anchor_uses_the_window_screen_or_the_focused_screen_without_a_window() {
        let displays = Displays::from_appkit(&laptop_and_external(), Some(1)).unwrap();
        let window = rect(200.0, 100.0, 800.0, 500.0);
        assert_eq!(
            anchor_for(Some(window), &displays),
            (window, displays.screens[0].work_area)
        );
        // A window mostly on the external display.
        let window = rect(1300.0, 0.0, 1000.0, 500.0);
        assert_eq!(
            anchor_for(Some(window), &displays),
            (window, displays.screens[1].work_area)
        );
        // No window: the focused (external) screen's work area for both.
        let area = displays.screens[1].work_area;
        assert_eq!(anchor_for(None, &displays), (area, area));
    }

    #[test]
    fn a_window_off_every_screen_falls_back_to_the_focused_screen() {
        let window = rect(-9000.0, -9000.0, 100.0, 100.0);
        let (_, area) = anchor_for(Some(window), &displays());
        assert_eq!(area, displays().screens[0].work_area);
    }

    #[test]
    fn unusable_rectangles_and_carets() {
        assert_eq!(usable(rect(0.0, 0.0, 0.0, 10.0)), None);
        assert_eq!(usable(rect(0.0, 0.0, 10.0, -1.0)), None);
        assert_eq!(usable(rect(f64::INFINITY, 0.0, 10.0, 10.0)), None);
        assert_eq!(
            caret_at(40.0, rect(30.0, 10.0, 0.0, 16.0)),
            Some(rect(40.0, 10.0, 1.0, 16.0))
        );
        assert_eq!(caret_at(40.0, rect(30.0, 10.0, 0.0, 0.0)), None);
        assert!(wants_caret(
            rect(0.0, 0.0, 400.0, 300.0),
            rect(0.0, 0.0, 800.0, 600.0)
        ));
        assert!(!wants_caret(
            rect(0.0, 0.0, 400.0, 30.0),
            rect(0.0, 0.0, 800.0, 600.0)
        ));
    }
}
