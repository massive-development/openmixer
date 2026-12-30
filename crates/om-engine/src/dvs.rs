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
/// Peak the master is held to while thru adds to it: -1 dBFS.
pub const THRU_CEILING: f32 = 0.891_250_9;
/// How fast the limiter lets go.
const RELEASE_SECONDS: f64 = 0.1;
/// Queued frames beyond one block before the oldest are skipped, so latency stays bounded.
const MAX_BACKLOG_FRAMES: usize = 4_096;
/// Audio kept beyond the block being rendered: one input block (a late one must not leave a gap)
/// and this margin, at most so many frames.
const SPARE_MARGIN_SECONDS: f64 = 0.005;
const MAX_SPARE_FRAMES: usize = 4_096;
/// Time constant of the fill average, long against the jitter of block arrivals.
const FILL_AVERAGE_SECONDS: f64 = 0.5;
/// Time in which a fill error is worked off.
const FILL_CORRECTION_SECONDS: f64 = 2.0;
/// Most the resampling ratio is bent to follow the input's clock: under 9 cents.
const MAX_DRIFT_CORRECTION: f64 = 0.005;

/// State shared between the input callback, the audio thread and the control side.
#[derive(Debug, Default)]
pub struct DvsLink {
    thru: AtomicBool,
    input_rate: AtomicU32,
    output_rate: AtomicU32,
    /// Frames in the last output block, for latency compensation.
    output_frames: AtomicU32,
    /// Frames in the last input block: how much audio arrives at once.
    input_frames: AtomicU32,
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

    /// Seconds of audio in one output block: how far the engine runs ahead of the speakers,
    /// not counting the device's own buffering. Zero before audio runs.
    pub fn output_block_seconds(&self) -> f64 {
        match self.output_rate() {
            0 => 0.0,
            rate => f64::from(self.output_frames.load(Relaxed)) / f64::from(rate),
        }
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
        self.link.input_frames.store((offered / 2) as u32, Relaxed);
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

/// Stereo-linked peak limiter: the gain drops at once when a frame would pass the ceiling, and
/// recovers over [`RELEASE_SECONDS`]. No lookahead, so no added latency.
struct Limiter {
    gain: f32,
    release: f32,
}

impl Limiter {
    fn new(sample_rate: f64) -> Self {
        let release = if sample_rate > 0.0 {
            1.0 - (-1.0 / (RELEASE_SECONDS * sample_rate)).exp()
        } else {
            1.0
        };
        Self {
            gain: 1.0,
            release: release as f32,
        }
    }

    /// Holds the block under the ceiling while `limiting`; otherwise only releases, leaving the
    /// block untouched once the gain is back to one.
    fn process(&mut self, left: &mut [f32], right: &mut [f32], limiting: bool) {
        if !limiting && self.gain >= 1.0 {
            return;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.gain += (1.0 - self.gain) * self.release;
            // Close enough to snap; smaller steps than this round away in `f32`.
            if self.gain > 0.999 {
                self.gain = 1.0;
            }
            if limiting {
                let peak = l.abs().max(r.abs());
                if peak * self.gain > THRU_CEILING {
                    self.gain = THRU_CEILING / peak;
                }
            }
            *l *= self.gain;
            *r *= self.gain;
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
    /// Average frames queued at the start of a block, for drift correction.
    fill: f64,
    limiter: Limiter,
    /// Frames of delayed thru still to reach master after thru goes off.
    tail: usize,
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
        fill: 0.0,
        limiter: Limiter::new(0.0),
        tail: 0,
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
        self.limiter = Limiter::new(sample_rate);
        self.link.output_rate.store(sample_rate as u32, Relaxed);
    }

    /// Audio thread. Adds the queued input to the master block (at most the prepared size) at
    /// `gain`, `delay` frames late to stay with the plugin-compensated decks, and while thru is
    /// heard keeps the sum under [`THRU_CEILING`].
    pub fn mix_into(&mut self, left: &mut [f32], right: &mut [f32], gain: f32, delay: usize) {
        self.link.output_frames.store(left.len() as u32, Relaxed);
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
        let thru = self.link.thru();
        let limiting = thru || self.tail > 0;
        self.tail = if thru {
            delay
        } else {
            self.tail.saturating_sub(n)
        };
        self.limiter.process(left, right, limiting);
    }

    fn resample(&mut self, left: &mut [f32], right: &mut [f32], gain: f32) {
        if !self.link.thru() {
            self.clear();
            return;
        }
        let base = self.step();
        let need = (left.len() as f64 * base).ceil() as usize + 1;
        let target = need + self.spare();
        self.trim(need, target);
        if !self.primed && !self.prime(target) {
            return;
        }
        let step = base * (1.0 + self.drift_correction(target, left.len(), base));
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

    /// Frames to hold back so a late input block does not leave a gap.
    fn spare(&self) -> usize {
        let block = self.link.input_frames.load(Relaxed) as usize;
        (block + self.margin()).min(MAX_SPARE_FRAMES)
    }

    /// The spare's margin in input frames.
    fn margin(&self) -> usize {
        let rate = f64::from(self.link.input_rate.load(Relaxed));
        let rate = if rate > 0.0 { rate } else { self.output_rate };
        (rate * SPARE_MARGIN_SECONDS) as usize
    }

    /// Starts once the target is queued.
    fn prime(&mut self, target: usize) -> bool {
        self.primed = self.rx.slots() / 2 >= target;
        // Assumed on target until the average says otherwise.
        self.fill = target as f64;
        self.primed
    }

    /// How much faster (or slower) than the nominal ratio to read, to hold the queue at
    /// `target` although the two devices' clocks differ.
    fn drift_correction(&mut self, target: usize, frames: usize, step: f64) -> f64 {
        let rate = self.output_rate.max(1.0);
        let block_seconds = frames as f64 / rate;
        let weight = (block_seconds / FILL_AVERAGE_SECONDS).min(1.0);
        self.fill += weight * ((self.rx.slots() / 2) as f64 - self.fill);
        let error = self.fill - target as f64;
        // Block arrivals alone move the average a little.
        let slack = self.margin() as f64 / 2.0;
        let excess = (error.abs() - slack).max(0.0).copysign(error);
        (excess / (FILL_CORRECTION_SECONDS * rate * step))
            .clamp(-MAX_DRIFT_CORRECTION, MAX_DRIFT_CORRECTION)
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

    /// Skips the oldest frames after a stall or a jump the correction cannot work off.
    fn trim(&mut self, need: usize, target: usize) {
        let queued = self.rx.slots() / 2;
        if queued > need + MAX_BACKLOG_FRAMES {
            self.discard((queued - target) * 2);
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

    /// Delivers `samples` as an input device would: in small blocks.
    fn feed(tap: &mut DvsThruTap, samples: &[f32]) {
        samples.chunks(64 * 2).for_each(|block| tap.push(block));
    }

    #[test]
    fn equal_rates_pass_the_input_through_unchanged() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        feed(&mut tap, &ramp(1_024));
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
        feed(&mut tap, &ramp(1_024));
        let (l, _) = mix(&mut audio, 32);
        assert!((l[2] - 0.001).abs() < 1e-6, "{}", l[2]);
        assert!((l[3] - 0.0015).abs() < 1e-6, "{}", l[3]);
    }

    #[test]
    fn thru_is_delayed_with_the_compensated_decks() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        feed(&mut tap, &ramp(1_024));
        let (mut l, mut r) = (vec![0.0; 32], vec![0.0; 32]);
        audio.mix_into(&mut l, &mut r, 1.0, 5);
        assert_eq!(l[..5], [0.0; 5]);
        assert_eq!(l[8], 3.0 / 1_000.0);
    }

    #[test]
    fn disabled_thru_is_silent_and_keeps_nothing_for_later() {
        let (mut tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        feed(&mut tap, &ramp(1_024));
        assert_eq!(mix(&mut audio, 16).0, vec![0.0; 16], "never enabled");
        link.set_thru(true);
        feed(&mut tap, &ramp(1_024));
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
        let mut bad = vec![0.5; 1_024 * 2];
        bad[..2].copy_from_slice(&[f32::NAN, f32::INFINITY]);
        feed(&mut tap, &bad);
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

    fn prepared() -> (DvsThruTap, DvsThruAudio, Arc<DvsLink>) {
        let (tap, mut audio, link) = create();
        audio.prepare(48_000.0, 8_192);
        link.set_thru(true);
        (tap, audio, link)
    }

    #[test]
    fn decks_plus_thru_never_pass_the_ceiling() {
        let (mut tap, mut audio, _link) = prepared();
        feed(&mut tap, &vec![0.9; 4_096 * 2]);
        // A hot master under a hot input: 1.8 without the limiter.
        let (mut l, mut r) = (vec![0.9_f32; 1_024], vec![-0.3_f32; 1_024]);
        audio.mix_into(&mut l, &mut r, 1.0, 0);
        let peak = l.iter().chain(&r).fold(0.0_f32, |m, v| m.max(v.abs()));
        assert!(peak <= THRU_CEILING + 1e-6, "{peak}");
        assert!(
            (l[0] - THRU_CEILING).abs() < 1e-6,
            "no overshoot at the onset"
        );
        // Both channels move together, so the stereo image holds.
        assert!((r[0] / l[0] - 0.6 / 1.8).abs() < 1e-5, "{}", r[0] / l[0]);
    }

    #[test]
    fn delayed_thru_still_draining_after_it_goes_off_stays_under_the_ceiling() {
        let (mut tap, mut audio, link) = prepared();
        feed(&mut tap, &vec![0.9; 1_024 * 2]);
        let (mut l, mut r) = (vec![0.9_f32; 32], vec![0.9_f32; 32]);
        audio.mix_into(&mut l, &mut r, 1.0, 32);
        link.set_thru(false);
        let (mut l, mut r) = (vec![0.9_f32; 32], vec![0.9_f32; 32]);
        audio.mix_into(&mut l, &mut r, 1.0, 32);
        let peak = l.iter().chain(&r).fold(0.0_f32, |m, v| m.max(v.abs()));
        assert!(peak <= THRU_CEILING + 1e-6, "{peak}");
    }

    #[test]
    fn quiet_thru_is_unchanged_and_the_gain_recovers_after_a_peak() {
        let (mut tap, mut audio, link) = prepared();
        feed(&mut tap, &vec![0.25; 1_024 * 2]);
        let (l, _) = mix(&mut audio, 16);
        assert!(l.iter().all(|&v| v == 0.25));

        let (mut l, mut r) = (vec![2.0_f32; 16], vec![2.0_f32; 16]);
        audio.mix_into(&mut l, &mut r, 1.0, 0);
        link.set_thru(false);
        // Over a second after thru goes off the master is bit-exact again.
        for _ in 0..72 {
            let (mut l, mut r) = (vec![0.5_f32; 1_000], vec![0.5_f32; 1_000]);
            audio.mix_into(&mut l, &mut r, 1.0, 0);
        }
        let (mut l, mut r) = (vec![1.5_f32; 8], vec![1.5_f32; 8]);
        audio.mix_into(&mut l, &mut r, 1.0, 0);
        assert_eq!(l, vec![1.5; 8]);
    }

    /// Runs thru for `seconds` with the input clock off by `ppm`; returns the queued frames at
    /// the end and whether the output ever dropped to silence after starting.
    fn run_with_drift(ppm: f64, seconds: f64) -> (usize, bool) {
        const BLOCK: usize = 256;
        let (mut tap, mut audio, link) = prepared();
        link.set_input_rate(48_000);
        let (mut owed, mut started, mut gap) = (0.0, false, false);
        for _ in 0..(seconds * 48_000.0 / BLOCK as f64) as usize {
            owed += BLOCK as f64 * (1.0 + ppm * 1e-6);
            while owed >= BLOCK as f64 {
                tap.push(&vec![0.25; BLOCK * 2]);
                owed -= BLOCK as f64;
            }
            let (l, _) = mix(&mut audio, BLOCK);
            gap |= started && l.contains(&0.0);
            started |= l.iter().all(|&v| v != 0.0);
        }
        assert!(started);
        (audio.rx.slots() / 2, gap)
    }

    #[test]
    fn clock_drift_is_followed_without_gaps_or_a_growing_delay() {
        for ppm in [-800.0, -100.0, 0.0, 100.0, 800.0] {
            let (queued, gap) = run_with_drift(ppm, 120.0);
            assert!(!gap, "{ppm} ppm underran");
            assert!(queued < 1_200, "{ppm} ppm left {queued} frames queued");
        }
    }
}
