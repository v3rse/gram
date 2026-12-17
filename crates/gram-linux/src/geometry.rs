//! Turns what the compositor and the app report into the geometry gram places
//! surfaces against. Pure, so every edge case has a test.

use gram_core::{
    SHADOW_MARGIN_SIDE, SurfacePlacement,
    platform::{FieldGeometry, ScreenRect},
};

use crate::hyprland::{Output, output_for};

/// What was measured, all in logical screen coordinates.
pub(crate) struct Measured<'a> {
    pub(crate) window: ScreenRect,
    pub(crate) window_output: i64,
    pub(crate) outputs: &'a [Output],
    pub(crate) bounds: Option<ScreenRect>,
    /// Measured when bounds are missing, corrected, or tall for the window.
    pub(crate) caret: Option<ScreenRect>,
    /// False when the app says the field is not on screen.
    pub(crate) showing: bool,
    /// Ancestors that cut the field off, such as a scroll pane.
    pub(crate) clips: &'a [ScreenRect],
}

/// `None` when no display can be found.
///
/// `visible_bounds` is `None` exactly when the field is out of sight, including
/// when the field has neither bounds nor a caret: then it is the window's own
/// visible part, so a visible field still has something to anchor to.
pub(crate) fn resolve(measured: Measured<'_>) -> Option<FieldGeometry> {
    let anchor = measured.bounds.or(measured.caret);
    // Cut away what the window and its scroll panes hide before choosing the
    // display, so a hidden part on one display never outweighs the visible part
    // on another.
    let mut clipped = measured
        .showing
        .then(|| anchor.unwrap_or(measured.window))
        .and_then(|rect| rect.intersection(measured.window));
    for clip in measured.clips {
        clipped = clipped.and_then(|rect| rect.intersection(*clip));
    }
    let output = output_for(
        measured.outputs,
        measured.window_output,
        anchor.and(clipped),
    )?;
    Some(FieldGeometry {
        bounds: measured.bounds,
        visible_bounds: clipped.and_then(|rect| rect.intersection(output.work_area)),
        caret: measured.caret,
        window: measured.window,
        work_area: output.work_area,
    })
}

/// A tall Qt editor can expose the whole editor but no character rectangle.
fn qt_editor_without_caret(geometry: FieldGeometry, qt: bool) -> bool {
    qt && geometry.bounds.is_some()
        && geometry.visible_bounds.is_some_and(|field| {
            geometry
                .window
                .intersection(geometry.work_area)
                .is_some_and(|usable| {
                    field.height > usable.height / 2.0
                        && geometry
                            .caret
                            .and_then(|caret| caret.intersection(field))
                            .is_none()
                })
        })
}

pub(crate) fn needs_pointer(geometry: FieldGeometry) -> bool {
    geometry.visible_bounds.is_some() && geometry.bounds.is_none() && geometry.caret.is_none()
}

pub(crate) fn placement(
    geometry: FieldGeometry,
    corrected_bounds: bool,
    qt: bool,
    pointer: Option<[f64; 2]>,
) -> Option<SurfacePlacement> {
    let field = geometry.visible_bounds?;
    let usable = geometry.window.intersection(geometry.work_area)?;
    let pointer = pointer.filter(|&[x, y]| contains(usable, x, y));
    let near = |anchor| SurfacePlacement::near_point(anchor, usable, geometry.work_area);

    if corrected_bounds
        && field.height <= usable.height / 2.0
        && let Some(caret) = geometry.caret.and_then(|caret| caret.intersection(field))
    {
        // Use the caret horizontally, but keep the entire field clear vertically.
        return near(ScreenRect {
            x: caret.x,
            width: caret.width,
            ..field
        })
        .or_else(|| SurfacePlacement::outside_field(geometry));
    }

    if qt_editor_without_caret(geometry, qt) {
        // Keep the entire editor clear. The gutter before the text is useful
        // even when a short header or footer has no room for Review.
        let gutter = ScreenRect {
            width: field.x - usable.x - SHADOW_MARGIN_SIDE,
            ..usable
        };
        let edge = ScreenRect {
            y: field.y,
            height: 1.0,
            ..gutter
        };
        let in_gutter = SurfacePlacement::outside_field(FieldGeometry {
            window: gutter,
            visible_bounds: Some(edge),
            // Preserve the display origin. Limit label growth and shadow to
            // the space before the editor.
            work_area: ScreenRect {
                width: field.x.floor() - geometry.work_area.x,
                ..geometry.work_area
            },
            ..geometry
        });
        let outside = SurfacePlacement::outside_field(geometry);
        return in_gutter
            .filter(|placement| placement.review_rect().is_some())
            .or_else(|| outside.filter(|placement| placement.review_rect().is_some()))
            .or(outside)
            .or(in_gutter);
    }

    if geometry.bounds.is_none()
        && geometry.caret.is_none()
        && let Some([x, y]) = pointer
    {
        // With no location from the app, leave room around the pointer for
        // the line the user may have clicked.
        let anchor = ScreenRect {
            x,
            y: y - 16.0,
            width: 1.0,
            height: 32.0,
        };
        return near(anchor).or_else(|| SurfacePlacement::for_field(geometry));
    }
    SurfacePlacement::for_field(geometry)
}

fn contains(rect: ScreenRect, x: f64, y: f64) -> bool {
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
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

    fn output(id: i64, x: f64, y: f64, width: f64, height: f64) -> Output {
        let bounds = rect(x, y, width, height);
        Output {
            id,
            scale: 1.0,
            bounds,
            // A 26 px bar at the top.
            work_area: rect(x, y + 26.0, width, height - 26.0),
        }
    }

    fn outputs() -> [Output; 2] {
        [
            output(0, 0.0, 0.0, 1000.0, 800.0),
            output(1, 1000.0, 0.0, 1000.0, 800.0),
        ]
    }

    fn measured<'a>(outputs: &'a [Output], window: ScreenRect) -> Measured<'a> {
        Measured {
            window,
            window_output: 0,
            outputs,
            bounds: None,
            caret: None,
            showing: true,
            clips: &[],
        }
    }

    #[test]
    fn a_hidden_field_with_nothing_to_anchor_to_stays_hidden() {
        let outputs = outputs();
        let hidden = resolve(Measured {
            showing: false,
            ..measured(&outputs, rect(100.0, 100.0, 400.0, 400.0))
        })
        .unwrap();
        assert_eq!(hidden.visible_bounds, None);
        assert_eq!(hidden.work_area, outputs[0].work_area);
    }

    #[test]
    fn a_visible_field_with_nothing_to_anchor_to_reports_its_window() {
        let outputs = outputs();
        let geometry = resolve(measured(&outputs, rect(100.0, 100.0, 400.0, 400.0))).unwrap();
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(100.0, 100.0, 400.0, 400.0))
        );
    }

    #[test]
    fn a_window_partly_under_the_bar_reports_only_the_part_in_the_work_area() {
        let outputs = outputs();
        let geometry = resolve(measured(&outputs, rect(100.0, 0.0, 400.0, 400.0))).unwrap();
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(100.0, 26.0, 400.0, 374.0))
        );
    }

    #[test]
    fn a_hidden_caret_stays_hidden() {
        let outputs = outputs();
        let geometry = resolve(Measured {
            caret: Some(rect(200.0, 200.0, 2.0, 18.0)),
            showing: false,
            ..measured(&outputs, rect(100.0, 100.0, 400.0, 400.0))
        })
        .unwrap();
        assert_eq!(geometry.visible_bounds, None);
    }

    #[test]
    fn the_display_is_chosen_after_clipping() {
        let outputs = outputs();
        // The field spans both displays, mostly the first. A scroll pane hides
        // all of the first display's part, so only the second display's part is
        // visible: the surfaces belong there.
        let geometry = resolve(Measured {
            bounds: Some(rect(700.0, 200.0, 400.0, 20.0)),
            clips: &[rect(1000.0, 100.0, 500.0, 400.0)],
            ..measured(&outputs, rect(600.0, 100.0, 900.0, 600.0))
        })
        .unwrap();
        assert_eq!(geometry.work_area, outputs[1].work_area);
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(1000.0, 200.0, 100.0, 20.0))
        );
    }

    #[test]
    fn the_window_edge_also_counts_as_clipping_when_choosing_the_display() {
        let outputs = outputs();
        // The app reports a field wider than its window; the window ends on the
        // second display, so that is where the visible part is.
        let geometry = resolve(Measured {
            bounds: Some(rect(0.0, 200.0, 1200.0, 20.0)),
            window_output: 1,
            ..measured(&outputs, rect(1000.0, 100.0, 400.0, 400.0))
        })
        .unwrap();
        assert_eq!(geometry.work_area, outputs[1].work_area);
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(1000.0, 200.0, 200.0, 20.0))
        );
    }

    #[test]
    fn a_fully_clipped_field_stays_hidden_on_the_windows_display() {
        let outputs = outputs();
        let geometry = resolve(Measured {
            bounds: Some(rect(1100.0, 200.0, 300.0, 20.0)),
            clips: &[rect(100.0, 100.0, 300.0, 300.0)],
            ..measured(&outputs, rect(100.0, 100.0, 1400.0, 400.0))
        })
        .unwrap();
        assert_eq!(geometry.visible_bounds, None);
        assert_eq!(geometry.work_area, outputs[0].work_area);
    }

    #[test]
    fn a_field_spanning_displays_picks_the_one_holding_more_of_its_visible_part() {
        let outputs = outputs();
        let geometry = resolve(Measured {
            bounds: Some(rect(900.0, 200.0, 300.0, 20.0)),
            ..measured(&outputs, rect(800.0, 100.0, 600.0, 400.0))
        })
        .unwrap();
        assert_eq!(geometry.work_area, outputs[1].work_area);
        assert_eq!(
            geometry.visible_bounds,
            Some(rect(1000.0, 200.0, 200.0, 20.0))
        );
    }

    #[test]
    fn corrected_qt5_filter_uses_caret_x_without_covering_the_field() {
        let outputs = outputs();
        let field = rect(25.0, 102.0, 248.0, 22.0);
        let caret = rect(142.0, 105.0, 1.0, 14.0);
        let geometry = resolve(Measured {
            bounds: Some(field),
            caret: Some(caret),
            ..measured(&outputs, rect(21.0, 21.0, 900.0, 750.0))
        })
        .unwrap();
        let placed = placement(geometry, true, true, Some([500.0, 500.0])).unwrap();
        assert_eq!(placed.capsule.x + placed.capsule.width / 2.0, caret.x + 0.5);
        assert!(placed.capsule.y >= field.bottom());
        assert!(placed.orb.unwrap().y >= field.bottom());
        assert!(placed.review_rect().unwrap().y >= field.bottom());
        assert_eq!(
            placement(geometry, false, true, None),
            SurfacePlacement::for_field(geometry)
        );
    }

    #[test]
    fn qt_quick_without_character_extents_keeps_the_editor_clear() {
        let outputs = outputs();
        let field = rect(250.0, 64.0, 720.0, 687.0);
        let geometry = resolve(Measured {
            bounds: Some(field),
            ..measured(&outputs, rect(21.0, 26.0, 960.0, 758.0))
        })
        .unwrap();
        let placed = placement(geometry, false, true, None).unwrap();
        let card = placed.review_rect().unwrap();
        let orb = placed.orb.unwrap();
        assert_eq!(placed.work_area.x, geometry.work_area.x);
        assert!(orb.right() + SHADOW_MARGIN_SIDE <= field.x);
        assert!(card.right() + SHADOW_MARGIN_SIDE <= field.x);
        assert!((card.y - field.y).abs() < 40.0);
        assert!(placed.with_capsule_width(400.0).capsule.right() <= field.x);
        assert_eq!(
            placement(geometry, false, false, None),
            SurfacePlacement::for_field(geometry)
        );
    }

    #[test]
    fn a_full_window_qt_editor_with_no_caret_does_not_cover_text() {
        let outputs = outputs();
        let window = rect(21.0, 26.0, 960.0, 758.0);
        let geometry = resolve(Measured {
            bounds: Some(window),
            ..measured(&outputs, window)
        })
        .unwrap();
        assert_eq!(placement(geometry, false, true, None), None);
    }

    #[test]
    fn a_pointer_anchors_only_a_visible_field_without_geometry() {
        let outputs = outputs();
        let window = rect(100.0, 100.0, 400.0, 400.0);
        let geometry = resolve(measured(&outputs, window)).unwrap();
        let legacy = SurfacePlacement::for_field(geometry);
        assert_eq!(
            placement(geometry, false, false, Some([99.0, 140.0])),
            legacy
        );
        let placed = placement(geometry, false, false, Some([110.0, 140.0])).unwrap();
        assert!(placed.capsule.y >= 156.0);
        assert!(placed.review_rect().is_some());
        assert_eq!(
            placement(
                FieldGeometry {
                    visible_bounds: None,
                    ..geometry
                },
                false,
                false,
                Some([110.0, 140.0])
            ),
            None
        );
    }

    #[test]
    fn no_display_means_no_geometry() {
        assert_eq!(
            resolve(measured(&[], rect(0.0, 0.0, 10.0, 10.0))).map(|_| ()),
            None
        );
    }
}
