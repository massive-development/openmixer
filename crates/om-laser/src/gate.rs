//! The one place a frame is allowed or refused. Whatever drew it, the sender passes it through
//! [`Gate::apply`], which caps brightness, blanks everything outside the allowed zone and blanks a
//! beam that would rest or stay within a small spot.

use crate::Point;

/// A lit figure must span at least this much (5 % of the field) in one direction.
pub const MIN_EXTENT: i32 = 3_277;
/// A lit point moving less than this from the last one counts as resting.
const STILL: i32 = 96;
/// Resting lit points allowed in a row (0.4 ms at 20 kpps).
const MAX_DWELL: usize = 8;
/// Distinct grid cells a lit figure must visit, so a few repeated spots are refused.
const MIN_CELLS: usize = 8;
/// 1024 units per cell.
const CELL_SHIFT: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Cap on every colour channel, 0..=1.
    pub brightness: f32,
    /// Half width and height of the field used, 0..=1.
    pub size: f32,
    /// Nothing is lit below this height, -1..=1. Zero keeps beams in the upper half.
    pub min_height: f32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            brightness: 0.1,
            size: 0.5,
            min_height: 0.0,
        }
    }
}

/// Carries the dwell count across frames, so a rest cannot hide in the seam.
#[derive(Debug, Default)]
pub struct Gate {
    last: Option<(i16, i16)>,
    dwell: usize,
}

impl Gate {
    pub fn apply(&mut self, frame: &mut [Point], limits: Limits) {
        let cap = (fraction(limits.brightness) * 255.0) as u8;
        let size = (fraction(limits.size) * f32::from(i16::MAX)) as i32;
        let floor = (limits.min_height.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i32;
        let floor = if limits.min_height.is_nan() {
            i32::MAX
        } else {
            floor
        };
        for point in frame.iter_mut() {
            let (x, y) = (i32::from(point.x), i32::from(point.y));
            // Blanked, not clamped: clamping would pile light up on the border.
            if x.abs() > size || y.abs() > size || y < floor {
                *point = point.blanked();
            }
            point.rgb = point.rgb.map(|c| c.min(cap));
            self.limit_dwell(point);
        }
        // The first sample of a frame only positions the scanners.
        if let Some(first) = frame.first_mut() {
            *first = first.blanked();
        }
        if !moving(frame) {
            frame.iter_mut().for_each(|p| *p = p.blanked());
        }
    }

    fn limit_dwell(&mut self, point: &mut Point) {
        let still = self.last.is_some_and(|(x, y)| {
            (i32::from(x) - i32::from(point.x)).abs() < STILL
                && (i32::from(y) - i32::from(point.y)).abs() < STILL
        });
        self.dwell = if still { self.dwell + 1 } else { 0 };
        self.last = Some((point.x, point.y));
        if self.dwell >= MAX_DWELL {
            *point = point.blanked();
        }
    }
}

/// NaN reads as zero.
fn fraction(value: f32) -> f32 {
    if value > 0.0 {
        value.min(1.0)
    } else {
        0.0
    }
}

/// Whether the lit points trace a figure rather than a spot or a few spots.
fn moving(frame: &[Point]) -> bool {
    let mut lit = frame.iter().filter(|p| p.lit()).peekable();
    if lit.peek().is_none() {
        return true;
    }
    let (mut lo, mut hi) = ((i32::MAX, i32::MAX), (i32::MIN, i32::MIN));
    let mut cells = [(0, 0); MIN_CELLS];
    let mut count = 0;
    for p in lit {
        let (x, y) = (i32::from(p.x), i32::from(p.y));
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
        let cell = (x >> CELL_SHIFT, y >> CELL_SHIFT);
        if count < MIN_CELLS && !cells[..count].contains(&cell) {
            cells[count] = cell;
            count += 1;
        }
    }
    count == MIN_CELLS && (hi.0 - lo.0 >= MIN_EXTENT || hi.1 - lo.1 >= MIN_EXTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPEN: Limits = Limits {
        brightness: 1.0,
        size: 1.0,
        min_height: -1.0,
    };

    fn point(x: i32, y: i32) -> Point {
        Point {
            x: x as i16,
            y: y as i16,
            rgb: [255; 3],
        }
    }

    fn lit_after(mut frame: Vec<Point>, limits: Limits) -> usize {
        Gate::default().apply(&mut frame, limits);
        frame.iter().filter(|p| p.lit()).count()
    }

    fn line(y: i32) -> Vec<Point> {
        (0..100).map(|i| point(i * 200 - 10_000, y)).collect()
    }

    #[test]
    fn a_static_or_tiny_or_two_spot_beam_is_blanked() {
        assert_eq!(lit_after(vec![point(5, 5); 100], OPEN), 0);
        let tiny = (0..100).map(|i| point(i % 20 * 100, 0)).collect();
        assert_eq!(lit_after(tiny, OPEN), 0);
        let spots = (0..100).map(|i| point((i / 4 % 2) * 20_000, 0)).collect();
        assert_eq!(lit_after(spots, OPEN), 0);
        assert_eq!(lit_after(line(100), OPEN), 99);
    }

    #[test]
    fn a_rest_is_blanked_even_across_frames() {
        let mut gate = Gate::default();
        let mut frame = line(0);
        frame.extend([point(9_800, 0); 20]);
        gate.apply(&mut frame, OPEN);
        assert_eq!(frame.iter().rev().take(12).filter(|p| p.lit()).count(), 0);
        let mut next = vec![point(9_800, 0); 4];
        next.extend(line(5_000));
        gate.apply(&mut next, OPEN);
        assert!(next[..4].iter().all(|p| !p.lit()));
    }

    #[test]
    fn zone_and_brightness_are_enforced() {
        assert_eq!(lit_after(line(-100), Limits::default()), 0);
        let mut frame = line(100);
        Gate::default().apply(&mut frame, Limits::default());
        assert!(frame.iter().all(|p| p.rgb.iter().all(|&c| c <= 25)));
        assert_eq!(lit_after(line(30_000), Limits { size: 0.5, ..OPEN }), 0);
        let nan = Limits {
            brightness: f32::NAN,
            size: f32::NAN,
            min_height: f32::NAN,
        };
        assert_eq!(lit_after(line(100), nan), 0);
    }
}
