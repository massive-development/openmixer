//! State shared between control threads, the decoder thread and the audio thread. Everything the
//! audio thread reads is an atomic; the only lock is the control-to-decoder reader hand-over,
//! which the audio thread never takes.
//!
//! # Handshake invariants
//!
//! - Control bumps `request_epoch` (Release) after storing `seek_target`. The decoder is the only
//!   writer of `ack_*`: it stores `ack_target`, `ack_stride`, `end_of_stream`, then `ack_seq`
//!   (Release), then `ack_epoch` (Release) last. The audio thread reads `request_epoch`, then
//!   `ack_epoch` (both Acquire), and renders silence until they match.
//! - On a new `ack_seq` the audio thread discards everything buffered, adopts `ack_stride`, then
//!   stores `drained_seq` (Release). The decoder produces only while `drained_seq == ack_seq`
//!   and its acked epoch equals `request_epoch`, so stale frames never follow a reposition.
//! - Ring repositions requested by the audio thread (`ring_req_*`) are served only when the
//!   previous ack is drained, and dropped when their base is older than the latest control ack.
//! - The decoder never blocks without a timeout (it sleeps 3 ms when it cannot produce), so no
//!   wakeup can be lost; nothing needs to unpark it.
//! - The ring may legitimately be empty and idle: a loop prefetch slot that reaches the end of
//!   the file parks the ring at end of stream (`end_of_stream` set, nothing left to produce)
//!   while playback is fed from the slot. `buffered_frames() == 0` is therefore not a stall by
//!   itself; waiters must also consider `end_of_stream`.

use super::clock::DeckClock;
use super::hotcues::HotcueBank;
use super::live_stems::{LiveStemStats, ReadSummary};
use super::loop_state::LoopState;
use super::main_cue::MainCue;
use super::prefetch::LoopPrefetch;
use super::source::SourceReader;
use super::stem_window::StemWindow;
use super::stems::StemSource;
use super::touches::DeckTouches;
use om_core::atomic::AtomicF64;
use om_core::{DeckFault, LiveStemState};
use om_dsp::StemMixerControl;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8};
use std::sync::{Arc, Mutex};

/// Control-to-decoder hand-over. `has` distinguishes "no change" from "unload" (`reader: None`);
/// `has_stems` likewise for the stem set (`stems: None` leaves stem mode).
#[derive(Default)]
pub(super) struct Pending {
    pub has: bool,
    pub reader: Option<SourceReader>,
    pub has_stems: bool,
    pub stems: Option<StemSource>,
    /// Epoch of the control reposition that goes with this hand-over. The decoder produces
    /// nothing from the new sources until it has acknowledged at least this epoch.
    pub min_epoch: u32,
    pub load_id: u32,
    pub load_counter: u32,
    /// Control only: the live window last attached, closed once the deck stops using it for good.
    pub live_window: Option<Arc<StemWindow>>,
}

/// Time constant of the jog bend fading out once the wheel stops.
const JOG_DECAY_SECONDS: f64 = 0.08;

pub(super) struct Shared {
    pub playing: AtomicBool,
    pub loaded: AtomicBool,
    pub finished: AtomicBool,
    pub end_of_stream: AtomicBool,
    pub stop: AtomicBool,
    pub keylock: AtomicBool,
    /// Play backwards at the effective rate.
    pub reverse: AtomicBool,
    /// Tempo comes from outside (a turntable); control threads only.
    pub external_clock: AtomicBool,
    /// A [`DeckFault`] code, or 0. Cleared by the next track.
    fault: AtomicU8,

    /// The user's tempo fader rate. Sync never writes this; see [`Shared::rate_correction`].
    pub rate: AtomicF64,
    /// Temporary multiplier sync puts on top of `rate`; 1.0 when not following.
    pub rate_correction: AtomicF64,
    /// Short speed bend from a jog wheel, decaying to 0; the audio thread decays it.
    pub jog_bend: AtomicF64,
    /// Nudge buttons held down.
    pub nudge_back: AtomicBool,
    pub nudge_forward: AtomicBool,
    pub device_sample_rate: AtomicF64,
    pub file_sample_rate: AtomicF64,
    pub length_frames: AtomicI64,
    pub position_frames: AtomicI64,
    /// Written and read by the audio thread only.
    pub clock: Arc<DeckClock>,
    pub underruns: AtomicU32,

    /// Control seek handshake: `request_epoch` is bumped by control, `ack_epoch` by the decoder
    /// after it publishes `ack_target` (and bumps `ack_seq`). The audio thread drains on `ack_seq`.
    pub request_epoch: AtomicU32,
    pub ack_epoch: AtomicU32,
    pub ack_seq: AtomicU32,
    pub drained_seq: AtomicU32,
    pub seek_target: AtomicI64,
    pub ack_target: AtomicI64,
    /// Floats per ring frame (2, or 8 in stem mode) as of the last ack; published before
    /// `ack_seq`, so the audio thread adopts it exactly when it drains the stale ring.
    pub ack_stride: AtomicU32,

    /// Audio-thread ring repositions (loops, later): based on a control ack so stale ones drop.
    pub ring_req_epoch: AtomicU32,
    pub ring_req_base: AtomicU32,
    pub ring_req_target: AtomicI64,

    /// Load id of the reader the last control ack belongs to (loop prefetch slots carry the same id).
    pub ack_load_id: AtomicU32,

    /// What the user did to the deck, for sync. Never touched by the audio thread.
    pub touches: Arc<DeckTouches>,
    pub loop_state: LoopState,
    pub prefetch: LoopPrefetch,

    /// Serialises control-side playhead, source and play-state changes (seek, load, slip end,
    /// sync alignment). The audio and decoder threads never take it.
    pub reposition_lock: Mutex<()>,
    /// Bumped under `reposition_lock` whenever the playhead, source or play state changes; sync
    /// captures it with its deck snapshot and claims a reposition only if it is unchanged.
    pub control_revision: AtomicU64,

    /// Floats written to / read from the ring. Their difference is the buffered sample count and
    /// is readable from any thread without touching the consumer.
    pub written_samples: AtomicU64,
    pub read_samples: AtomicU64,

    pub pending: Mutex<Pending>,
    pub hotcues: HotcueBank,
    pub main_cue: MainCue,
    /// Stem gains, mutes and filters: written by control, read by the audio-side mixer.
    pub stems: Arc<StemMixerControl>,
    /// Live stem progress, for the snapshot. Never read by the audio thread.
    pub live: LiveStemStatus,
}

impl Shared {
    pub(super) fn fault(&self) -> Option<DeckFault> {
        match self.fault.load(Acquire) {
            1 => Some(DeckFault::Decoder),
            2 => Some(DeckFault::Read),
            _ => None,
        }
    }

    pub(super) fn set_fault(&self, fault: Option<DeckFault>) {
        let code = match fault {
            None => 0,
            Some(DeckFault::Decoder) => 1,
            Some(DeckFault::Read) => 2,
        };
        self.fault.store(code, Release);
    }

    /// What the audio side plays at: the tempo fader times the sync correction, a held nudge and
    /// the jog bend.
    pub(super) fn effective_rate(&self) -> f64 {
        let rate = self.rate.load() * self.rate_correction.load() * self.nudge_bend();
        (rate * (1.0 + self.jog_bend.load())).clamp(0.0, super::MAX_RATE)
    }

    /// Fades the jog bend over `seconds` of audio. Lock-free, for the audio thread.
    pub(super) fn decay_jog(&self, seconds: f64) {
        let bend = self.jog_bend.load();
        if bend == 0.0 {
            return;
        }
        let left = bend * (-seconds / JOG_DECAY_SECONDS).exp();
        self.jog_bend
            .store(if left.abs() < 1e-4 { 0.0 } else { left });
    }

    // Both held cancel out.
    fn nudge_bend(&self) -> f64 {
        let held = |b: &AtomicBool| f64::from(u8::from(b.load(Relaxed)));
        1.0 + super::NUDGE_AMOUNT * (held(&self.nudge_forward) - held(&self.nudge_back))
    }

    pub(super) fn release_nudge(&self) {
        self.nudge_back.store(false, Relaxed);
        self.nudge_forward.store(false, Relaxed);
    }

    /// Initial state of an unloaded deck. Device and file rates default to 44.1 kHz.
    pub fn new(prefetch_frames: i64) -> Self {
        Self {
            playing: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            end_of_stream: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            keylock: AtomicBool::new(false),
            reverse: AtomicBool::new(false),
            external_clock: AtomicBool::new(false),
            fault: AtomicU8::new(0),
            rate: AtomicF64::new(1.0),
            rate_correction: AtomicF64::new(1.0),
            jog_bend: AtomicF64::new(0.0),
            nudge_back: AtomicBool::new(false),
            nudge_forward: AtomicBool::new(false),
            device_sample_rate: AtomicF64::new(44_100.0),
            file_sample_rate: AtomicF64::new(44_100.0),
            length_frames: AtomicI64::new(0),
            position_frames: AtomicI64::new(0),
            clock: Arc::default(),
            underruns: AtomicU32::new(0),
            request_epoch: AtomicU32::new(0),
            ack_epoch: AtomicU32::new(0),
            ack_seq: AtomicU32::new(0),
            drained_seq: AtomicU32::new(0),
            seek_target: AtomicI64::new(0),
            ack_target: AtomicI64::new(0),
            ack_stride: AtomicU32::new(2),
            ring_req_epoch: AtomicU32::new(0),
            ring_req_base: AtomicU32::new(0),
            ring_req_target: AtomicI64::new(0),
            ack_load_id: AtomicU32::new(0),
            touches: Arc::default(),
            loop_state: LoopState::default(),
            prefetch: LoopPrefetch::new(prefetch_frames),
            reposition_lock: Mutex::new(()),
            control_revision: AtomicU64::new(0),
            written_samples: AtomicU64::new(0),
            read_samples: AtomicU64::new(0),
            pending: Mutex::new(Pending::default()),
            hotcues: HotcueBank::default(),
            main_cue: MainCue::default(),
            stems: Arc::new(StemMixerControl::new()),
            live: LiveStemStatus::default(),
        }
    }
}

/// Live stem progress as plain values. Counts cover the frames the decoder put in the ring since
/// the live source was attached, so they run up to one ring lead ahead of the playhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveStemReport {
    pub state: LiveStemState,
    /// First frame made from separated audio only since the last reposition (seek, load or loop
    /// jump of the ring).
    pub first_full_frame: Option<i64>,
    /// Ring frames that carried any fallback audio.
    pub fallback_frames: u64,
    /// Ring frames made from separated audio only.
    pub separated_frames: u64,
    /// Compositions the reader dropped without a crossfade because the worker evicted a segment
    /// in use (ring and loop prefetch reads).
    pub hard_switches: u64,
}

const NO_SOURCE: u64 = u64::MAX;
const NO_FRAME: i64 = -1;

/// Live stem progress. Control writes `requested` (under the hand-over lock); the decoder writes
/// the rest, resetting it and then storing `serving` when it takes a source, so a reader that
/// sees `serving == requested` sees counts of that source only.
pub(super) struct LiveStemStatus {
    requested: AtomicU64,
    serving: AtomicU64,
    ready: AtomicBool,
    first_full_frame: AtomicI64,
    fallback_frames: AtomicU64,
    separated_frames: AtomicU64,
    hard_switches: AtomicU64,
}

impl Default for LiveStemStatus {
    fn default() -> Self {
        Self {
            requested: AtomicU64::new(NO_SOURCE),
            serving: AtomicU64::new(NO_SOURCE),
            ready: AtomicBool::new(false),
            first_full_frame: AtomicI64::new(NO_FRAME),
            fallback_frames: AtomicU64::new(0),
            separated_frames: AtomicU64::new(0),
            hard_switches: AtomicU64::new(0),
        }
    }
}

fn source_key(load_id: Option<u32>) -> u64 {
    load_id.map_or(NO_SOURCE, u64::from)
}

impl LiveStemStatus {
    /// Control thread: the load id of the live source being handed over, or `None` for none.
    pub fn request(&self, load_id: Option<u32>) {
        self.requested.store(source_key(load_id), Release);
    }

    /// Decoder: it now serves the live source `load_id` (or none); counts start again.
    pub fn begin(&self, load_id: Option<u32>) {
        self.repositioned();
        self.fallback_frames.store(0, Relaxed);
        self.separated_frames.store(0, Relaxed);
        self.hard_switches.store(0, Relaxed);
        self.serving.store(source_key(load_id), Release);
    }

    /// Decoder: the ring moved, so readiness is measured again from the new position.
    pub fn repositioned(&self) {
        self.ready.store(false, Relaxed);
        self.first_full_frame.store(NO_FRAME, Relaxed);
    }

    /// Decoder: one ring read of `frames` track frames.
    pub fn record_ring(&self, frames: usize, summary: &ReadSummary) {
        let fallback = summary.fallback_frames.min(frames);
        self.fallback_frames.fetch_add(fallback as u64, Relaxed);
        self.separated_frames
            .fetch_add((frames - fallback) as u64, Relaxed);
        self.ready.store(frames > 0 && fallback == 0, Relaxed);
        if let Some(frame) = summary.first_separated {
            let _ = self
                .first_full_frame
                .compare_exchange(NO_FRAME, frame, Relaxed, Relaxed);
        }
    }

    /// Decoder: the reader's running counters.
    pub fn record_stats(&self, stats: &LiveStemStats) {
        self.hard_switches.store(stats.hard_switches, Relaxed);
    }

    /// Any thread: the live source asked for, or `None` outside live stem mode.
    pub fn source(&self) -> Option<u64> {
        let requested = self.requested.load(Acquire);
        (requested != NO_SOURCE).then_some(requested)
    }

    /// Any thread: the status as plain values.
    pub fn report(&self) -> LiveStemReport {
        let requested = self.requested.load(Acquire);
        if requested == NO_SOURCE {
            return LiveStemReport::default();
        }
        if self.serving.load(Acquire) != requested {
            // Handed over but not yet taken by the decoder.
            return LiveStemReport {
                state: LiveStemState::Pending,
                ..LiveStemReport::default()
            };
        }
        let first = self.first_full_frame.load(Relaxed);
        LiveStemReport {
            state: if self.ready.load(Relaxed) {
                LiveStemState::Ready
            } else {
                LiveStemState::Pending
            },
            first_full_frame: (first != NO_FRAME).then_some(first),
            fallback_frames: self.fallback_frames.load(Relaxed),
            separated_frames: self.separated_frames.load(Relaxed),
            hard_switches: self.hard_switches.load(Relaxed),
        }
    }
}
