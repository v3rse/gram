//! Writing pop-ups and their Settings preview share the same materials.
use std::f32::consts::PI;

use gram_core::{SurfaceTheme, platform::ScreenRect};
use rune::{Color, El, Shape, el};

use super::{
    ORB_GRID, OrbKind, Tone, blue, cobalt_orb, muted_ink, orb_glow, primary_ink, rgb, warm,
};

pub(super) const HINT_DURATION: f32 = 1.2;

#[derive(Clone, Copy, Default)]
pub(super) struct Finish {
    pub theme: SurfaceTheme,
    pub high_contrast: bool,
}

impl Finish {
    pub fn ink(self) -> Color {
        match self.theme {
            SurfaceTheme::Cobalt => primary_ink(self.high_contrast),
            SurfaceTheme::Graphite if !self.high_contrast => rgb(246, 244, 239, 1.0),
            _ => Color::WHITE,
        }
    }

    pub fn muted(self) -> Color {
        if self.high_contrast || self.theme == SurfaceTheme::Cobalt {
            muted_ink(self.high_contrast)
        } else {
            rgb(212, 209, 202, 1.0)
        }
    }

    pub fn action(self) -> Color {
        match self.theme {
            SurfaceTheme::Cobalt => blue(),
            _ => rgb(244, 242, 236, 1.0),
        }
    }

    /// The top, body and one-pixel highlight of an opaque plate.
    pub fn matte(self) -> Option<(Color, Color, Color)> {
        match self.theme {
            SurfaceTheme::Cobalt => None,
            SurfaceTheme::Graphite => Some((
                rgb(13, 14, 17, 1.0),
                rgb(19, 21, 25, 1.0),
                rgb(246, 244, 239, 0.26),
            )),
            SurfaceTheme::Ember => Some((
                rgb(5, 5, 7, 1.0),
                rgb(17, 18, 22, 1.0),
                rgb(255, 61, 58, 0.84),
            )),
        }
    }

    pub fn hint_pulse(self, t: f32, reduced: bool) -> f32 {
        if reduced || self.theme != SurfaceTheme::Graphite || t >= HINT_DURATION {
            0.0
        } else {
            (PI * t / HINT_DURATION).sin()
        }
    }

    /// Keep the status lens inside the existing dot-and-padding allowance. An
    /// error never relies on hue alone, especially beside Ember's red iris.
    pub fn marker(self, tone: Tone) -> Option<El> {
        let alert = match (self.theme, tone) {
            (SurfaceTheme::Graphite, Tone::Warm(pulse)) => {
                let radius = 4.0 + 4.0 * pulse;
                return Some(
                    el().size(16.0, 16.0)
                        .radius(8.0)
                        .fill(rgb(240, 184, 96, 0.12 + pulse * 0.16))
                        .child(
                            el().absolute(8.0 - radius, 8.0 - radius)
                                .size(2.0 * radius, 2.0 * radius)
                                .radius(radius)
                                .border(1.25, warm()),
                        )
                        .child(
                            el().absolute(5.5, 5.5)
                                .size(5.0, 5.0)
                                .radius(2.5)
                                .fill(warm()),
                        ),
                );
            }
            (SurfaceTheme::Graphite, Tone::Error) => rgb(239, 68, 68, 1.0),
            (SurfaceTheme::Ember, Tone::Error) => rgb(255, 201, 74, 1.0),
            _ => return None,
        };
        let mut warning = Shape::new();
        // Two breaks in the rim, and a solid exclamation mark.
        for start in [0.0, PI] {
            let arc: Vec<_> = (1..=13)
                .map(|i| {
                    let a = start + i as f32 * PI / 14.0;
                    [8.0 + 7.0 * a.cos(), 8.0 + 7.0 * a.sin()]
                })
                .collect();
            warning = warning.stroke(arc, 1.8, alert);
        }
        let ink = if self.high_contrast {
            Color::WHITE
        } else {
            alert
        };
        Some(
            el().size(16.0, 16.0)
                .shape(warning.stroke([[8.0, 4.0], [8.0, 8.5]], 2.2, ink))
                .child(
                    el().absolute(6.8, 10.5)
                        .size(2.4, 2.4)
                        .radius(1.2)
                        .fill(ink),
                ),
        )
    }

    pub fn orb(self, rect: ScreenRect, kind: OrbKind, elapsed: f32, reduced: bool) -> El {
        if self.theme == SurfaceTheme::Cobalt {
            return cobalt_orb(rect, kind, elapsed, reduced, self.high_contrast);
        }
        let size = rect.width as f32;
        // Reflections stay inside the bezel. The outer edge outlines the orb on black.
        let bezel = el()
            .absolute(rect.x as f32, rect.y as f32)
            .size(size, size)
            .radius(size / 2.0)
            .border(
                1.0,
                if self.high_contrast {
                    Color::WHITE
                } else {
                    rgb(166, 173, 183, 1.0)
                },
            );
        let (bezel, rim) = match self.theme {
            SurfaceTheme::Graphite => (
                bezel.linear_gradient(
                    2.5,
                    [
                        (0.0, rgb(252, 253, 255, 1.0)),
                        (0.23, rgb(148, 157, 170, 1.0)),
                        (0.47, rgb(43, 48, 57, 1.0)),
                        (0.68, rgb(18, 20, 25, 1.0)),
                        (0.91, rgb(148, 156, 169, 1.0)),
                        (1.0, rgb(69, 76, 85, 1.0)),
                    ],
                ),
                size * 0.08,
            ),
            SurfaceTheme::Ember => (
                bezel.linear_gradient(
                    2.5,
                    [
                        (0.0, rgb(96, 99, 107, 1.0)),
                        (0.24, rgb(26, 27, 31, 1.0)),
                        (0.66, rgb(9, 9, 11, 1.0)),
                        (0.92, rgb(62, 64, 70, 1.0)),
                        (1.0, rgb(26, 27, 31, 1.0)),
                    ],
                ),
                size * 0.12,
            ),
            SurfaceTheme::Cobalt => unreachable!(),
        };
        let diameter = size - 2.0 * rim;
        let lens = el()
            .absolute(rim, rim)
            .size(diameter, diameter)
            .radius(diameter / 2.0);
        let lens = match self.theme {
            SurfaceTheme::Graphite => lens
                .border_gradient(1.0, rgb(238, 245, 255, 0.8), rgb(8, 10, 14, 1.0))
                .radial_gradient(
                    [0.34, 0.19],
                    diameter * 0.85,
                    [
                        (0.0, rgb(236, 243, 252, 1.0)),
                        (0.22, rgb(134, 148, 166, 1.0)),
                        (0.43, rgb(56, 64, 76, 1.0)),
                        (0.59, rgb(16, 20, 28, 1.0)),
                        (0.77, rgb(42, 49, 61, 1.0)),
                        (0.94, rgb(132, 145, 161, 1.0)),
                        (1.0, rgb(65, 73, 84, 1.0)),
                    ],
                )
                .shape(graphite_matrix(kind, elapsed, reduced)),
            SurfaceTheme::Ember => lens
                .border_gradient(1.0, rgb(103, 53, 56, 1.0), rgb(43, 37, 42, 1.0))
                .radial_gradient(
                    [0.5, 0.5],
                    diameter * 0.5,
                    ember_iris(kind, elapsed, reduced),
                ),
            SurfaceTheme::Cobalt => unreachable!(),
        };
        let glint = el()
            .absolute(0.0, 0.0)
            .size(diameter, diameter)
            .radial_gradient(
                [0.32, 0.23],
                [diameter * 0.18, diameter * 0.085],
                [
                    (0.0, Color::WHITE),
                    (0.42, rgb(255, 255, 255, 0.93)),
                    (0.57, rgb(255, 255, 255, 0.45)),
                    (1.0, Color::TRANSPARENT),
                ],
            );
        bezel.child(lens.child(glint))
    }
}

/// Expand the bright aperture, keeping the outer glass and reflection fixed.
fn ember_iris(kind: OrbKind, elapsed: f32, reduced: bool) -> [(f32, Color); 8] {
    let dilation = orb_glow(kind, elapsed, reduced);
    [
        (0.0, Color::WHITE),
        (0.10 * dilation, rgb(255, 248, 203, 1.0)),
        (0.23 * dilation, rgb(255, 153, 55, 1.0)),
        (0.19 + 0.22 * dilation, rgb(255, 38, 13, 1.0)),
        (0.43 + 0.18 * dilation, rgb(213, 3, 21, 1.0)),
        (0.80, rgb(103, 4, 23, 1.0)),
        (0.93, rgb(44, 9, 16, 1.0)),
        (1.0, rgb(14, 9, 12, 1.0)),
    ]
}

/// A 20-point view box keeps the contours and the resting matrix aligned at every scale.
fn graphite_matrix(kind: OrbKind, elapsed: f32, reduced: bool) -> Shape {
    let mut shape = Shape::new().view_box(20.0, 20.0);
    if kind == OrbKind::Steady || reduced {
        for (row, cells) in ORB_GRID.iter().enumerate() {
            for (col, &mark) in cells.iter().enumerate().filter(|(_, mark)| **mark != 0) {
                let x = 10.0 + (col as f32 - 2.0) * 3.0;
                let y = 10.0 + (row as f32 - 2.0) * 3.0;
                let r = 0.5 + 0.12 * f32::from(mark);
                // Recessed cells catch light on the upper edge and taper toward the rim.
                shape = shape
                    .fill(
                        [
                            [x - r, y - r],
                            [x + r, y - r],
                            [x + r, y + r],
                            [x - r, y + r],
                        ],
                        rgb(5, 9, 15, 0.65),
                    )
                    .fill(
                        [
                            [x - r, y - r],
                            [x + r, y - r],
                            [x + r, y + 0.3],
                            [x - r, y + 0.3],
                        ],
                        rgb(238, 246, 255, 0.24 + 0.18 * f32::from(mark)),
                    );
            }
        }
        return shape;
    }
    let phase = elapsed * if kind == OrbKind::Streaming { 7.0 } else { 4.0 };
    for band in -2..=2 {
        let offset = band as f32;
        let wave: Vec<_> = (0..=32)
            .map(|i| {
                let x = i as f32 * 0.5 - 8.0;
                let envelope = 1.0 - x * x / 64.0;
                let swell = (x * 0.51 + offset * 0.72 - phase).sin();
                let ripple = (x * 0.98 - offset * 0.48 + phase * 1.35).sin();
                let y = offset * (1.35 + envelope) + (2.1 * swell + 0.75 * ripple) * envelope;
                [10.0 + x, 10.0 + y]
            })
            .collect();
        let weight = 1.0 - offset.abs() * 0.27;
        shape = shape.stroke(wave, 0.55 + weight * 0.65, rgb(235, 246, 255, weight));
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_working_iris_dilates_and_its_rim_stays_fixed() {
        let steady = ember_iris(OrbKind::Steady, 0.0, false);
        assert_eq!(ember_iris(OrbKind::Steady, 0.4, false), steady);
        for kind in [OrbKind::Busy, OrbKind::Streaming] {
            let active = ember_iris(kind, 0.4, false);
            assert!(active[2].0 > steady[2].0);
            assert_eq!(active[5..], steady[5..]);
            assert_eq!(ember_iris(kind, 0.4, true), steady);
        }
    }

    #[test]
    fn kinetic_contours_stop_on_the_matrix_and_the_hint_pulses_once() {
        let steady = graphite_matrix(OrbKind::Steady, 0.0, false);
        assert_eq!(steady.ops.len(), 21 * 2);
        for kind in [OrbKind::Busy, OrbKind::Streaming] {
            assert_ne!(
                graphite_matrix(kind, 0.0, false),
                graphite_matrix(kind, 0.4, false)
            );
            assert_eq!(graphite_matrix(kind, 0.4, true), steady);
        }
        let graphite = Finish {
            theme: SurfaceTheme::Graphite,
            high_contrast: false,
        };
        assert_eq!(graphite.hint_pulse(0.0, false), 0.0);
        assert_eq!(graphite.hint_pulse(HINT_DURATION / 2.0, false), 1.0);
        assert_eq!(graphite.hint_pulse(HINT_DURATION, false), 0.0);
        assert_eq!(graphite.hint_pulse(HINT_DURATION / 2.0, true), 0.0);
    }
}
