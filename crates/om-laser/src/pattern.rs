//! A few figures that move with the music. All are drawn here, so the output never carries content
//! OpenMixer has not generated.

use crate::{Point, FRAME_POINTS};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// Below this master level the output is dark.
const SILENCE: f32 = 0.02;
/// The `size` below which figures are too narrow for the gate to draw.
pub const MIN_VISIBLE_SIZE: f32 = 0.15;
/// Half width, in point units, a figure is never drawn narrower than: nine grid cells across.
const MIN_HALF_WIDTH: f32 = 4_608.0;
/// Average travel per sample a figure is repeated to reach, twice what the gate counts as resting.
const MIN_STEP: f32 = 192.0;
const MAX_PASSES: usize = 8;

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
    // Share of the zone's width a quiet figure needs at this size.
    let narrowest = (MIN_HALF_WIDTH / (size * f32::from(i16::MAX))).min(1.0);
    let place = |t: f32| {
        let (x, y) = shape(pattern, t, seconds, level, narrowest);
        (
            x * size * f32::from(i16::MAX),
            (centre + y * half) * f32::from(i16::MAX),
        )
    };
    let passes = passes(&place);
    for i in 0..FRAME_POINTS {
        // Every figure ends where it starts, so passes follow each other without a retrace.
        let t = (i * passes) as f32 / (FRAME_POINTS - 1) as f32;
        let (x, y) = place(if i + 1 == FRAME_POINTS {
            1.0
        } else {
            t.fract()
        });
        out.push(Point {
            x: x as i16,
            y: y as i16,
            rgb,
        });
    }
}

/// How many times a frame traces the figure: a small one is repeated, or the scanners would move
/// so little per sample that the gate would take it for a resting beam and break it up.
fn passes(place: &impl Fn(f32) -> (f32, f32)) -> usize {
    let at = |i: usize| place(i as f32 / (FRAME_POINTS - 1) as f32);
    let length: f32 = (1..FRAME_POINTS)
        .map(|i| {
            let ((x, y), (px, py)) = (at(i), at(i - 1));
            (x - px).abs().max((y - py).abs())
        })
        .sum();
    let wanted = (MIN_STEP * FRAME_POINTS as f32 / length.max(1.0)).ceil();
    (wanted as usize).clamp(1, MAX_PASSES)
}

/// `x` and `y` in -1..=1; `narrowest` is the least half width, as a share of the zone's.
fn shape(pattern: Pattern, t: f32, seconds: f32, level: f32, narrowest: f32) -> (f32, f32) {
    let sweep = 1.0 - (2.0 * t - 1.0).abs();
    match pattern {
        Pattern::Wave => {
            let phase = TAU * (2.0 * sweep) + seconds * 3.0;
            (2.0 * sweep - 1.0, phase.sin() * (0.2 + 0.8 * level))
        }
        Pattern::Circle => {
            let angle = TAU * t + seconds;
            let radius = (0.3 + 0.7 * level).max(narrowest);
            (angle.cos() * radius, angle.sin() * radius)
        }
        Pattern::Fan => {
            let reach = (0.4 + 0.3 * level).max(narrowest);
            let swing = (seconds * 1.5).sin() * (1.0 - reach).min(0.3);
            let x = (2.0 * sweep - 1.0) * reach + swing;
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

    fn span(points: &[Point]) -> (i32, i32) {
        let of = |axis: fn(&Point) -> i16| {
            let all = points.iter().map(|p| i32::from(axis(p)));
            all.clone().max().unwrap_or(0) - all.min().unwrap_or(0)
        };
        (of(|p| p.x), of(|p| p.y))
    }

    #[test]
    fn every_size_from_the_stated_minimum_draws_whole_figures() {
        let mut points = Vec::new();
        for percent in (15..=100).step_by(5) {
            let size = percent as f32 / 100.0;
            for (floor, pattern) in [0.0, -1.0, 0.1]
                .into_iter()
                .flat_map(|floor| Pattern::ALL.map(|pattern| (floor, pattern)))
            {
                let limits = Limits {
                    size,
                    min_height: floor,
                    brightness: 1.0,
                };
                for step in 0..120 {
                    let level = [0.02, 0.1, 0.5, 1.0][step % 4];
                    let seconds = step as f32 * 0.113;
                    frame(pattern, [255; 3], seconds, level, size, floor, &mut points);
                    let whole = span(&points);
                    Gate::default().apply(&mut points, limits);
                    let lit: Vec<_> = points.iter().copied().filter(Point::lit).collect();
                    let drawn = span(&lit);
                    let context = format!("{pattern:?} {percent}% floor {floor} step {step}");
                    assert!(lit.len() >= FRAME_POINTS / 8, "{context}: {}", lit.len());
                    assert!(
                        drawn.0 * 10 >= whole.0 * 9,
                        "{context}: {drawn:?} {whole:?}"
                    );
                    assert!(
                        drawn.1 * 10 >= whole.1 * 9,
                        "{context}: {drawn:?} {whole:?}"
                    );
                }
            }
        }
    }
}
