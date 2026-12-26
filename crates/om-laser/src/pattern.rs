//! A few figures that move with the music. All are drawn here, so the output never carries content
//! OpenMixer has not generated.

use crate::{Point, FRAME_POINTS};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// Below this master level the output is dark.
const SILENCE: f32 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Pattern {
    #[default]
    Wave,
    Circle,
    Fan,
}

impl Pattern {
    pub const ALL: [Pattern; 3] = [Self::Wave, Self::Circle, Self::Fan];
}

/// The frame at `seconds` for a master `level` (0..=1), before the safety gate. `size` and
/// `floor` are fractions of the field (see [`crate::Limits`]) the figure is drawn inside.
pub fn frame(
    pattern: Pattern,
    rgb: [u8; 3],
    seconds: f32,
    level: f32,
    size: f32,
    floor: f32,
    out: &mut Vec<Point>,
) {
    out.clear();
    let size = if size > 0.0 { size.min(1.0) } else { 0.0 };
    let floor = floor.clamp(-size, size);
    let (centre, half) = ((size + floor) / 2.0, (size - floor) / 2.0);
    let level = if level >= SILENCE {
        level.min(1.0)
    } else {
        0.0
    };
    let rgb = if level > 0.0 { rgb } else { [0; 3] };
    for i in 0..FRAME_POINTS {
        // Out and back, so the figure ends where it starts and needs no retrace.
        let t = i as f32 / (FRAME_POINTS - 1) as f32;
        let (x, y) = shape(pattern, t, seconds, level);
        let scale = |v: f32| (v * f32::from(i16::MAX)) as i16;
        out.push(Point {
            x: scale(x * size),
            y: scale(centre + y * half),
            rgb,
        });
    }
}

/// `x` and `y` in -1..=1.
fn shape(pattern: Pattern, t: f32, seconds: f32, level: f32) -> (f32, f32) {
    let sweep = 1.0 - (2.0 * t - 1.0).abs();
    match pattern {
        Pattern::Wave => {
            let phase = TAU * (2.0 * sweep) + seconds * 3.0;
            (2.0 * sweep - 1.0, phase.sin() * (0.2 + 0.8 * level))
        }
        Pattern::Circle => {
            let angle = TAU * t + seconds;
            let radius = 0.3 + 0.7 * level;
            (angle.cos() * radius, angle.sin() * radius)
        }
        Pattern::Fan => {
            let swing = (seconds * 1.5).sin() * 0.3;
            let x = (2.0 * sweep - 1.0) * (0.4 + 0.3 * level) + swing;
            (x, (seconds * 0.7).sin() * 0.5)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Gate, Limits};

    #[test]
    fn patterns_pass_the_gate_with_music_and_are_dark_without() {
        let limits = Limits::default();
        let mut points = Vec::new();
        for pattern in Pattern::ALL {
            let mut gate = Gate::default();
            for step in 0..200 {
                let seconds = step as f32 * 0.037;
                frame(
                    pattern,
                    [255, 0, 0],
                    seconds,
                    0.5,
                    limits.size,
                    0.0,
                    &mut points,
                );
                gate.apply(&mut points, limits);
                let lit = points.iter().filter(|p| p.lit()).count();
                assert!(lit > FRAME_POINTS / 2, "{pattern:?} at {seconds}: {lit}");
                assert!(points.iter().filter(|p| p.lit()).all(|p| p.y >= 0));
            }
            frame(pattern, [255; 3], 1.0, 0.0, 0.5, 0.0, &mut points);
            assert!(points.iter().all(|p| !p.lit()));
        }
    }
}
