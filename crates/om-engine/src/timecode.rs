//! Timecode tap: picks the lead deck, publishes its media clock for the MTC sender, and renders LTC
//! into its own output channel, sample-aligned with the music.
//!
//! Threads: [`TimecodeLink`] setters and [`TimecodeLink::clock`] are lock-free control-side calls.
//! The tap runs on the audio thread and does nothing until the link is active.

use crate::mixer::MAX_CHANNELS;
use om_core::atomic::{AtomicF32, AtomicF64};
use om_timecode::{Candidate, Flywheel, FrameRate, LeadSelector, LtcGenerator};
use std::sync::atomic::{fence, AtomicBool, AtomicI32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

const RELAXED: Ordering = Ordering::Relaxed;
/// Default LTC level, -12 dBFS.
const DEFAULT_LEVEL: f32 = 0.25;

/// What one deck played in the last block.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DeckTime {
    pub loaded: bool,
    pub playing: bool,
    /// Track position of the block's last frame, or where a stopped deck rests.
    pub seconds: f64,
    /// Track seconds per second of output; zero when stopped.
    pub speed: f64,
}

/// The lead deck's clock as published once per block.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TimecodeClock {
    /// Changes with every publication.
    pub block: u64,
    pub lead: Option<usize>,
    /// Timecode seconds (track position plus offset) at the end of the block.
    pub seconds: f64,
    pub speed: f64,
    pub running: bool,
}

#[derive(Debug)]
pub struct TimecodeLink {
    active: AtomicBool,
    ltc: AtomicBool,
    rate: AtomicU8,
    level: AtomicF32,
    pinned: AtomicI32,
    offsets: [AtomicF64; MAX_CHANNELS],
    // Published clock; `seq` is odd while it is being written.
    seq: AtomicU64,
    lead: AtomicI32,
    seconds: AtomicF64,
    speed: AtomicF64,
    running: AtomicBool,
}

impl Default for TimecodeLink {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(false),
            ltc: AtomicBool::new(false),
            rate: AtomicU8::new(FrameRate::default().mtc_code()),
            level: AtomicF32::new(DEFAULT_LEVEL),
            pinned: AtomicI32::new(-1),
            offsets: Default::default(),
            seq: AtomicU64::new(0),
            lead: AtomicI32::new(-1),
            seconds: AtomicF64::default(),
            speed: AtomicF64::default(),
            running: AtomicBool::new(false),
        }
    }
}

impl TimecodeLink {
    /// Turns the tap on (any timecode output enabled) and LTC audio with it.
    pub fn set_outputs(&self, active: bool, ltc: bool) {
        self.ltc.store(ltc, RELAXED);
        self.active.store(active, RELAXED);
    }

    pub fn set_rate(&self, rate: FrameRate) {
        self.rate.store(rate.mtc_code(), RELAXED);
    }

    pub fn rate(&self) -> FrameRate {
        FrameRate::from_mtc_code(self.rate.load(RELAXED))
    }

    /// Peak LTC amplitude, clamped to full scale.
    pub fn set_level(&self, level: f32) {
        self.level.store(level.clamp(0.0, 1.0));
    }

    /// Fixes timecode to one deck, or `None` to follow the deck being heard.
    pub fn set_pinned(&self, deck: Option<usize>) {
        let value = deck.and_then(|d| i32::try_from(d).ok()).unwrap_or(-1);
        self.pinned.store(value, RELAXED);
    }

    /// Seconds added to the position of the track on `deck`.
    pub fn set_offset(&self, deck: usize, seconds: f64) {
        if let Some(cell) = self.offsets.get(deck) {
            cell.store(if seconds.is_finite() { seconds } else { 0.0 });
        }
    }

    pub fn clock(&self) -> TimecodeClock {
        loop {
            let before = self.seq.load(Ordering::Acquire);
            let clock = TimecodeClock {
                block: before / 2,
                lead: usize::try_from(self.lead.load(RELAXED)).ok(),
                seconds: self.seconds.load(),
                speed: self.speed.load(),
                running: self.running.load(RELAXED),
            };
            fence(Ordering::Acquire);
            if before.is_multiple_of(2) && before == self.seq.load(RELAXED) {
                return clock;
            }
            std::hint::spin_loop();
        }
    }

    /// Publishes a block's clock: the tap's single writer, or a test standing in for it.
    pub fn publish(&self, clock: TimecodeClock) {
        let seq = self.seq.load(RELAXED);
        self.seq.store(seq.wrapping_add(1), RELAXED);
        fence(Ordering::Release);
        let lead = clock.lead.and_then(|d| i32::try_from(d).ok()).unwrap_or(-1);
        self.lead.store(lead, RELAXED);
        self.seconds.store(clock.seconds);
        self.speed.store(clock.speed);
        self.running.store(clock.running, RELAXED);
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }
}

/// Audio-side state of the tap.
pub(crate) struct TimecodeTap {
    link: Arc<TimecodeLink>,
    selector: LeadSelector,
    wheel: Flywheel,
    generator: LtcGenerator,
    signal: Vec<f32>,
    sample_rate: f64,
    /// Frames the outputs run behind the deck clocks.
    delay: usize,
}

impl TimecodeTap {
    pub fn new(link: Arc<TimecodeLink>) -> Self {
        Self {
            link,
            selector: LeadSelector::default(),
            wheel: Flywheel::default(),
            generator: LtcGenerator::default(),
            signal: Vec::new(),
            sample_rate: 48_000.0,
            delay: 0,
        }
    }

    /// Control thread, before audio runs.
    pub fn prepare(&mut self, sample_rate: f64, max_block: usize) {
        if sample_rate > 0.0 {
            self.sample_rate = sample_rate;
        }
        self.signal.clear();
        self.signal.resize(max_block.max(1), 0.0);
    }

    pub fn active(&self) -> bool {
        self.link.active.load(RELAXED)
    }

    pub fn set_delay(&mut self, frames: usize) {
        self.delay = frames;
    }

    /// Advances one block of `n` frames; returns the LTC channel for it (silence when off).
    pub fn process(&mut self, decks: &[(DeckTime, f32)], n: usize) -> &[f32] {
        let n = n.min(self.signal.len());
        self.signal[..n].fill(0.0);
        if !self.active() {
            self.stop();
            return &self.signal[..n];
        }
        let mut candidates = [Candidate::default(); MAX_CHANNELS];
        for (slot, &(deck, gain)) in candidates.iter_mut().zip(decks) {
            *slot = Candidate {
                loaded: deck.loaded,
                playing: deck.playing,
                gain,
            };
        }
        let pinned = usize::try_from(self.link.pinned.load(RELAXED)).ok();
        let count = decks.len().min(MAX_CHANNELS);
        let lead = self.selector.choose(pinned, &candidates[..count]);
        let mut clock = self.lead_clock(lead, decks);
        if clock.running {
            // A stopped deck keeps its exact position, so a desk can locate to it.
            clock.seconds -= self.delay as f64 / self.sample_rate * clock.speed;
        }
        // A desk cannot locate before zero, so a negative value holds there, stopped: frames
        // that repeat while claiming to run are not readable.
        if clock.seconds < 0.0 {
            clock.seconds = 0.0;
            clock.running = false;
        }
        self.link.publish(clock);
        if clock.running && self.link.ltc.load(RELAXED) {
            self.render(clock, n);
        } else {
            self.stop();
        }
        &self.signal[..n]
    }

    fn lead_clock(&self, lead: Option<usize>, decks: &[(DeckTime, f32)]) -> TimecodeClock {
        let Some(index) = lead else {
            return TimecodeClock::default();
        };
        let deck = decks[index].0;
        let offset = self.link.offsets[index].load();
        TimecodeClock {
            block: 0,
            lead,
            seconds: deck.seconds + offset,
            speed: deck.speed,
            // Timecode does not run backwards.
            running: deck.playing && deck.speed > 0.0,
        }
    }

    fn render(&mut self, clock: TimecodeClock, n: usize) {
        let step = clock.speed / self.sample_rate;
        let measured = clock.seconds - step * n.saturating_sub(1) as f64;
        let (start, step) = self.wheel.follow(measured, step, n);
        let level = self.link.level.load();
        let rate = self.link.rate();
        self.generator
            .render(&mut self.signal[..n], start.max(0.0), step, rate, level);
    }

    fn stop(&mut self) {
        self.wheel.reset();
        self.generator.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_timecode::{LtcDecoder, Timecode};

    const RATE: f64 = 48_000.0;
    const BLOCK: usize = 480;

    fn tap() -> (Arc<TimecodeLink>, TimecodeTap) {
        let link = Arc::new(TimecodeLink::default());
        link.set_outputs(true, true);
        link.set_rate(FrameRate::F25);
        let mut tap = TimecodeTap::new(Arc::clone(&link));
        tap.prepare(RATE, BLOCK);
        (link, tap)
    }

    /// Runs `blocks` blocks of one playing deck from `from` and returns the decoded frames.
    fn run(
        tap: &mut TimecodeTap,
        decoder: &mut LtcDecoder,
        from: f64,
        blocks: usize,
    ) -> Vec<Timecode> {
        let mut frames = Vec::new();
        for i in 0..blocks {
            let end = from + ((i + 1) * BLOCK - 1) as f64 / RATE;
            let deck = DeckTime {
                loaded: true,
                playing: true,
                seconds: end,
                speed: 1.0,
            };
            let signal = tap.process(&[(deck, 1.0)], BLOCK);
            frames.extend(signal.iter().filter_map(|&s| decoder.push(s)));
        }
        frames
    }

    #[test]
    fn ltc_carries_position_plus_offset_across_blocks_and_seeks() {
        let (link, mut tap) = tap();
        link.set_offset(0, 3600.0);
        let mut decoder = LtcDecoder::new(RATE);
        let frames = run(&mut tap, &mut decoder, 10.0, 100);
        assert!(frames.len() >= 23);
        assert!(frames[0].to_string().starts_with("01:00:10:0"));
        let numbers: Vec<u64> = frames.iter().map(|t| t.to_frame(FrameRate::F25)).collect();
        assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "{numbers:?}");
        let after = run(&mut tap, &mut decoder, 90.0, 20);
        assert!(after.iter().any(|t| t.to_string().starts_with("01:01:30:")));
        assert_eq!(link.clock().lead, Some(0));
    }

    #[test]
    fn a_running_clock_trails_the_deck_by_the_plugin_delay() {
        let (link, mut tap) = tap();
        let mut deck = DeckTime {
            loaded: true,
            playing: true,
            seconds: 10.0,
            speed: 1.0,
        };
        tap.set_delay((RATE / 2.0) as usize);
        tap.process(&[(deck, 1.0)], BLOCK);
        assert_eq!(link.clock().seconds, 9.5);
        deck.playing = false;
        tap.process(&[(deck, 1.0)], BLOCK);
        assert_eq!(link.clock().seconds, 10.0);
    }

    #[test]
    fn a_negative_offset_waits_at_zero_then_runs_readably() {
        let (link, mut tap) = tap();
        link.set_offset(0, -1.0);
        let mut decoder = LtcDecoder::new(RATE);
        // Track positions 0.5 s to 1.0 s: still before zero.
        assert_eq!(run(&mut tap, &mut decoder, 0.5, 50), []);
        let held = link.clock();
        assert_eq!((held.seconds, held.running), (0.0, false));
        let frames = run(&mut tap, &mut decoder, 1.0, 100);
        assert!(link.clock().running);
        assert!(frames.len() >= 23, "{}", frames.len());
        assert!(
            frames[0].to_string().starts_with("00:00:00:0"),
            "{}",
            frames[0]
        );
        let numbers: Vec<u64> = frames.iter().map(|t| t.to_frame(FrameRate::F25)).collect();
        assert!(numbers.windows(2).all(|w| w[1] == w[0] + 1), "{numbers:?}");
    }

    #[test]
    fn inactive_or_stopped_is_silent() {
        let (link, mut tap) = tap();
        let stopped = DeckTime {
            loaded: true,
            seconds: 5.0,
            ..DeckTime::default()
        };
        assert!(tap
            .process(&[(stopped, 1.0)], BLOCK)
            .iter()
            .all(|&s| s == 0.0));
        let clock = link.clock();
        assert_eq!((clock.seconds, clock.running), (5.0, false));
        link.set_outputs(false, false);
        tap.process(&[(stopped, 1.0)], BLOCK);
        assert_eq!(link.clock().block, clock.block);
    }

    #[test]
    fn processing_does_not_allocate() {
        let (_, mut tap) = tap();
        let deck = DeckTime {
            loaded: true,
            playing: true,
            seconds: 1.0,
            speed: 1.0,
        };
        assert_no_alloc::assert_no_alloc(|| {
            tap.process(&[(deck, 1.0)], BLOCK);
        });
    }
}
