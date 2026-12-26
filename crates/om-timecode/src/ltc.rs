//! Linear timecode: an 80-bit word per frame, biphase-mark coded as audio.
//! Every bit cell starts with a level change; a one adds a second change in the middle.

use crate::frame::{FrameRate, Timecode};

pub const LTC_BITS: usize = 80;
/// Bits 64..80 as sent: 0011 1111 1111 1101 (bit 64 in the low end here).
const SYNC_WORD: u16 = 0xBFFC;

fn put(word: &mut u128, at: u32, width: u32, value: u8) {
    *word |= u128::from(u32::from(value) & ((1 << width) - 1)) << at;
}

/// The 80 bits of one frame, bit 0 (sent first) in the lowest position. User bits are zero.
pub fn ltc_bits(tc: Timecode, rate: FrameRate) -> u128 {
    let mut word = 0u128;
    put(&mut word, 0, 4, tc.frames % 10);
    put(&mut word, 8, 2, tc.frames / 10);
    put(&mut word, 10, 1, u8::from(rate.drop_frame()));
    put(&mut word, 16, 4, tc.seconds % 10);
    put(&mut word, 24, 3, tc.seconds / 10);
    put(&mut word, 32, 4, tc.minutes % 10);
    put(&mut word, 40, 3, tc.minutes / 10);
    put(&mut word, 48, 4, tc.hours % 10);
    put(&mut word, 56, 2, tc.hours / 10);
    word |= u128::from(SYNC_WORD) << 64;
    // Polarity correction keeps the count of ones even, so every frame starts at the same level.
    if word.count_ones() % 2 == 1 {
        let correction = if rate == FrameRate::F25 { 59 } else { 27 };
        word |= 1 << correction;
    }
    word
}

/// Renders LTC for a media clock. Safe on the audio thread: no allocation.
#[derive(Debug, Default)]
pub struct LtcGenerator {
    half_cell: Option<i64>,
    high: bool,
    frame: u64,
    rate: FrameRate,
    word: u128,
}

impl LtcGenerator {
    /// Fills `out`, where sample `i` is at media time `start + i * step` seconds.
    pub fn render(&mut self, out: &mut [f32], start: f64, step: f64, rate: FrameRate, level: f32) {
        if rate != self.rate {
            self.reset();
            self.rate = rate;
        }
        let halves_per_second = rate.fps() * (LTC_BITS * 2) as f64;
        for (i, sample) in out.iter_mut().enumerate() {
            let at = ((start + i as f64 * step) * halves_per_second + 1e-6).floor() as i64;
            self.advance(at);
            *sample = if self.high { level } else { -level };
        }
    }

    /// Forgets the phase, after a stop or a jump.
    pub fn reset(&mut self) {
        self.half_cell = None;
    }

    fn advance(&mut self, at: i64) {
        // Rounding between blocks may step one half cell back; that is not a new edge.
        if matches!(self.half_cell, Some(last) if at == last || at == last - 1) {
            return;
        }
        let bits = LTC_BITS as i64;
        let per_day = self.rate.frames_per_day() as i64;
        let frame = at.div_euclid(bits * 2).rem_euclid(per_day) as u64;
        if self.half_cell.is_none() || frame != self.frame {
            self.frame = frame;
            self.word = ltc_bits(Timecode::from_frame(frame, self.rate), self.rate);
        }
        let middle = at.rem_euclid(2) == 1;
        let bit = at.rem_euclid(bits * 2) / 2;
        if !middle || self.word >> bit & 1 == 1 {
            self.high = !self.high;
        }
        self.half_cell = Some(at);
    }
}

/// Reads LTC audio back, for tests and signal checks. Follows the bit rate, so varispeed decodes.
#[derive(Debug, Default)]
pub struct LtcDecoder {
    high: bool,
    since_edge: u32,
    /// Running estimate of a full bit cell, in samples.
    cell: f32,
    half_seen: bool,
    word: u128,
    filled: usize,
}

impl LtcDecoder {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            cell: (sample_rate / (30.0 * LTC_BITS as f64)) as f32,
            ..Self::default()
        }
    }

    /// Feeds one sample; returns the frame that just ended, if the sync word completed.
    pub fn push(&mut self, sample: f32) -> Option<Timecode> {
        self.since_edge += 1;
        let high = sample > 0.0;
        if high == self.high {
            return None;
        }
        self.high = high;
        let gap = std::mem::take(&mut self.since_edge) as f32;
        if gap > self.cell * 0.75 {
            // A whole cell without a middle edge: a zero.
            self.half_seen = false;
            self.cell += (gap.min(self.cell * 1.5) - self.cell) * 0.25;
            self.shift(0)
        } else if self.half_seen {
            self.half_seen = false;
            self.shift(1)
        } else {
            self.half_seen = true;
            None
        }
    }

    fn shift(&mut self, bit: u128) -> Option<Timecode> {
        self.word = self.word >> 1 | bit << (LTC_BITS - 1);
        self.filled = (self.filled + 1).min(LTC_BITS);
        if self.filled < LTC_BITS || (self.word >> 64) as u16 != SYNC_WORD {
            return None;
        }
        let get = |at: u32, width: u32| (self.word >> at) as u8 & ((1 << width) - 1);
        Some(Timecode {
            frames: get(0, 4) + 10 * get(8, 2),
            seconds: get(16, 4) + 10 * get(24, 3),
            minutes: get(32, 4) + 10 * get(40, 3),
            hours: get(48, 4) + 10 * get(56, 2),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(signal: &[f32], sample_rate: f64) -> Vec<Timecode> {
        let mut decoder = LtcDecoder::new(sample_rate);
        signal.iter().filter_map(|&s| decoder.push(s)).collect()
    }

    fn render(start: f64, speed: f64, rate: FrameRate, sample_rate: f64) -> Vec<f32> {
        let mut generator = LtcGenerator::default();
        let mut out = vec![0.0; sample_rate as usize];
        for (i, block) in out.chunks_mut(256).enumerate() {
            let at = start + (i * 256) as f64 * speed / sample_rate;
            generator.render(block, at, speed / sample_rate, rate, 0.5);
        }
        out
    }

    fn assert_counts_up(frames: &[Timecode], rate: FrameRate) {
        for pair in frames.windows(2) {
            assert_eq!(
                pair[1].to_frame(rate),
                pair[0].to_frame(rate) + 1,
                "{rate:?}"
            );
        }
    }

    #[test]
    fn every_rate_decodes_to_consecutive_frames() {
        for rate in FrameRate::ALL {
            for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
                let frames = decode(&render(3599.5, 1.0, rate, sample_rate), sample_rate);
                assert!(
                    frames.len() as f64 >= rate.fps() - 3.0,
                    "{rate:?} {}",
                    frames.len()
                );
                assert_counts_up(&frames, rate);
                let first = Timecode::at(3599.5, rate).to_frame(rate);
                assert!((first..first + 3).contains(&frames[0].to_frame(rate)));
            }
        }
    }

    #[test]
    fn varispeed_changes_how_fast_frames_pass_not_their_order() {
        for speed in [0.92, 1.08, 1.5] {
            let frames = decode(&render(10.0, speed, FrameRate::F25, 48_000.0), 48_000.0);
            assert!(
                (frames.len() as f64 - 25.0 * speed).abs() < 3.0,
                "{}",
                frames.len()
            );
            assert_counts_up(&frames, FrameRate::F25);
        }
    }

    #[test]
    fn a_jump_is_picked_up_within_two_frames() {
        let mut signal = render(10.0, 1.0, FrameRate::F30, 48_000.0);
        signal.extend(render(100.0, 1.0, FrameRate::F30, 48_000.0));
        let frames = decode(&signal, 48_000.0);
        assert!(frames.iter().any(|t| t.to_string() == "00:01:40:02"));
    }

    #[test]
    fn every_frame_has_an_even_number_of_ones() {
        for i in 0..3000 {
            let word = ltc_bits(Timecode::from_frame(i, FrameRate::F25), FrameRate::F25);
            assert_eq!(word.count_ones() % 2, 0);
        }
    }

    #[test]
    fn rendering_does_not_allocate() {
        let mut generator = LtcGenerator::default();
        let mut out = [0.0; 512];
        assert_no_alloc::assert_no_alloc(|| {
            generator.render(&mut out, 1.0, 1.0 / 48_000.0, FrameRate::F30, 0.5);
        });
    }
}
