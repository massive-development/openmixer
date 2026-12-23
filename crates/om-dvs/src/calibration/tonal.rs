//! Block-wise timecode recognition and noise estimate.

use crate::decoder::{pair, MAX_SPEED, MIN_SPEED, POSITION_SECONDS};
use crate::signal::DEFAULT_VINYL_SECONDS;
use crate::tone::{self, Window};

const MIN_PURITY: f64 = 0.8;

#[derive(Default)]
pub(crate) struct Tonal {
    /// Share of blocks that read as timecode.
    pub locked_share: f64,
    /// Share of blocks, among those, with the pilot on the right.
    pub swapped_share: f64,
    /// Mean power not explained by the tones, both channels summed.
    pub residual_power: f64,
}

struct Block {
    swapped: bool,
    residual: f64,
}

fn block(
    left: &[f32],
    right: &[f32],
    window: &Window,
    rate: f64,
    work: &mut [f32],
) -> Option<Block> {
    let pilot = pair::find_pilot(left, right, window)?;
    let speed = pilot.speed(rate);
    let position = pilot.position_tone(window, work)?;
    let readable = (MIN_SPEED..=MAX_SPEED).contains(&speed)
        && pilot.direction().is_some()
        && pilot.tone.purity >= MIN_PURITY
        && position.purity >= MIN_PURITY
        && pair::encoded_position(&pilot.tone, &position, DEFAULT_VINYL_SECONDS).is_some();
    readable.then(|| Block {
        swapped: pilot.swapped,
        residual: pilot.tone.residual() + position.residual(),
    })
}

/// Number of frames in one analysis block.
pub(crate) fn block_frames(sample_rate: f64) -> usize {
    (POSITION_SECONDS * sample_rate).round() as usize
}

pub(crate) fn analyse(left: &[f32], right: &[f32], sample_rate: f64) -> Tonal {
    let window = Window::new(block_frames(sample_rate));
    let mut work = vec![0.0; window.len()];
    let blocks = left
        .chunks_exact(window.len())
        .zip(right.chunks_exact(window.len()));
    let total = blocks.len().max(1) as f64;
    let found: Vec<Block> = blocks
        .filter(|(l, r)| tone::stats(l).1 > 0.0 && tone::stats(r).1 > 0.0)
        .filter_map(|(l, r)| block(l, r, &window, sample_rate, &mut work))
        .collect();
    let count = found.len().max(1) as f64;
    Tonal {
        locked_share: found.len() as f64 / total,
        swapped_share: found.iter().filter(|b| b.swapped).count() as f64 / count,
        residual_power: found.iter().map(|b| b.residual).sum::<f64>() / count,
    }
}
