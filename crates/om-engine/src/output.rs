//! Maps the engine's fixed outputs (0/1 master, 2/3 headphone cue) onto chosen stereo pairs of the
//! device. Pair `p` is device channels `2p` and `2p + 1`. Engine channel 4 is LTC timecode audio,
//! written to one chosen device channel and never into the master or cue pair.
//!
//! Threads: [`OutputPairs`] setters are atomics for the control thread. [`OutputRouter::process`]
//! runs on the audio thread after `prepare`.

use crate::callback::AudioCallback;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

/// Pair value meaning "no output".
pub const NO_PAIR: i32 = -1;
const ENGINE_CHANNELS: usize = 5;
const LTC: usize = 4;

#[derive(Debug)]
struct PairCells {
    master: AtomicI32,
    cue: AtomicI32,
    /// Device channel for LTC, or [`NO_PAIR`] for none.
    ltc: AtomicI32,
    /// Channels of the device last rendered to; 0 before the first block.
    device_channels: AtomicI32,
}

/// Control-thread handle to the pair selection.
#[derive(Debug, Clone)]
pub struct OutputPairs {
    cells: Arc<PairCells>,
}

impl OutputPairs {
    pub fn set_master_pair(&self, pair: i32) {
        self.cells.master.store(pair, Ordering::Relaxed);
    }

    pub fn set_cue_pair(&self, pair: i32) {
        self.cells.cue.store(pair, Ordering::Relaxed);
    }

    /// Sends LTC to device channel `channel` (0-based), or nowhere.
    pub fn set_ltc_channel(&self, channel: Option<usize>) {
        let value = channel
            .and_then(|c| i32::try_from(c).ok())
            .unwrap_or(NO_PAIR);
        self.cells.ltc.store(value, Ordering::Relaxed);
    }

    /// Channels of the running device; 0 before it has rendered.
    pub fn device_channels(&self) -> usize {
        usize::try_from(self.cells.device_channels.load(Ordering::Relaxed)).unwrap_or(0)
    }

    pub fn master_pair(&self) -> i32 {
        self.cells.master.load(Ordering::Relaxed)
    }

    pub fn cue_pair(&self) -> i32 {
        self.cells.cue.load(Ordering::Relaxed)
    }
}

pub struct OutputRouter {
    cells: Arc<PairCells>,
    scratch: [Vec<f32>; ENGINE_CHANNELS],
}

impl OutputRouter {
    /// Master on pair 0 and cue on pair 1. Control thread.
    pub fn new() -> (Self, OutputPairs) {
        let cells = Arc::new(PairCells {
            master: AtomicI32::new(0),
            cue: AtomicI32::new(1),
            ltc: AtomicI32::new(NO_PAIR),
            device_channels: AtomicI32::new(0),
        });
        let router = Self {
            cells: Arc::clone(&cells),
            scratch: std::array::from_fn(|_| Vec::new()),
        };
        (router, OutputPairs { cells })
    }

    /// Router that reads its pair selection from `pairs`, so a device can be reopened without losing
    /// the control handle's settings. Control thread.
    pub fn with_pairs(pairs: &OutputPairs) -> Self {
        Self {
            cells: Arc::clone(&pairs.cells),
            scratch: std::array::from_fn(|_| Vec::new()),
        }
    }

    /// Control thread. Sizes the engine scratch for `max_block_size` frames per chunk.
    pub fn prepare(&mut self, max_block_size: usize) {
        for buffer in &mut self.scratch {
            buffer.clear();
            buffer.resize(max_block_size.max(1), 0.0);
        }
    }

    /// Renders `source` in chunks and writes the master and cue pairs into `device_out`. Unrouted
    /// device channels are silenced. A mono device (fewer than two outputs) gets the source
    /// directly, with no pair mapping.
    pub fn process(
        &mut self,
        source: &mut dyn AudioCallback,
        device_out: &mut [&mut [f32]],
        num_samples: usize,
    ) {
        let channels = i32::try_from(device_out.len()).unwrap_or(i32::MAX);
        self.cells
            .device_channels
            .store(channels, Ordering::Relaxed);
        if device_out.len() < 2 {
            match device_out {
                [] => source.process(&[], &mut []),
                [mono, ..] => source.process(&[], &mut [&mut mono[..num_samples]]),
            }
            return;
        }
        let chunk = self.scratch[0].len();
        if chunk == 0 {
            // prepare() not called yet: silence rather than loop without progress.
            for channel in device_out.iter_mut() {
                channel[..num_samples].fill(0.0);
            }
            return;
        }
        // One read per block so the pair cannot change between chunks.
        let master = self.cells.master.load(Ordering::Relaxed);
        let cue = self.cells.cue.load(Ordering::Relaxed);
        let ltc = self.cells.ltc.load(Ordering::Relaxed);
        // The source renders the LTC channel only when it has somewhere to go.
        let target = ltc_target(ltc, device_out.len(), master, cue);
        let used = if target.is_some() {
            ENGINE_CHANNELS
        } else {
            LTC
        };
        let mut done = 0;
        while done < num_samples {
            let n = chunk.min(num_samples - done);
            {
                let [a, b, c, d, e] = &mut self.scratch;
                let mut engine: [&mut [f32]; ENGINE_CHANNELS] = [
                    &mut a[..n],
                    &mut b[..n],
                    &mut c[..n],
                    &mut d[..n],
                    &mut e[..n],
                ];
                source.process(&[], &mut engine[..used]);
            }
            route(device_out, &self.scratch, done, n, master, cue);
            if let Some(channel) = target {
                device_out[channel][done..done + n].copy_from_slice(&self.scratch[LTC][..n]);
            }
            done += n;
        }
    }
}

fn route(
    device_out: &mut [&mut [f32]],
    scratch: &[Vec<f32>; ENGINE_CHANNELS],
    offset: usize,
    n: usize,
    master: i32,
    cue: i32,
) {
    for channel in device_out.iter_mut() {
        channel[offset..offset + n].fill(0.0);
    }
    copy_pair(device_out, scratch, master, 0, offset, n);
    if cue != master {
        copy_pair(device_out, scratch, cue, 2, offset, n);
    }
}

/// The device channel LTC may use: it must exist and carry neither the master nor the cue.
pub fn ltc_target(ltc: i32, channels: usize, master: i32, cue: i32) -> Option<usize> {
    let channel = usize::try_from(ltc).ok().filter(|&c| c < channels)?;
    let pair = i32::try_from(channel / 2).ok()?;
    // A pair that does not fit the device is silent, so its channel is free.
    let occupied = (pair == master || pair == cue) && (channel | 1) < channels;
    (!occupied).then_some(channel)
}

/// Copies engine channels `first` and `first + 1` onto device pair `pair`. An out-of-range pair is
/// ignored so a stale preference cannot write past the device.
fn copy_pair(
    device_out: &mut [&mut [f32]],
    scratch: &[Vec<f32>; ENGINE_CHANNELS],
    pair: i32,
    first: usize,
    offset: usize,
    n: usize,
) {
    let Ok(pair) = usize::try_from(pair) else {
        return;
    };
    if pair * 2 + 1 >= device_out.len() {
        return;
    }
    for side in 0..2 {
        device_out[pair * 2 + side][offset..offset + n]
            .copy_from_slice(&scratch[first + side][..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes each channel's number and counts the channels it was given.
    struct Numbered(usize);

    impl AudioCallback for Numbered {
        fn process(&mut self, _: &[&[f32]], outputs: &mut [&mut [f32]]) {
            self.0 = outputs.len();
            for (c, out) in outputs.iter_mut().enumerate() {
                out.fill(c as f32 + 1.0);
            }
        }
    }

    #[test]
    fn ltc_reaches_its_channel_and_is_only_asked_for_when_routed() {
        let (mut router, pairs) = OutputRouter::new();
        router.prepare(8);
        let mut source = Numbered(0);
        let mut buffers = vec![vec![0.0f32; 8]; 6];
        let mut run = |source: &mut Numbered| {
            let mut out: Vec<&mut [f32]> = buffers.iter_mut().map(Vec::as_mut_slice).collect();
            router.process(source, &mut out, 8);
            buffers.iter().map(|b| b[7]).collect::<Vec<_>>()
        };
        assert_eq!(run(&mut source), [1.0, 2.0, 3.0, 4.0, 0.0, 0.0]);
        assert_eq!(source.0, 4);
        pairs.set_ltc_channel(Some(5));
        assert_eq!(run(&mut source), [1.0, 2.0, 3.0, 4.0, 0.0, 5.0]);
        assert_eq!(source.0, 5);
    }

    #[test]
    fn ltc_never_lands_on_music_or_headphones() {
        assert_eq!(ltc_target(4, 6, 0, 1), Some(4));
        assert_eq!(ltc_target(1, 6, 0, 1), None);
        assert_eq!(ltc_target(2, 6, 0, 1), None);
        assert_eq!(ltc_target(2, 4, 0, NO_PAIR), Some(2));
        assert_eq!(ltc_target(6, 6, 0, 1), None);
        assert_eq!(ltc_target(NO_PAIR, 6, 0, 1), None);
    }
}
