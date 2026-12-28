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
                rgb(9, 9, 11, 1.0),
                rgb(17, 17, 20, 1.0),
                rgb(255, 88, 52, 0.72),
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
                let radius = 3.5 + 2.5 * pulse;
                return Some(
                    el().size(16.0, 16.0)
                        .radius(8.0)
                        .fill(rgb(240, 184, 96, 0.12 + pulse * 0.32))
                        .border(1.0, warm())
                        .child(
                            el().absolute(8.0 - radius, 8.0 - radius)
                                .size(2.0 * radius, 2.0 * radius)
                                .radius(radius)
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
        let rim = size * 0.10;
        let diameter = size - 2.0 * rim;
        let glow = orb_glow(kind, elapsed, reduced);
        let edge = if self.high_contrast {
            Color::WHITE
        } else {
            rgb(188, 193, 201, 1.0)
        };
        // All reflections stay inside the bezel. No black shadow or backing disc.
        let bezel = el()
            .absolute(rect.x as f32, rect.y as f32)
            .size(size, size)
            .radius(size / 2.0)
            .linear_gradient(
                2.5,
                [
                    (0.0, rgb(232, 236, 240, 1.0)),
                    (0.35, rgb(78, 82, 91, 1.0)),
                    (0.65, rgb(29, 31, 35, 1.0)),
                    (1.0, rgb(139, 144, 153, 1.0)),
                ],
            )
            .border(1.0, edge);
        let lens = el()
            .absolute(rim, rim)
            .size(diameter, diameter)
            .radius(diameter / 2.0)
            .border(1.0, rgb(7, 8, 10, 1.0));
        let lens = match self.theme {
            SurfaceTheme::Graphite => lens
                .radial_gradient(
                    [0.38, 0.28],
                    diameter * 0.77,
                    [
                        (0.0, rgb(163, 173, 187, 1.0)),
                        (0.37, rgb(75, 84, 98, 1.0)),
                        (0.72, rgb(31, 35, 43, 1.0)),
                        (1.0, rgb(91, 100, 111, 1.0)),
                    ],
                )
                .shape(graphite_matrix(kind, elapsed, reduced)),
            SurfaceTheme::Ember => lens.radial_gradient(
                [0.5, 0.5],
                diameter * 0.5,
                [
                    (0.0, rgb(255, 246, 191, 1.0)),
                    (0.10 + 0.10 * glow, rgb(255, 130, 58, 1.0)),
                    (0.30 + 0.22 * glow, rgb(246, 20, 20, 1.0)),
                    (0.78, rgb(134, 8, 20, 1.0)),
                    (1.0, rgb(51, 19, 25, 1.0)),
                ],
            ),
            SurfaceTheme::Cobalt => unreachable!(),
        };
        let glint = el()
            .absolute(0.0, 0.0)
            .size(diameter, diameter)
            .radial_gradient(
                [0.33, 0.22],
                [diameter * 0.22, diameter * 0.095],
                [
                    (0.0, Color::WHITE),
                    (0.38, rgb(255, 255, 255, 0.78)),
                    (1.0, Color::TRANSPARENT),
                ],
            );
        bezel.child(lens.child(glint))
    }
}

/// A 20-point view box keeps the contours and the resting matrix aligned at every scale.
fn graphite_matrix(kind: OrbKind, elapsed: f32, reduced: bool) -> Shape {
    let mut shape = Shape::new().view_box(20.0, 20.0);
    if kind == OrbKind::Steady || reduced {
        for (row, cells) in ORB_GRID.iter().enumerate() {
            for (col, &mark) in cells.iter().enumerate().filter(|(_, mark)| **mark != 0) {
                let x = 3.3 + col as f32 * 3.0;
                let y = 3.3 + row as f32 * 3.0;
                shape = shape.fill(
                    [[x, y], [x + 1.4, y], [x + 1.4, y + 1.4], [x, y + 1.4]],
                    rgb(241, 246, 250, 0.2 + 0.14 * f32::from(mark)),
                );
            }
        }
        return shape;
    }
    let speed = if kind == OrbKind::Streaming { 7.0 } else { 4.0 };
    for band in -2..=2 {
        let offset = band as f32;
        let wave: Vec<_> = (0..=16)
            .map(|i| {
                let x = i as f32 - 8.0;
                let envelope = 1.0 - x * x / 64.0;
                let ripple = (x * 0.54 + offset * 0.7 - elapsed * speed).sin();
                [10.0 + x, 10.0 + offset * 2.35 + ripple * 2.1 * envelope]
            })
            .collect();
        shape = shape.stroke(wave, 0.85, rgb(238, 244, 251, 0.95 - offset.abs() * 0.26));
    }
    shape
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinetic_contours_stop_on_the_matrix_and_the_hint_pulses_once() {
        let steady = graphite_matrix(OrbKind::Steady, 0.0, false);
        assert_eq!(steady.ops.len(), 21);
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
