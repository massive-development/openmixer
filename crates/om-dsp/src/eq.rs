//! Three-band DJ EQ: low shelf 250 Hz, mid peak 1 kHz, high shelf 4 kHz. The lowest setting
//! (-48 dB) is a kill: the band is also filtered out with crossfaded crossover filters.

use crate::biquad::{design_high_shelf, design_low_shelf, design_peaking, Biquad};
use crate::kill::{BandKill, Keep};

const LOW_HZ: f32 = 250.0;
const MID_HZ: f32 = 1000.0;
const HIGH_HZ: f32 = 4000.0;
// Literal kept verbatim so coefficients stay bit-identical.
#[allow(clippy::approx_constant)]
const MID_Q: f32 = 0.7071;
/// A setting this close to the bottom of the range is a kill (the window reads it as "KILL").
const KILL_MARGIN_DB: f32 = 0.5;
/// A changed gain moves this far per [`GLIDE_FRAMES`], so a kill switch does not click.
const GLIDE_DB: f32 = 3.0;
const GLIDE_FRAMES: usize = 32;
/// Sentinel that never equals a real gain, so the first `prepare` designs every band.
const FORCE_REFRESH: f32 = 1000.0;

#[derive(Debug, Clone)]
pub struct ThreeBandEq {
    gains: [f32; 3],
    applied: [f32; 3],
    bands: [Biquad; 3],
    kills: [BandKill; 3],
    sample_rate: f32,
}

impl ThreeBandEq {
    pub const MIN_DB: f32 = -48.0;
    pub const MAX_DB: f32 = 6.0;

    pub fn new() -> Self {
        Self {
            gains: [0.0; 3],
            applied: [0.0; 3],
            bands: [Biquad::new(); 3],
            kills: [
                BandKill::new(Keep::Above(LOW_HZ)),
                BandKill::new(Keep::Outside(LOW_HZ, HIGH_HZ)),
                BandKill::new(Keep::Below(HIGH_HZ)),
            ],
            sample_rate: 44_100.0,
        }
    }

    /// Sets the gain of `band` (0 = low, 1 = mid, 2 = high); indices above 2 address the high band.
    /// The value is clamped to `MIN_DB..=MAX_DB`.
    pub fn set_gain_db(&mut self, band: usize, db: f32) {
        self.gains[band.min(2)] = db.clamp(Self::MIN_DB, Self::MAX_DB);
    }

    pub fn gain_db(&self, band: usize) -> f32 {
        self.gains[band.min(2)]
    }

    pub fn prepare(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate as f32;
        self.applied = [FORCE_REFRESH; 3];
        for band in &mut self.bands {
            band.reset();
        }
        for kill in &mut self.kills {
            kill.prepare(self.sample_rate);
        }
        self.refresh_coefficients();
    }

    /// Filters a stereo block in place. `left` and `right` must have the same length.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        assert_eq!(left.len(), right.len(), "stereo buffers must match");
        let chunk = if self.applied == self.gains {
            left.len().max(1)
        } else {
            GLIDE_FRAMES
        };
        for (l, r) in left.chunks_mut(chunk).zip(right.chunks_mut(chunk)) {
            self.refresh_coefficients();
            self.filter_bands(l, r);
        }
        for (kill, gain) in self.kills.iter_mut().zip(self.gains) {
            kill.set_engaged(gain <= Self::MIN_DB + KILL_MARGIN_DB);
            kill.process(left, right);
        }
    }

    fn filter_bands(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (band, gain) in self.bands.iter_mut().zip(self.applied) {
            if gain == 0.0 && band.is_quiet() {
                // A flat band is the identity; clearing its history keeps stale samples from
                // leaking out when it is next moved.
                band.reset();
                continue;
            }
            band.process(0, left);
            band.process(1, right);
        }
    }

    /// Moves every band one step towards its setting and redesigns the ones that moved.
    fn refresh_coefficients(&mut self) {
        let sr = self.sample_rate;
        for band in 0..3 {
            let (from, to) = (self.applied[band], self.gains[band]);
            if from == to {
                continue;
            }
            let db = if from == FORCE_REFRESH || (to - from).abs() <= GLIDE_DB {
                to
            } else {
                from + GLIDE_DB.copysign(to - from)
            };
            self.bands[band].set_coeffs(match band {
                0 => design_low_shelf(sr, LOW_HZ, db),
                1 => design_peaking(sr, MID_HZ, db, MID_Q),
                _ => design_high_shelf(sr, HIGH_HZ, db),
            });
            self.applied[band] = db;
        }
    }
}

impl Default for ThreeBandEq {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::ThreeBandEq;
    use crate::test_util::{BLOCK, FRAMES, SAMPLE_RATE};
    use om_testing::level::{gain_to_db, rms_tail, sine_rms};
    use om_testing::signals::sine_amp;

    /// Gain in dB through the EQ alone for a sine at `hz`, with `setup` applied first.
    fn gain_db(hz: f64, setup: impl FnOnce(&mut ThreeBandEq)) -> f64 {
        let mut eq = ThreeBandEq::new();
        eq.prepare(SAMPLE_RATE);
        setup(&mut eq);
        let mut left = sine_amp(hz, 0.5, SAMPLE_RATE, FRAMES);
        let mut right = left.clone();
        for (l, r) in left.chunks_mut(BLOCK).zip(right.chunks_mut(BLOCK)) {
            eq.process(l, r);
        }
        gain_to_db(rms_tail(&left) / sine_rms(0.5))
    }

    #[test]
    fn flat_settings_are_unity_gain() {
        for hz in [60.0, 1000.0, 10_000.0] {
            let g = gain_db(hz, |_| {});
            assert!((g - 0.0).abs() < 0.1, "hz={hz} gain={g}");
        }
    }

    #[test]
    fn three_band_eq_cuts_and_boosts_the_intended_band() {
        assert!(
            gain_db(60.0, |e| e.set_gain_db(0, -48.0)) < -30.0,
            "low kill"
        );
        assert!((gain_db(10_000.0, |e| e.set_gain_db(0, -48.0)) - 0.0).abs() < 0.5);
        assert!(
            gain_db(1000.0, |e| e.set_gain_db(1, -48.0)) < -30.0,
            "mid kill"
        );
        assert!((gain_db(60.0, |e| e.set_gain_db(1, -48.0)) - 0.0).abs() < 5.0);
        assert!(
            gain_db(12_000.0, |e| e.set_gain_db(2, -48.0)) < -30.0,
            "high kill"
        );
        assert!((gain_db(100.0, |e| e.set_gain_db(2, -48.0)) - 0.0).abs() < 0.5);
        assert!((gain_db(60.0, |e| e.set_gain_db(0, 6.0)) - 6.0).abs() < 1.0);
        assert!((gain_db(1000.0, |e| e.set_gain_db(1, 6.0)) - 6.0).abs() < 0.3);
        assert!((gain_db(12_000.0, |e| e.set_gain_db(2, 6.0)) - 6.0).abs() < 1.0);
    }

    #[test]
    fn the_lowest_setting_removes_the_band() {
        let killed = |band: usize, hz: f64| gain_db(hz, |e| e.set_gain_db(band, -48.0));
        for (band, hz, limit) in [
            (0, 40.0, -80.0),
            (0, 100.0, -70.0),
            (1, 1000.0, -80.0),
            (1, 500.0, -40.0),
            (1, 2000.0, -40.0),
            (2, 12_000.0, -80.0),
            (2, 8000.0, -60.0),
        ] {
            let g = killed(band, hz);
            assert!(g < limit, "band {band} at {hz} Hz is at {g} dB");
        }
        // The peak itself already reaches a little into the other bands.
        assert!(killed(1, 60.0).abs() < 5.0);
        assert!(killed(1, 14_000.0).abs() < 5.0);
    }

    #[test]
    fn a_kill_switch_neither_clicks_on_nor_off() {
        for hz in [60.0, 1000.0] {
            let mut eq = ThreeBandEq::new();
            eq.prepare(SAMPLE_RATE);
            let input = sine_amp(hz, 0.5, SAMPLE_RATE, FRAMES);
            let mut left = input.clone();
            let mut right = input.clone();
            let band = usize::from(hz > 250.0);
            let blocks = left.chunks_mut(BLOCK).zip(right.chunks_mut(BLOCK));
            for (i, (l, r)) in blocks.enumerate() {
                eq.set_gain_db(band, if (8..20).contains(&i) { -48.0 } else { 0.0 });
                eq.process(l, r);
            }
            let step = |x: &[f32]| {
                x.windows(2)
                    .map(|w| (w[1] - w[0]).abs())
                    .fold(0.0, f32::max)
            };
            assert!(
                step(&left) < 2.0 * step(&input),
                "{hz} Hz: {} against {}",
                step(&left),
                step(&input)
            );
            assert_eq!(left[..BLOCK * 8], input[..BLOCK * 8], "flat is bit exact");
            assert_eq!(left[BLOCK * 28..], input[BLOCK * 28..], "and flat again");
        }
    }

    #[test]
    fn gains_are_clamped_to_the_kill_and_boost_range() {
        let mut eq = ThreeBandEq::new();
        eq.set_gain_db(1, -999.0);
        assert_eq!(eq.gain_db(1), ThreeBandEq::MIN_DB);
        eq.set_gain_db(0, 99.0);
        assert_eq!(eq.gain_db(0), ThreeBandEq::MAX_DB);
        eq.set_gain_db(9, 1.0);
        assert_eq!(
            eq.gain_db(2),
            1.0,
            "out-of-range band addresses the high band"
        );
    }
}
