//! Turns what the compositor and the app report into the geometry gram places
//! surfaces against. Pure, so every edge case has a test.

use gram_core::platform::{FieldGeometry, ScreenRect};

use crate::hyprland::{Output, output_for};

/// What was measured, all in logical screen coordinates.
pub(crate) struct Measured<'a> {
    pub(crate) window: ScreenRect,
    pub(crate) window_output: i64,
    pub(crate) outputs: &'a [Output],
    pub(crate) bounds: Option<ScreenRect>,
    /// Only measured when `bounds` is unknown or tall for the window.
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
    fn no_display_means_no_geometry() {
        assert_eq!(
            resolve(measured(&[], rect(0.0, 0.0, 10.0, 10.0))).map(|_| ()),
            None
        );
    }
}
