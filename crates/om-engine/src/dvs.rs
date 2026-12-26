//! The engine's half of the digital vinyl system: the status readers see, and *thru*, which mixes
//! the DVS input into the master output so ordinary records can be played.
//!
//! Threads: [`DvsThruTap::push`] runs on the input device's callback, the mixing on the output
//! audio thread, and [`DvsLink`] is atomics for the control side. Nothing locks or allocates after
//! [`create`].

use crate::mixer::pdc::{self, CompDelay};
use om_core::DvsSnapshot;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

/// Ring size in samples: one second of stereo at 96 kHz.
pub const THRU_RING_SAMPLES: usize = 96_000 * 2;
/// Queued frames beyond one block before the oldest are skipped, so latency stays bounded.
const MAX_BACKLOG_FRAMES: usize = 4_096;

/// State shared between the input callback, the audio thread and the control side.
#[derive(Debug, Default)]
pub struct DvsLink {
    thru: AtomicBool,
    input_rate: AtomicU32,
    output_rate: AtomicU32,
    dropped: AtomicU64,
    enabled: AtomicBool,
    locked: AtomicBool,
    position: AtomicU64,
    speed: AtomicU64,
    remaining: AtomicU64,
}

impl DvsLink {
    /// Mixes the input into master while true.
    pub fn set_thru(&self, on: bool) {
        self.thru.store(on, Relaxed);
    }

    pub fn thru(&self) -> bool {
        self.thru.load(Relaxed)
    }

    /// The input device's rate; thru resamples from it. Zero means "same as the output".
    pub fn set_input_rate(&self, hz: u32) {
        self.input_rate.store(hz, Relaxed);
    }

    /// The output rate the engine was prepared at; zero before that.
    pub fn output_rate(&self) -> u32 {
        self.output_rate.load(Relaxed)
    }

    /// Input frames thru lost because the ring was full.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// Stores what the DVS service last measured; readers get it in the engine snapshot.
    pub fn publish(&self, status: DvsSnapshot) {
        self.enabled.store(status.enabled, Relaxed);
        self.locked.store(status.locked, Relaxed);
        self.position.store(status.position_s.to_bits(), Relaxed);
        self.speed.store(status.speed.to_bits(), Relaxed);
        self.remaining.store(status.remaining_s.to_bits(), Relaxed);
    }

    pub fn status(&self) -> DvsSnapshot {
        DvsSnapshot {
            enabled: self.enabled.load(Relaxed),
            locked: self.locked.load(Relaxed),
            position_s: f64::from_bits(self.position.load(Relaxed)),
            speed: f64::from_bits(self.speed.load(Relaxed)),
            remaining_s: f64::from_bits(self.remaining.load(Relaxed)),
        }
    }
}

/// Input-callback half of thru. There is exactly one; its owner lends it to the open stream.
pub struct DvsThruTap {
    tx: rtrb::Producer<f32>,
    link: Arc<DvsLink>,
}

impl DvsThruTap {
    /// Input thread. Queues whole interleaved stereo frames while thru is on; never blocks or
    /// allocates. Non-finite samples become silence so they cannot poison the master.
    pub fn push(&mut self, interleaved: &[f32]) {
        if !self.link.thru() {
            return;
        }
        let offered = interleaved.len() & !1;
        let take = offered.min(self.tx.slots()) & !1;
        if take > 0 {
            if let Ok(chunk) = self.tx.write_chunk_uninit(take) {
                chunk.fill_from_iter(interleaved.iter().map(|&s| finite(s)));
            }
        }
        if take < offered {
            self.link
                .dropped
                .fetch_add(((offered - take) / 2) as u64, Relaxed);
        }
    }
}

/// Output audio-thread half: a small linear resampler over the ring.
pub(crate) struct DvsThruAudio {
    rx: rtrb::Consumer<f32>,
    link: Arc<DvsLink>,
    output_rate: f64,
    prev: [f32; 2],
    next: [f32; 2],
    /// Fraction of the way from `prev` to `next`; 2.0 asks for both.
    phase: f64,
    primed: bool,
    /// The block's resampled input, delayed with the decks before it joins master.
    bus: [Vec<f32>; 2],
    delay: CompDelay,
}

/// The ring pair and shared state; call off the audio thread.
pub(crate) fn create() -> (DvsThruTap, DvsThruAudio, Arc<DvsLink>) {
    let (tx, rx) = rtrb::RingBuffer::new(THRU_RING_SAMPLES);
    let link = Arc::new(DvsLink::default());
    let tap = DvsThruTap {
        tx,
        link: Arc::clone(&link),
    };
    let audio = DvsThruAudio {
        rx,
        link: Arc::clone(&link),
        output_rate: 0.0,
        prev: [0.0; 2],
        next: [0.0; 2],
        phase: 2.0,
        primed: false,
        bus: [Vec::new(), Vec::new()],
        delay: CompDelay::default(),
    };
    (tap, audio, link)
}

impl DvsThruAudio {
    pub fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        self.bus = [vec![0.0; max_block], vec![0.0; max_block]];
        // Channel and master compensation add up, each to its own bound.
        self.delay.prepare(2 * pdc::max_frames(sample_rate));
        self.output_rate = sample_rate;
        self.link.output_rate.store(sample_rate as u32, Relaxed);
    }

    /// Audio thread. Adds the queued input to the master block (at most the prepared size) at
    /// `gain`, `delay` frames late to stay with the plugin-compensated decks.
    pub fn mix_into(&mut self, left: &mut [f32], right: &mut [f32], gain: f32, delay: usize) {
        let [bus_l, bus_r] = &mut self.bus;
        let (mut bus_l, mut bus_r) = (std::mem::take(bus_l), std::mem::take(bus_r));
        let n = left.len().min(bus_l.len());
        bus_l[..n].fill(0.0);
        bus_r[..n].fill(0.0);
        self.resample(&mut bus_l[..n], &mut bus_r[..n], gain);
        self.delay.process(&mut bus_l[..n], &mut bus_r[..n], delay);
        let dst = left.iter_mut().zip(right.iter_mut());
        for ((l, r), (x, y)) in dst.zip(bus_l[..n].iter().zip(&bus_r[..n])) {
            *l += x;
            *r += y;
        }
        self.bus = [bus_l, bus_r];
    }

    fn resample(&mut self, left: &mut [f32], right: &mut [f32], gain: f32) {
        if !self.link.thru() {
            self.clear();
            return;
        }
        let step = self.step();
        let need = (left.len() as f64 * step).ceil() as usize + 1;
        self.trim(need);
        if !self.primed && self.rx.slots() / 2 < need {
            return;
        }
        self.primed = true;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if !self.advance() {
                return;
            }
            let t = self.phase as f32;
            *l += gain * (self.prev[0] + (self.next[0] - self.prev[0]) * t);
            *r += gain * (self.prev[1] + (self.next[1] - self.prev[1]) * t);
            self.phase += step;
        }
    }

    /// Input frames per output frame.
    fn step(&self) -> f64 {
        let input = f64::from(self.link.input_rate.load(Relaxed));
        if input <= 0.0 || self.output_rate <= 0.0 {
            return 1.0;
        }
        (input / self.output_rate).clamp(0.25, 4.0)
    }

    /// Moves along the ring until `phase` is between `prev` and `next`; false on underrun.
    fn advance(&mut self) -> bool {
        while self.phase >= 1.0 {
            let (Ok(l), Ok(r)) = (self.rx.pop(), self.rx.pop()) else {
                self.primed = false;
                return false;
            };
            self.prev = self.next;
            self.next = [l, r];
            self.phase -= 1.0;
        }
        true
    }

    /// Skips the oldest frames when the input clock has run ahead.
    fn trim(&mut self, need: usize) {
        let queued = self.rx.slots() / 2;
        if queued > need + MAX_BACKLOG_FRAMES {
            self.discard((queued - need) * 2);
        }
    }

    fn discard(&mut self, samples: usize) {
        if let Ok(chunk) = self.rx.read_chunk(samples) {
            chunk.commit_all();
        }
    }

    /// Drops everything queued so a later enable does not play stale audio.
    fn clear(&mut self) {
        let queued = self.rx.slots() & !1;
        if queued > 0 {
            self.discard(queued);
        }
        self.prev = [0.0; 2];
        self.next = [0.0; 2];
        self.phase = 2.0;
        self.primed = false;
    }
}

fn finite(sample: f32) -> f32 {
    if sample.is_finite() {
        sample
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mix(audio: &mut DvsThruAudio, frames: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
        audio.mix_into(&mut l, &mut r, 1.0, 0);
        (l, r)
    }

    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|n| [n as f32 / 1_000.0, -(n as f32) / 1_000.0])
            .collect()
    }

    #[test]
    fn equal_rates_pass_the_input_through_unchanged() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        tap.push(&ramp(64));
        let (l, r) = mix(&mut audio, 32);
        for n in 0..32 {
            assert_eq!((l[n], r[n]), (n as f32 / 1_000.0, -(n as f32) / 1_000.0));
        }
    }

    #[test]
    fn a_slower_input_is_resampled_to_the_output_rate() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(96_000.0, 8_192);
        link.set_input_rate(48_000);
        link.set_thru(true);
        tap.push(&ramp(64));
        let (l, _) = mix(&mut audio, 32);
        assert!((l[2] - 0.001).abs() < 1e-6, "{}", l[2]);
        assert!((l[3] - 0.0015).abs() < 1e-6, "{}", l[3]);
    }

    #[test]
    fn thru_is_delayed_with_the_compensated_decks() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        tap.push(&ramp(64));
        let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
        audio.mix_into(&mut l, &mut r, 1.0, 5);
        assert_eq!(l[..5], [0.0; 5]);
        assert_eq!(l[8], 3.0 / 1_000.0);
    }

    #[test]
    fn disabled_thru_is_silent_and_keeps_nothing_for_later() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        tap.push(&ramp(64));
        assert_eq!(mix(&mut audio, 16).0, vec![0.0; 16], "never enabled");
        link.set_thru(true);
        tap.push(&ramp(64));
        link.set_thru(false);
        assert_eq!(mix(&mut audio, 16).0, vec![0.0; 16]);
        link.set_thru(true);
        assert_eq!(mix(&mut audio, 16).0, vec![0.0; 16], "stale audio cleared");
    }

    #[test]
    fn a_runaway_backlog_is_trimmed_and_an_overfull_ring_counts_drops() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        tap.push(&vec![0.1; THRU_RING_SAMPLES + 20]);
        assert_eq!(link.dropped_frames(), 10);
        mix(&mut audio, 256);
        assert!(audio.rx.slots() / 2 <= 256 + MAX_BACKLOG_FRAMES);
    }

    #[test]
    fn non_finite_input_becomes_silence() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        tap.push(&[f32::NAN, f32::INFINITY, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5]);
        let (l, r) = mix(&mut audio, 2);
        assert_eq!((l[0], r[0]), (0.0, 0.0));
        assert_eq!(l[1], 0.5);
    }

    #[test]
    fn the_status_round_trips() {
        let (_, _, link) = create();
        let status = DvsSnapshot {
            enabled: true,
            locked: true,
            position_s: 12.5,
            speed: -0.5,
            remaining_s: 100.0,
        };
        link.publish(status);
        assert_eq!(link.status(), status);
    }
}
