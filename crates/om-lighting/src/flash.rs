//! Holds back flashing: no more than a set number of flashes may start in any one second, counted
//! over everything one output drives. Flashing light can trigger seizures (WCAG 2.3.1 uses three
//! a second). It limits what OpenMixer draws, and nothing a device does by itself.

use std::collections::VecDeque;
use std::time::Duration;

/// The setting's range and default, flashes per second.
pub const MIN_FLASHES: u8 = 1;
pub const DEFAULT_FLASHES: u8 = 3;
pub const MAX_FLASHES: u8 = 10;

/// A change of brightness, as a share of full, below this is not a flash.
const STEP: f32 = 0.09;
/// Lamps that brighten this soon after a flash starts belong to it.
const TOGETHER: Duration = Duration::from_millis(50);
const WINDOW: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, Default)]
struct Lamp {
    /// Brightening or bright, since the flash it joined.
    up: bool,
    /// The highest level while up, the lowest while down.
    extreme: f32,
    flash: u64,
}

/// One output's flash limit. Feed it every frame: each lamp's level goes through [`Self::limit`].
#[derive(Debug, Default)]
pub struct FlashLimit {
    now: Duration,
    max: u8,
    /// When the flashes of the last second started.
    starts: VecDeque<Duration>,
    /// Numbers the latest flash.
    flash: u64,
    lamps: Vec<Lamp>,
}

impl FlashLimit {
    /// Starts a frame at `now`, which must not go backwards.
    pub fn frame(&mut self, now: Duration, max_per_second: u8) {
        self.now = now;
        self.max = max_per_second.clamp(MIN_FLASHES, MAX_FLASHES);
        while self
            .starts
            .front()
            .is_some_and(|&start| now.saturating_sub(start) >= WINDOW)
        {
            self.starts.pop_front();
        }
    }

    /// The level (0 to 1) `lamp` may show: a flash that is one too many stays dim.
    pub fn limit(&mut self, lamp: usize, level: f32) -> f32 {
        if lamp >= self.lamps.len() {
            self.lamps.resize(lamp + 1, Lamp::default());
        }
        let mut state = self.lamps[lamp];
        if state.up {
            state.extreme = state.extreme.max(level);
            if level < state.extreme - STEP {
                (state.up, state.extreme) = (false, level);
            }
        } else {
            state.extreme = state.extreme.min(level);
        }
        let mut shown = level;
        if !state.up && level > state.extreme + STEP {
            match self.join(state.flash) {
                Some(flash) => {
                    state = Lamp {
                        up: true,
                        extreme: level,
                        flash,
                    }
                }
                None => shown = state.extreme + STEP,
            }
        }
        self.lamps[lamp] = state;
        shown
    }

    /// Dims the pixels of a strip that would flash too often, keeping their colour.
    pub fn limit_pixels(&mut self, pixels: &mut [[u8; 3]]) {
        for (lamp, pixel) in pixels.iter_mut().enumerate() {
            let level = f32::from(pixel.iter().copied().max().unwrap_or(0)) / 255.0;
            let shown = self.limit(lamp, level);
            if shown < level {
                *pixel = pixel.map(|c| (f32::from(c) * shown / level) as u8);
            }
        }
    }

    /// The flash a lamp that last took part in `joined` may brighten with, if any.
    fn join(&mut self, joined: u64) -> Option<u64> {
        let together = self
            .starts
            .back()
            .is_some_and(|&start| self.now.saturating_sub(start) <= TOGETHER);
        if together && joined != self.flash {
            return Some(self.flash);
        }
        if self.starts.len() >= usize::from(self.max) {
            return None;
        }
        self.starts.push_back(self.now);
        self.flash += 1;
        Some(self.flash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(25);

    /// The most rises of more than a tenth that start within any one second.
    fn worst_second(levels: &[f32]) -> usize {
        let mut starts = Vec::new();
        let (mut up, mut extreme) = (false, 0.0_f32);
        for (i, &level) in levels.iter().enumerate() {
            if up {
                extreme = extreme.max(level);
                if level <= extreme - 0.1 {
                    (up, extreme) = (false, level);
                }
            } else {
                extreme = extreme.min(level);
                if level >= extreme + 0.1 {
                    (up, extreme) = (true, level);
                    starts.push(FRAME * i as u32);
                }
            }
        }
        starts
            .iter()
            .map(|&from| {
                starts
                    .iter()
                    .filter(|&&s| s >= from && s < from + WINDOW)
                    .count()
            })
            .max()
            .unwrap_or(0)
    }

    fn run(max: u8, frames: u32, level: impl Fn(u32, usize) -> f32, lamps: usize) -> Vec<Vec<f32>> {
        let mut limit = FlashLimit::default();
        let mut shown = vec![Vec::new(); lamps];
        for i in 0..frames {
            limit.frame(FRAME * i, max);
            for (lamp, out) in shown.iter_mut().enumerate() {
                out.push(limit.limit(lamp, level(i, lamp)));
            }
        }
        shown
    }

    #[test]
    fn a_strobe_is_held_to_the_set_number_of_flashes() {
        // Ten flashes a second.
        let strobe = |i: u32, _| f32::from(u8::from(i % 4 < 2));
        for max in [1, 3, 5] {
            let shown = run(max, 400, strobe, 1);
            assert_eq!(worst_second(&shown[0]), usize::from(max), "{max}");
        }
    }

    #[test]
    fn lamps_together_share_a_flash_and_apart_share_the_limit() {
        let together = run(3, 200, |i, _| f32::from(u8::from(i % 16 < 2)), 2);
        assert_eq!(together[0], together[1]);
        assert_eq!(together[0].iter().filter(|&&l| l == 1.0).count(), 26);
        // Each of four lamps alone would be slow enough; in turn they are not.
        let turns = |i: u32, lamp: usize| f32::from(u8::from((i / 4) as usize % 4 == lamp));
        let shown = run(3, 400, turns, 4);
        let room: Vec<f32> = (0..400)
            .map(|i| shown.iter().map(|lamp| lamp[i]).fold(0.0, f32::max))
            .collect();
        assert!(worst_second(&room) <= 3, "{}", worst_second(&room));
    }

    #[test]
    fn steady_light_slow_changes_and_ripple_pass_untouched() {
        let levels = |i: u32, lamp: usize| match lamp {
            0 => 0.8,
            // Twice a second.
            1 => f32::from(u8::from(i % 20 < 10)),
            _ => 0.5 + f32::from(u8::from(i.is_multiple_of(2))) * 0.05,
        };
        let shown = run(3, 200, levels, 3);
        for (lamp, out) in shown.iter().enumerate() {
            // The ripple's first frame is itself a flash, from dark.
            let wanted: Vec<f32> = (0..200).map(|i| levels(i, lamp)).collect();
            assert_eq!(out, &wanted, "{lamp}");
        }
    }

    #[test]
    fn pixels_keep_their_colour_and_dim_together() {
        let mut limit = FlashLimit::default();
        let mut shown = Vec::new();
        for i in 0..12_u32 {
            limit.frame(FRAME * i * 4, 1);
            let mut pixels = [if i % 2 == 0 { [0, 100, 200] } else { [0; 3] }];
            limit.limit_pixels(&mut pixels);
            shown.push(pixels[0]);
        }
        assert_eq!(shown[0], [0, 100, 200]);
        assert_eq!(shown[2], [0, 11, 22], "held dim");
        assert_eq!(shown[10], [0, 100, 200], "a second later");
    }
}
