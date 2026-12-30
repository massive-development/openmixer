//! Block-wise timecode recognition and noise estimate.

use crate::decoder::{pair, MAX_SPEED, MIN_SPEED, POSITION_SECONDS};
use crate::signal::DEFAULT_VINYL_SECONDS;
use crate::tone::{self, Window};

const MIN_PURITY: f64 = 0.8;
/// Blocks needed to judge which way the position moves.
const MIN_TREND_BLOCKS: usize = 6;
/// A position trend below this (record seconds per second) says nothing about direction.
const MIN_TREND: f64 = 0.1;
/// How many standard errors the trend must be clear of zero.
const TREND_CONFIDENCE: f64 = 4.0;
/// Share of blocks that must agree on the marker's direction.
const DIRECTION_SHARE: f64 = 0.9;

#[derive(Default)]
pub(crate) struct Tonal {
    /// Share of blocks that read as timecode.
    pub locked_share: f64,
    /// Share of blocks, among those, with the pilot on the right.
    pub swapped_share: f64,
    /// Mean power not explained by the tones, both channels summed.
    pub residual_power: f64,
    /// The position runs the other way from the direction marker: one channel is inverted.
    pub inverted: bool,
}

struct Block {
    swapped: bool,
    residual: f64,
    /// Seconds from the start of the capture.
    time: f64,
    position: f64,
    direction: f64,
}

fn block(
    left: &[f32],
    right: &[f32],
    window: &Window,
    rate: f64,
    work: &mut [f32],
    time: f64,
) -> Option<Block> {
    let pilot = pair::find_pilot(left, right, window)?;
    let speed = pilot.speed(rate);
    let position = pilot.position_tone(window, work)?;
    let readable = (MIN_SPEED..=MAX_SPEED).contains(&speed)
        && pilot.tone.purity >= MIN_PURITY
        && position.purity >= MIN_PURITY;
    let direction = pilot.direction().filter(|_| readable)?;
    Some(Block {
        swapped: pilot.swapped,
        residual: pilot.tone.residual() + position.residual(),
        time,
        position: pair::encoded_position(&pilot.tone, &position, DEFAULT_VINYL_SECONDS)?,
        direction,
    })
}

/// Least squares slope of position over time, and its standard error.
fn trend(blocks: &[Block]) -> Option<(f64, f64)> {
    if blocks.len() < MIN_TREND_BLOCKS {
        return None;
    }
    let n = blocks.len() as f64;
    let mean_t = blocks.iter().map(|b| b.time).sum::<f64>() / n;
    let mean_p = blocks.iter().map(|b| b.position).sum::<f64>() / n;
    let spread: f64 = blocks.iter().map(|b| (b.time - mean_t).powi(2)).sum();
    let cross: f64 = blocks
        .iter()
        .map(|b| (b.time - mean_t) * (b.position - mean_p))
        .sum();
    let slope = cross / spread;
    let residual: f64 = blocks
        .iter()
        .map(|b| (b.position - mean_p - slope * (b.time - mean_t)).powi(2))
        .sum();
    Some((slope, (residual / (n - 2.0) / spread).sqrt()))
}

/// Whether the marker says one way and the record is clearly moving the other.
fn inverted(blocks: &[Block]) -> bool {
    let n = blocks.len() as f64;
    let marker = blocks.iter().map(|b| b.direction).sum::<f64>() / n.max(1.0);
    if marker.abs() < 2.0 * DIRECTION_SHARE - 1.0 {
        return false;
    }
    trend(blocks).is_some_and(|(slope, error)| {
        slope.abs() > MIN_TREND.max(TREND_CONFIDENCE * error) && slope.signum() != marker.signum()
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
    let step = window.len() as f64 / sample_rate;
    let found: Vec<Block> = blocks
        .enumerate()
        .filter(|(_, (l, r))| tone::stats(l).1 > 0.0 && tone::stats(r).1 > 0.0)
        .filter_map(|(i, (l, r))| block(l, r, &window, sample_rate, &mut work, i as f64 * step))
        .collect();
    let count = found.len().max(1) as f64;
    Tonal {
        locked_share: found.len() as f64 / total,
        swapped_share: found.iter().filter(|b| b.swapped).count() as f64 / count,
        residual_power: found.iter().map(|b| b.residual).sum::<f64>() / count,
        inverted: inverted(&found),
    }
}
