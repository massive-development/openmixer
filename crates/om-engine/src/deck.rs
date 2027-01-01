//! Decks: streaming file playback. A decoder thread fills a stereo frame ring from a symphonia
//! source; the audio thread reads it, interpolates to the device rate and renders stereo blocks.
//!
//! Threads: control methods (`load`, `seek`, `set_parameter`, ...) take `&self` and may be called
//! from any non-audio thread. `prepare` and the [`AudioCallback`] methods belong to the audio side.
//! Loops wrap on the audio thread into a decoder-prefetched slot, so loop jumps are gapless.
//! Key-lock renders through a [`om_stretch::Stretcher`] (see `playback/keylock.rs`).
//!
//! Stem mode (`load_stems`): the decoder reads `drums/bass/vocals/other.wav` in lockstep into the
//! same ring, eight floats per frame instead of two. The audio thread folds each pulled frame to
//! stereo with the deck's [`StemMixer`](om_dsp::StemMixer) before interpolation and key-lock, so
//! positions, loops, hotcues and rate are frame indexes exactly as in plain mode.
//!
//! Live stem mode (`load_live_stems`): the decoder builds the same eight-float frames from its own
//! second reader on the track and a [`StemWindow`] that a separation worker fills, so the audio
//! thread cannot tell the two stem modes apart.

mod clock;
mod decoder;
mod hotcues;
mod live_stems;
mod loop_state;
mod main_cue;
mod playback;
mod prefetch;
mod shared;
mod source;
mod stem_window;
mod stems;
mod touches;

use crate::callback::AudioCallback;
use crate::quantizer::Loop;
use crate::timecode::DeckTime;
use decoder::DecoderWorker;
use loop_state::LoopSnapshot;
use om_core::param_id::DeckParam;
use om_core::sync::LockExt;
use om_core::{DeckFault, ParamId, ParamTarget, ParameterTarget};
use playback::Playback;
use shared::Shared;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::Arc;
use std::thread::JoinHandle;

const JOG_BEND_PER_TICK: f64 = 0.01;
const MAX_JOG_BEND: f64 = 0.25;
const JOG_SEEK_SECONDS: f64 = 0.01;

pub(crate) use clock::{DeckClock, Heard};
pub use hotcues::NUM_CUES;
pub use live_stems::{LiveStemReader, LiveStemStats, MixSource, ReadSummary, CROSSFADE_FRAMES};
use om_dsp::{StemMixerControl, STEM_FRAME_FLOATS};
pub use playback::VarispeedQuality;
pub use prefetch::LoopPrefetch;
pub use shared::LiveStemReport;
pub use source::{SourceError, SourceReader, TrackInfo};
pub use stem_window::{
    Direction, PinnedSegment, SegmentGrid, SegmentWriter, StemWake, StemWindow, StemWindowError,
    Want, MAX_SEGMENT, MAX_SLOTS, WINDOW_FRAME_FLOATS,
};
pub use stems::{DeckError, LENGTH_TOLERANCE_FRAMES, STEM_FILES};
use stems::{StemReaders, StemSource};
pub use touches::{DeckTouches, TouchCounts};

/// Default loop prefetch size in source frames.
pub const DEFAULT_PREFETCH_FRAMES: i64 = 1 << 16;

/// Default ring size in source frames.
pub const DEFAULT_RING_FRAMES: usize = 1 << 16;
/// Rate clamp range.
pub const MAX_RATE: f64 = 8.0;
/// How much faster or slower a held nudge button plays: enough to pull a beat in by ear.
pub const NUDGE_AMOUNT: f64 = 0.04;
const DEFAULT_DEVICE_RATE: f64 = 44_100.0;
const DEFAULT_MONO_SINK: usize = 4096;

/// Control-side handle: loading, transport, hotcues and the parameter surface. Shareable across
/// control threads. Owns the decoder thread, which stops when the handle is dropped.
pub struct Deck {
    shared: Arc<Shared>,
    decoder: Option<JoinHandle<()>>,
}

/// Audio-side owner: renders blocks. Moves to the audio thread and implements [`AudioCallback`].
pub struct DeckAudio {
    shared: Arc<Shared>,
    playback: Playback,
    /// Right-channel sink for mono outputs; sized in `prepare`.
    mono_sink: Vec<f32>,
    varispeed: VarispeedQuality,
}

impl Deck {
    /// Creates an empty deck with the default loop prefetch size. See [`Deck::with_prefetch`].
    pub fn new(ring_frames: usize) -> (Self, DeckAudio) {
        Self::with_prefetch(ring_frames, DEFAULT_PREFETCH_FRAMES)
    }

    /// Creates an empty deck and starts its decoder thread. `ring_frames` is rounded up to a power
    /// of two by the ring; `prefetch_frames` bounds the loop prefetch slot. Control thread.
    pub fn with_prefetch(ring_frames: usize, prefetch_frames: i64) -> (Self, DeckAudio) {
        Self::spawn(ring_frames, prefetch_frames, |_| {})
    }

    /// Test constructor: `hook` runs on the decoder thread before every chunk, so a test can make
    /// the decoder fault. Control thread.
    #[cfg(test)]
    pub(crate) fn with_decoder_hook(
        ring_frames: usize,
        hook: impl FnMut() + Send + 'static,
    ) -> (Self, DeckAudio) {
        Self::spawn(ring_frames, DEFAULT_PREFETCH_FRAMES, move |worker| {
            worker.before_chunk = Some(Box::new(hook));
        })
    }

    fn spawn(
        ring_frames: usize,
        prefetch_frames: i64,
        configure: impl FnOnce(&mut DecoderWorker),
    ) -> (Self, DeckAudio) {
        // Plain rtrb ring. The om-core wrapper only carried `Copy` items, and the stage and device
        // rings hold boxed payloads, so there is one SPSC primitive: rtrb. Capacity is rounded up
        // to a power of two (minimum 2), as the wrapper did.
        // Room for eight floats per frame (stem mode); plain mode limits its depth to the old
        // two floats per frame in the decoder.
        let capacity = (ring_frames.max(1) * STEM_FRAME_FLOATS).next_power_of_two();
        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity);
        let shared = Arc::new(Shared::new(prefetch_frames));
        let mut worker = DecoderWorker::new(Arc::clone(&shared), producer);
        configure(&mut worker);
        let failed = Arc::clone(&shared);
        let decoder = std::thread::Builder::new()
            .name("openmixer-deck-decoder".into())
            .spawn(move || {
                // A panic must not unwind out of the thread unobserved: the deck records it and
                // drops the track, and the decoder carries on for the next load.
                while let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| worker.run()))
                {
                    let message = payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_owned())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "unknown panic".to_owned());
                    tracing::error!(error = %message, "deck decoder failed; deck is silenced");
                    worker.recover();
                    failed.playing.store(false, Relaxed);
                    failed.set_fault(Some(DeckFault::Decoder));
                }
            })
            .expect("spawn deck decoder thread");
        let audio = DeckAudio {
            shared: Arc::clone(&shared),
            playback: Playback::new(consumer, Arc::clone(&shared.stems)),
            mono_sink: vec![0.0; DEFAULT_MONO_SINK],
            varispeed: VarispeedQuality::default(),
        };
        (
            Self {
                shared,
                decoder: Some(decoder),
            },
            audio,
        )
    }

    /// Opens `path` and hands it to the decoder. Blocks the calling (control) thread while the
    /// container is probed. On error the deck is left untouched.
    pub fn load(&self, path: &Path) -> Result<(), SourceError> {
        let reader = SourceReader::open(path)?;
        let info = reader.info();
        let sh = &self.shared;
        let _guard = sh.reposition_lock.lock_unpoisoned();
        sh.playing.store(false, Relaxed);
        sh.finished.store(false, Relaxed);
        sh.set_fault(None);
        sh.file_sample_rate.store(info.sample_rate);
        sh.length_frames.store(info.length_frames, Relaxed);
        sh.rate_correction.store(1.0);
        sh.jog_bend.store(0.0);
        sh.release_nudge();
        sh.reverse.store(false, Relaxed);
        sh.loop_state.store(LoopSnapshot::default());
        sh.hotcues.clear_all();
        sh.main_cue.clear();
        sh.stems.reset();
        sh.stems.set_available(false);
        self.hand_over_locked(Some(Some(reader)), Some(None), 0);
        sh.loaded.store(true, Relaxed);
        sh.touches.loaded();
        Ok(())
    }

    /// Switches the deck to stem playback from `dir/{drums,bass,vocals,other}.wav` (16-bit or float
    /// stereo at the track's rate and length, within [`LENGTH_TOLERANCE_FRAMES`]). The main file
    /// stays loaded for metadata and length. Playback restarts at the current position, which costs
    /// the same short gap as a seek. Control thread. On error the deck is left untouched.
    pub fn load_stems(&self, dir: &Path) -> Result<(), DeckError> {
        let sh = &self.shared;
        // A crashed decoder has dropped the track.
        if !self.is_loaded() || self.fault() == Some(DeckFault::Decoder) {
            return Err(DeckError::NotLoaded);
        }
        let track = TrackInfo {
            sample_rate: sh.file_sample_rate.load(),
            length_frames: sh.length_frames.load(Relaxed),
            channels: 2,
        };
        let readers = StemReaders::open(dir, track, decoder::CHUNK_FRAMES)?;
        sh.stems.set_available(true);
        self.hand_over(
            None,
            Some(Some(StemSource::Files(readers))),
            self.position_frames(),
        );
        Ok(())
    }

    /// Switches the deck to live stems: the decoder opens `track` (the loaded track's file) a
    /// second time and combines it with the separated segments in `window`, which a separation
    /// worker fills. Until segments arrive each stem carries a quarter of the mix, so the deck
    /// sounds as before at unity gains. The window's file rate must be the track's. Playback
    /// restarts at the current position, as with [`Self::load_stems`]. Control thread. On error
    /// the deck is left untouched.
    ///
    /// The deck closes the window ([`StemWindow::close`], which unregisters it from the worker)
    /// when it loads another track, unloads, drops, or attaches another live window; a closed
    /// window is refused.
    pub fn load_live_stems(&self, track: &Path, window: Arc<StemWindow>) -> Result<(), DeckError> {
        let sh = &self.shared;
        if !self.is_loaded() || self.fault() == Some(DeckFault::Decoder) {
            return Err(DeckError::NotLoaded);
        }
        if window.is_closed() {
            return Err(StemWindowError::Closed.into());
        }
        let expected = sh.file_sample_rate.load();
        let grid_rate = f64::from(window.grid().file_rate());
        if (grid_rate - expected).abs() > 0.5 {
            return Err(DeckError::RateMismatch {
                name: "stem window",
                found: grid_rate,
                expected,
            });
        }
        let reader = self.open_second_reader(track)?;
        let live = LiveStemReader::new(reader, window, decoder::CHUNK_FRAMES)?;
        sh.stems.set_available(true);
        self.hand_over(
            None,
            Some(Some(StemSource::Live(Box::new(live)))),
            self.position_frames(),
        );
        Ok(())
    }

    /// Opens `track` again for a live reader and checks it is the loaded track.
    fn open_second_reader(&self, track: &Path) -> Result<SourceReader, DeckError> {
        const NAME: &str = "track";
        let reader =
            SourceReader::open(track).map_err(|source| DeckError::Source { name: NAME, source })?;
        let info = reader.info();
        let expected = self.file_sample_rate();
        if (info.sample_rate - expected).abs() > 0.5 {
            return Err(DeckError::RateMismatch {
                name: NAME,
                found: info.sample_rate,
                expected,
            });
        }
        if info.length_frames != self.length_frames() {
            return Err(DeckError::LengthMismatch {
                name: NAME,
                found: info.length_frames,
                expected: self.length_frames(),
            });
        }
        Ok(reader)
    }

    /// Leaves stem mode and plays the main file again from the current position. Stem gains, mutes
    /// and filters keep their values for the next `load_stems`. Control thread.
    pub fn clear_stems(&self) {
        let sh = &self.shared;
        if !sh.stems.is_available() {
            return;
        }
        sh.stems.set_available(false);
        self.hand_over(None, Some(None), self.position_frames());
    }

    /// True while the deck plays from stems, prepared or live.
    pub fn has_stems(&self) -> bool {
        self.shared.stems.is_available()
    }

    /// Ends live stem mode without a reposition, for a separation that stopped: the live window
    /// closes, the stem mixer is bypassed (the four buses sum to the track, so it plays on
    /// unbroken) and stems read as unloaded. Does nothing unless live stems are attached.
    /// Control thread.
    pub fn retire_live_stems(&self) {
        let sh = &self.shared;
        let _guard = sh.reposition_lock.lock_unpoisoned();
        let mut pending = sh.pending.lock_unpoisoned();
        if sh.live.source().is_none() {
            return;
        }
        if let Some(window) = &pending.live_window {
            window.close();
        }
        pending.live_window = None;
        sh.stems.set_bypassed(true);
        sh.stems.set_available(false);
        sh.live.request(None);
    }

    /// Names the live source last attached; `None` outside live stem mode.
    pub(crate) fn live_source(&self) -> Option<u64> {
        self.shared.live.source()
    }

    /// Live stem progress; [`LiveStemState::Off`](om_core::LiveStemState::Off) unless the deck is
    /// in live stem mode. Any control thread.
    pub fn live_stems(&self) -> LiveStemReport {
        self.shared.live.report()
    }

    /// Control side of the stem mixer: gains, mutes and filters, readable and writable from any
    /// control thread.
    pub fn stem_control(&self) -> Arc<StemMixerControl> {
        Arc::clone(&self.shared.stems)
    }

    /// Drops the current track. The decoder releases its reader.
    pub fn unload(&self) {
        let sh = &self.shared;
        let _guard = sh.reposition_lock.lock_unpoisoned();
        sh.playing.store(false, Relaxed);
        sh.loaded.store(false, Relaxed);
        sh.set_fault(None);
        sh.length_frames.store(0, Relaxed);
        sh.rate_correction.store(1.0);
        sh.jog_bend.store(0.0);
        sh.release_nudge();
        sh.reverse.store(false, Relaxed);
        sh.loop_state.store(LoopSnapshot::default());
        sh.hotcues.clear_all();
        sh.main_cue.clear();
        sh.stems.reset();
        sh.stems.set_available(false);
        self.hand_over_locked(Some(None), Some(None), 0);
        sh.touches.loaded();
    }

    /// Publishes new sources to the decoder and repositions to `target` in one step. `reader` is
    /// `Some(..)` to replace the main file (`Some(None)` unloads), `stems` likewise for the stem
    /// set. The reposition is issued under the locks, so the decoder that sees the sources also
    /// sees the epoch that names them and holds production until it has acknowledged it.
    fn hand_over(
        &self,
        reader: Option<Option<SourceReader>>,
        stems: Option<Option<StemSource>>,
        target: i64,
    ) {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        self.hand_over_locked(reader, stems, target);
    }

    fn hand_over_locked(
        &self,
        reader: Option<Option<SourceReader>>,
        stems: Option<Option<StemSource>>,
        target: i64,
    ) {
        let sh = &self.shared;
        let mut pending = sh.pending.lock_unpoisoned();
        // A new id makes prefetch slots filled from the old sources unusable.
        let new_id = matches!(reader, Some(Some(_))) || stems.is_some();
        if new_id {
            pending.load_counter = pending.load_counter.wrapping_add(1);
            pending.load_id = pending.load_counter;
        }
        let next_window = match &stems {
            Some(Some(StemSource::Live(live))) => Some(Arc::clone(live.window())),
            _ => None,
        };
        retire_live_window(&mut pending, reader.is_some(), next_window);
        if let Some(reader) = reader {
            pending.reader = reader;
            pending.has = true;
        }
        if let Some(stems) = stems {
            let live = matches!(stems, Some(StemSource::Live(_)));
            sh.live.request(live.then_some(pending.load_id));
            sh.stems.set_bypassed(false);
            pending.stems = stems;
            pending.has_stems = true;
        }
        sh.seek_target.store(target.max(0), Relaxed);
        pending.min_epoch = sh.request_epoch.fetch_add(1, Release).wrapping_add(1);
        sh.control_revision.fetch_add(1, Release);
    }

    pub fn play(&self) {
        self.set_playing(true);
    }

    pub fn pause(&self) {
        self.set_playing(false);
    }

    pub fn set_playing(&self, playing: bool) {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        let was_playing = self.shared.playing.swap(playing, Relaxed);
        if was_playing && !playing {
            self.shared.touches.paused();
            self.shared.control_revision.fetch_add(1, Release);
        } else if !was_playing && playing {
            self.shared.touches.played();
            self.shared.control_revision.fetch_add(1, Release);
        }
    }

    /// Jumps to `source_frame` (clamped to zero from below) and clears the finished flag. Jumping
    /// outside an active loop exits it.
    pub fn seek(&self, source_frame: i64) {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        self.shared.touches.jumped();
        self.resume_at_locked(source_frame);
    }

    /// A seek the user did not make: slip puts the playhead back where the track would have been.
    pub(crate) fn resume_at(&self, source_frame: i64) {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        self.resume_at_locked(source_frame);
    }

    fn resume_at_locked(&self, source_frame: i64) {
        let loop_ = self.loop_state();
        if self.is_looping() && (source_frame < loop_.start || source_frame >= loop_.end) {
            self.exit_loop();
        }
        self.shared.finished.store(false, Relaxed);
        self.request_reposition_locked(source_frame.max(0));
    }

    /// Current control revision: bumped under the reposition lock on any control playhead, source
    /// or play-state change.
    pub(crate) fn control_revision(&self) -> u64 {
        self.shared.control_revision.load(Acquire)
    }

    /// Applies a sync rate correction only if the deck has not changed since the sync snapshot.
    pub(crate) fn apply_sync_rate(&self, correction: f64, expected_revision: u64) -> bool {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        if self.shared.control_revision.load(Acquire) != expected_revision {
            return false;
        }
        self.set_rate_correction(correction);
        true
    }

    /// Sync's one-step playhead alignment. Leaves an active loop enabled: refuses a target outside
    /// the loop (or the track) instead of exiting the loop like a user seek does. Claims the
    /// reposition under the control lock only while `expected_revision` is unchanged, so a user
    /// seek or load planned before it cannot be overwritten. Returns whether it was requested.
    pub(crate) fn realign_at(&self, source_frame: i64, expected_revision: u64) -> bool {
        let _guard = self.shared.reposition_lock.lock_unpoisoned();
        if self.shared.control_revision.load(Acquire) != expected_revision {
            return false;
        }
        self.realign_locked(source_frame)
    }

    fn realign_locked(&self, source_frame: i64) -> bool {
        if !self.shared.loaded.load(Relaxed) || self.reposition_pending() {
            return false;
        }
        let target = source_frame.max(0);
        self.shared.loop_state.with_snapshot(|loop_| {
            let length = self.shared.length_frames.load(Relaxed);
            if length > 0 && target >= length {
                return false;
            }
            if loop_.active() && (target < loop_.start || target >= loop_.end) {
                return false;
            }
            self.shared.finished.store(false, Relaxed);
            self.request_reposition_locked(target);
            true
        })
    }

    /// True while a control reposition (seek, load, slip end or sync alignment) has not yet been
    /// acknowledged by the decoder and drained by the audio thread. Control threads only.
    pub(crate) fn reposition_pending(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let sh = &self.shared;
        sh.request_epoch.load(Acquire) != sh.ack_epoch.load(Acquire)
            || sh.ack_seq.load(Acquire) != sh.drained_seq.load(Acquire)
    }

    fn request_reposition_locked(&self, target: i64) {
        self.shared.seek_target.store(target.max(0), Relaxed);
        self.shared.request_epoch.fetch_add(1, Release);
        self.shared.control_revision.fetch_add(1, Release);
    }

    /// Sets loop bounds in source frames, clamped to the track. Returns false when fewer than two
    /// frames remain. The loop becomes active immediately. Quantize the bounds first with
    /// [`crate::quantizer`].
    pub fn set_loop(&self, loop_: Loop) -> bool {
        let len = self.length_frames();
        let start = loop_.start.clamp(0, len);
        let end = loop_.end.clamp(0, len);
        if end - start < 2 {
            return false;
        }
        self.shared.loop_state.store(LoopSnapshot {
            start,
            end,
            enabled: true,
        });
        true
    }

    /// Stops looping but keeps the bounds for [`Deck::reloop`].
    pub fn exit_loop(&self) {
        self.set_loop_enabled(false);
    }

    /// Resumes looping on the last bounds, if any.
    pub fn reloop(&self) {
        self.set_loop_enabled(true);
    }

    fn set_loop_enabled(&self, enabled: bool) {
        // Under the writer lock, so a concurrent `set_loop` cannot be undone by this toggle.
        self.shared
            .loop_state
            .update(|snap| snap.valid().then_some(LoopSnapshot { enabled, ..*snap }));
    }

    pub fn is_looping(&self) -> bool {
        self.shared
            .loop_state
            .load()
            .is_some_and(|snap| snap.active())
    }

    /// Current loop bounds; the default (`0..0`) when none is set.
    pub fn loop_state(&self) -> Loop {
        match self.shared.loop_state.load() {
            Some(snap) => Loop {
                start: snap.start,
                end: snap.end,
            },
            None => Loop::default(),
        }
    }

    /// True when the loop start is prefetched, so a loop jump is gapless.
    pub fn is_loop_prefetched(&self) -> bool {
        self.shared.prefetch.is_published()
    }

    /// Turns the jog wheel by `ticks` (positive is forward): while playing a short speed bend of
    /// 1% per tick (25% at most), while paused a seek of 10 ms per tick.
    pub fn jog(&self, ticks: f64) {
        if !ticks.is_finite() || !self.is_loaded() {
            return;
        }
        if self.is_playing() {
            let bend = self.shared.jog_bend.load() + ticks * JOG_BEND_PER_TICK;
            self.shared
                .jog_bend
                .store(bend.clamp(-MAX_JOG_BEND, MAX_JOG_BEND));
        } else {
            let step = ticks * JOG_SEEK_SECONDS * self.file_sample_rate();
            let last = self.length_frames().max(1) - 1;
            self.seek((self.position_frames() + step.round() as i64).clamp(0, last));
        }
    }

    /// Sets the user's tempo fader rate. Sync never calls this: it only changes the temporary
    /// correction in [`Self::effective_rate`].
    pub fn set_rate(&self, rate: f64) {
        self.shared.rate.store(rate.clamp(0.0, MAX_RATE));
    }

    /// The user's tempo fader rate (1.0 = the track's own tempo).
    pub fn rate(&self) -> f64 {
        self.shared.rate.load()
    }

    /// Sets the temporary multiplier sync applies on top of the tempo fader (`1.0` releases it).
    pub(crate) fn set_rate_correction(&self, correction: f64) {
        let correction = if correction.is_finite() {
            correction.clamp(0.0, MAX_RATE)
        } else {
            1.0
        };
        self.shared.rate_correction.store(correction);
    }

    /// What the deck plays at: the tempo fader rate times the temporary sync correction.
    pub fn effective_rate(&self) -> f64 {
        self.shared.effective_rate()
    }

    /// Marks the deck's tempo as coming from outside (DVS): sync never steers it, and rate
    /// changes made meanwhile are not the DJ handling it. Control threads.
    pub fn set_externally_clocked(&self, on: bool) {
        self.shared.external_clock.store(on, Relaxed);
    }

    pub fn is_externally_clocked(&self) -> bool {
        self.shared.external_clock.load(Relaxed)
    }

    /// Counters of what the user did to this deck. Control threads.
    pub fn touches(&self) -> Arc<DeckTouches> {
        Arc::clone(&self.shared.touches)
    }

    pub fn is_loaded(&self) -> bool {
        self.shared.loaded.load(Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    /// Why the deck cannot go on with its track; the next load clears it.
    pub fn fault(&self) -> Option<DeckFault> {
        self.shared.fault()
    }

    /// Length of the active loop in source frames; 0 when not looping.
    pub fn loop_frames(&self) -> i64 {
        let bounds = self.loop_state();
        if self.is_looping() {
            (bounds.end - bounds.start).max(0)
        } else {
            0
        }
    }

    /// Counts the tracks loaded and unloaded.
    pub(crate) fn load_count(&self) -> u32 {
        self.shared.touches.read().loads
    }

    pub fn is_errored(&self) -> bool {
        self.fault().is_some()
    }

    pub fn has_finished(&self) -> bool {
        self.shared.finished.load(Relaxed)
    }

    pub fn length_frames(&self) -> i64 {
        self.shared.length_frames.load(Relaxed)
    }

    pub fn file_sample_rate(&self) -> f64 {
        self.shared.file_sample_rate.load()
    }

    pub fn position_frames(&self) -> i64 {
        self.shared.position_frames.load(Relaxed)
    }

    /// What the audio thread is sounding, for the FX racks on that thread.
    pub(crate) fn clock(&self) -> Arc<DeckClock> {
        Arc::clone(&self.shared.clock)
    }

    pub fn underrun_count(&self) -> u32 {
        self.shared.underruns.load(Relaxed)
    }

    /// True once the decoder has acknowledged the latest control reposition and the audio thread
    /// has drained the ring for it. Tests use it to know a seek or hand-over has really landed.
    #[cfg(test)]
    pub(crate) fn handshake_settled(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let sh = &self.shared;
        sh.ack_epoch.load(Acquire) == sh.request_epoch.load(Acquire)
            && sh.drained_seq.load(Acquire) == sh.ack_seq.load(Acquire)
    }

    /// Test hook: the target of the latest control reposition, even before it lands.
    #[cfg(test)]
    pub(crate) fn pending_target(&self) -> i64 {
        self.shared.seek_target.load(Relaxed)
    }

    /// Test hook: how many control repositions have been requested.
    #[cfg(test)]
    pub(crate) fn reposition_count(&self) -> u32 {
        use std::sync::atomic::Ordering::Acquire;
        self.shared.request_epoch.load(Acquire)
    }

    /// The published loop prefetch slot, so a test can see a refill land.
    #[cfg(test)]
    pub(crate) fn published_prefetch_slot(&self) -> Option<usize> {
        self.shared.prefetch.published()
    }

    /// Stereo frames currently buffered in the ring, readable from any thread.
    pub fn buffered_frames(&self) -> usize {
        let written = self.shared.written_samples.load(Relaxed);
        let read = self.shared.read_samples.load(Relaxed);
        let stride = u64::from(self.shared.ack_stride.load(Relaxed)).max(2);
        (written.saturating_sub(read) / stride) as usize
    }

    /// Triggers hotcue `index`: sets an empty cue at the playhead, otherwise jumps to it.
    pub fn trigger_hotcue(&self, index: usize) {
        match self.shared.hotcues.get(index) {
            Some(cue) => self.seek(cue),
            None => self.shared.hotcues.set(index, self.position_frames()),
        }
    }

    pub fn clear_hotcue(&self, index: usize) {
        self.shared.hotcues.clear(index);
    }

    pub fn set_hotcue(&self, index: usize, frame: i64) {
        self.shared.hotcues.set(index, frame);
    }

    pub fn hotcue(&self, index: usize) -> Option<i64> {
        self.shared.hotcues.get(index)
    }

    /// The deck's main cue point in source frames, or `None` when unset.
    pub fn main_cue(&self) -> Option<i64> {
        self.shared.main_cue.get()
    }

    /// Sets the main cue point (clamped to zero).
    pub fn set_main_cue(&self, frame: i64) {
        self.shared.main_cue.set(frame);
    }

    pub fn clear_main_cue(&self) {
        self.shared.main_cue.clear();
    }

    /// The Cue button: stopped, stores the playhead as the main cue; playing, jumps to the main cue
    /// (the start when none is set) and pauses. An unloaded deck ignores the press and returns false.
    pub fn press_main_cue(&self) -> bool {
        if !self.is_loaded() {
            return false;
        }
        if self.is_playing() {
            self.pause();
            self.seek(self.main_cue().unwrap_or(0));
        } else {
            self.set_main_cue(self.position_frames());
        }
        true
    }

    /// Plays backwards at the effective rate, from the recent audio the deck keeps (about 22 s,
    /// re-read as it runs out). Needs [`DeckAudio::prepare`] first; silent without it.
    pub fn set_reverse(&self, on: bool) {
        if self.shared.reverse.swap(on, Relaxed) != on {
            self.shared.control_revision.fetch_add(1, Release);
        }
    }

    pub fn is_reverse(&self) -> bool {
        self.shared.reverse.load(Relaxed)
    }

    /// Key-lock: tempo follows rate while pitch stays put. Needs [`DeckAudio::prepare`] first.
    pub fn set_keylock(&self, enabled: bool) {
        self.shared.keylock.store(enabled, Relaxed);
    }

    pub fn is_keylock(&self) -> bool {
        self.shared.keylock.load(Relaxed)
    }
}

/// Closes the live window a deck stops using for good: on a new track or an unload (`track_changed`),
/// or when another live window replaces it. Leaving live mode for file stems or plain playback keeps
/// it open, so the same live set can be attached again. Caller holds the hand-over lock.
fn retire_live_window(
    pending: &mut shared::Pending,
    track_changed: bool,
    next: Option<Arc<StemWindow>>,
) {
    let replaced = match (&pending.live_window, &next) {
        (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
        _ => false,
    };
    if track_changed || replaced {
        if let Some(old) = pending.live_window.take() {
            old.close();
        }
    }
    if next.is_some() {
        pending.live_window = next;
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        if let Some(window) = self.shared.pending.lock_unpoisoned().live_window.take() {
            window.close();
        }
        self.shared.stop.store(true, Release);
        if let Some(handle) = self.decoder.take() {
            let _ = handle.join();
        }
    }
}

impl DeckAudio {
    /// What timecode needs of this deck after it rendered a block. Audio thread.
    pub(crate) fn timecode_state(&self) -> DeckTime {
        let file_rate = self.shared.file_sample_rate.load();
        let heard = self.shared.clock.heard();
        let frame = match heard {
            Some(h) => h.frame,
            None => self.shared.position_frames.load(Relaxed) as f64,
        };
        DeckTime {
            loaded: self.shared.loaded.load(Relaxed) && file_rate > 0.0,
            playing: heard.is_some(),
            seconds: frame / file_rate.max(1.0),
            // Media seconds per second of output.
            speed: heard.map_or(0.0, |h| {
                h.step * self.shared.device_sample_rate.load() / file_rate.max(1.0)
            }),
        }
    }

    /// Renders one stereo block. Both slices have the same length.
    pub fn render_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.playback.render(&self.shared, left, right);
    }

    /// Sets the device rate used for interpolation and sizes the mono sink. Control thread,
    /// before audio runs.
    pub fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        let rate = if sample_rate > 0.0 {
            sample_rate
        } else {
            DEFAULT_DEVICE_RATE
        };
        self.shared.device_sample_rate.store(rate);
        self.mono_sink.resize(max_block_size.max(1), 0.0);
        self.playback
            .prepare_keylock(rate as u32, max_block_size.max(1));
        self.playback.set_varispeed_quality(self.varispeed);
        self.playback.prepare_reverse();
    }

    /// Chooses how rate changes are interpolated (default: [`VarispeedQuality::Sinc`]). Takes
    /// effect at once and allocates, so call it on the control thread before audio runs; `prepare`
    /// applies the choice again.
    pub fn set_varispeed_quality(&mut self, quality: VarispeedQuality) {
        self.varispeed = quality;
        self.playback.set_varispeed_quality(quality);
    }

    /// Test hook: lets the rubato path take exact unity as well.
    #[cfg(test)]
    pub(crate) fn disable_fades(&mut self) {
        self.playback.disable_fades();
    }

    #[cfg(test)]
    pub(crate) fn force_varispeed_at_unity(&mut self, force: bool) {
        self.playback.force_varispeed_at_unity(force);
    }
}

impl AudioCallback for DeckAudio {
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        DeckAudio::prepare(self, sample_rate, max_block_size);
    }

    fn process(&mut self, _inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        match outputs {
            [] => {}
            [mono] => {
                // Render through the sink in chunks; the left output receives the left channel.
                let total = mono.len();
                let cap = self.mono_sink.len();
                let mut done = 0;
                while done < total {
                    let n = (total - done).min(cap);
                    self.playback.render(
                        &self.shared,
                        &mut mono[done..done + n],
                        &mut self.mono_sink[..n],
                    );
                    done += n;
                }
            }
            [left, right, rest @ ..] => {
                self.playback.render(&self.shared, left, right);
                for extra in rest {
                    extra.fill(0.0);
                }
            }
        }
    }
}

impl Deck {
    /// Applies the parameters the deck owns: `play`, `cue`, `rate`, `keylock`, `reverse`, the nudge
    /// buttons, loop exit and reloop,
    /// `seek` (0..1 of length) and hotcues (>= 0.5 triggers, `clear` clears). Returns `false` for the
    /// parameters [`crate::DeckControl`] owns (sync, slip, quantize, quantized loops) and for any
    /// id the deck does not know.
    pub(crate) fn set_deck_param(&self, p: &DeckParam, value: f64) -> bool {
        match p {
            DeckParam::Play => self.set_playing(value >= 0.5),
            DeckParam::Cue => {
                if value >= 0.5 {
                    self.press_main_cue();
                }
            }
            DeckParam::Rate => {
                // A platter is not the DJ's tempo control, so it does not disturb sync.
                if !self.is_externally_clocked() {
                    self.shared.touches.tempo_moved();
                }
                self.set_rate(value);
            }
            DeckParam::Keylock => self.set_keylock(value >= 0.5),
            DeckParam::NudgeBack => self.shared.nudge_back.store(value >= 0.5, Relaxed),
            DeckParam::NudgeForward => self.shared.nudge_forward.store(value >= 0.5, Relaxed),
            DeckParam::Reverse => self.set_reverse(value >= 0.5),
            DeckParam::LoopExit => {
                if value >= 0.5 {
                    self.exit_loop();
                }
            }
            DeckParam::LoopReloop => {
                if value >= 0.5 {
                    self.reloop();
                }
            }
            DeckParam::Jog => self.jog(value),
            DeckParam::Seek => {
                let len = self.length_frames() as f64;
                self.seek((value.clamp(0.0, 1.0) * len) as i64);
            }
            DeckParam::Hotcue { index, clear } => {
                if value >= 0.5 {
                    if *clear {
                        self.clear_hotcue(usize::from(*index));
                    } else {
                        self.trigger_hotcue(usize::from(*index));
                    }
                }
            }
            DeckParam::LoopQuantized(_)
            | DeckParam::Sync
            | DeckParam::SyncMaster
            | DeckParam::Slip
            | DeckParam::Quantize
            | DeckParam::GridDouble
            | DeckParam::GridHalf
            | DeckParam::GridDownbeatHere
            | DeckParam::GridNudgeBack
            | DeckParam::GridNudgeForward
            | DeckParam::GridBeatsPerBar => return false,
        }
        true
    }
}

impl ParamTarget for Deck {
    /// Handles `deck.<d>.<param>` ids; the deck index is the owner's concern.
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        match id {
            ParamId::Deck { p, .. } => self.set_deck_param(p, value),
            _ => false,
        }
    }
}

impl ParameterTarget for Deck {
    /// The id after `deck.<d>.`: `play`, `hotcue2.clear`, and so on. Unknown ids return false.
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id.parse::<DeckParam>() {
            Ok(p) => self.set_deck_param(&p, value),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
