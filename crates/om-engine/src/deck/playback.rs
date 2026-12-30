//! Audio-thread side of a deck: services the seek handshake, pulls frames from the ring and
//! renders them at `rate * file_rate / device_rate` through rubato (`varispeed.rs`) or, where that
//! does not apply, with linear interpolation, or through the key-lock stretcher when that is on
//! (`keylock.rs`). Allocation-free and lock-free.

use super::clock::Heard;
use super::loop_state::LoopSnapshot;
use super::prefetch::PrefetchSlot;
use super::shared::Shared;
use keylock::KeylockState;
use om_core::DeckFault;
use om_dsp::{StemMixer, StemMixerControl, STEM_FRAME_FLOATS};
use reverse::Reverse;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::Arc;

mod keylock;
mod reverse;
mod varispeed;

use varispeed::Varispeed;
pub use varispeed::VarispeedQuality;

/// Which renderer produced the last block, so a switch between them can be handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    /// Nothing rendered since a seek, a key-lock block or `configure_varispeed`.
    Cold,
    Linear,
    Rubato,
}

pub(super) struct Playback {
    ring: rtrb::Consumer<f32>,
    primed: bool,
    have_first: bool,
    phase: f64,
    prev: [f32; 2],
    next: [f32; 2],
    prev_idx: i64,
    next_idx: i64,
    /// Next source frame the interpolator will pull.
    read_idx: i64,
    /// Source frame at the ring's read head.
    ring_idx: i64,
    ring_wanted: i64,
    last_control_ack: u32,
    /// Floats consumed from the ring so far (mirrors `Shared::read_samples`).
    read_samples: u64,
    /// Loop bounds as of the current block.
    loop_snap: LoopSnapshot,
    /// Prefetch slot the playhead reads from while inside a loop, held until released.
    slot: Option<usize>,
    /// Load id of the track being played; prefetch slots from other tracks are unusable.
    playing_load_id: u32,
    keylock: KeylockState,
    /// Rubato varispeed state; `None` until `configure_varispeed` builds it (or for `Linear`).
    vs: Option<Box<Varispeed>>,
    path: Path,
    /// Last frame of the previous block, for blending across a path switch.
    last_out: [f32; 2],
    /// Source frame of the block's last output frame; `None` until a whole block has been played.
    heard: Option<f64>,
    /// Play exactly unity on the linear path (bit-exact, no delay). Tests turn it off.
    unity_bypass: bool,
    /// Floats per ring frame, adopted from the decoder's ack: 2 in plain mode, 8 in stem mode.
    stride: usize,
    /// The pause and start fade: 0 while stopped, 1 while playing.
    gain: f32,
    /// Off only in tests that compare the very first samples of a run.
    fades: bool,
    /// Folds eight-float stem frames into stereo at pull time, ahead of the interpolator and the
    /// key-lock stretcher, so a stem deck still has one of each.
    mixer: StemMixer,
    rev: Reverse,
}

impl Playback {
    pub(super) fn new(ring: rtrb::Consumer<f32>, stems: Arc<StemMixerControl>) -> Self {
        Self {
            stride: 2,
            gain: 0.0,
            fades: true,
            mixer: StemMixer::new(stems),
            ring,
            primed: false,
            have_first: false,
            phase: 0.0,
            prev: [0.0; 2],
            next: [0.0; 2],
            prev_idx: 0,
            next_idx: 0,
            read_idx: 0,
            ring_idx: 0,
            ring_wanted: 0,
            last_control_ack: 0,
            read_samples: 0,
            loop_snap: LoopSnapshot::default(),
            slot: None,
            playing_load_id: 0,
            keylock: KeylockState::new(),
            vs: None,
            path: Path::Cold,
            last_out: [0.0; 2],
            heard: None,
            unity_bypass: true,
            rev: Reverse::default(),
        }
    }

    /// Renders one block. Both slices have the same length. Silence unless playing and loaded,
    /// except for the few milliseconds a pause takes to fade out.
    pub(super) fn render(&mut self, sh: &Shared, left: &mut [f32], right: &mut [f32]) {
        self.heard = None;
        let step =
            sh.effective_rate() * (sh.file_sample_rate.load() / sh.device_sample_rate.load());
        let playing = sh.playing.load(Relaxed);
        if !self.is_running(sh, playing) {
            clear_tail(left, right, 0);
        } else {
            let gain_step = fade_step(sh.device_sample_rate.load());
            // A pause renders no more than its fade, so it resumes all but where it stopped.
            let n = if playing {
                left.len()
            } else {
                left.len().min((self.gain / gain_step).ceil() as usize)
            };
            let paused_at = sh.position_frames.load(Relaxed);
            clear_tail(left, right, n);
            self.render_block(sh, &mut left[..n], &mut right[..n], step);
            self.fade(&mut left[..n], &mut right[..n], playing, gain_step);
            if !playing {
                sh.position_frames.store(paused_at, Relaxed);
                self.heard = None;
            }
            if !sh.playing.load(Relaxed) && sh.finished.load(Relaxed) {
                // The track ran out: there is nothing left to fade.
                self.gain = 0.0;
            }
        }
        sh.decay_jog(left.len() as f64 / sh.device_sample_rate.load());
        // No source clock in reverse: beat-synced effects free-run.
        if self.reversing() {
            self.heard = None;
        }
        sh.clock
            .publish(self.heard.map(|frame| Heard { frame, step }));
    }

    /// Takes in control changes and says whether this block has audio to render.
    fn is_running(&mut self, sh: &Shared, playing: bool) -> bool {
        if sh.fault() == Some(DeckFault::Decoder) || !sh.loaded.load(Relaxed) {
            self.gain = 0.0;
            return false;
        }
        self.service_handshake(sh) && (playing || self.gain > 0.0)
    }

    /// Ramps the block towards full when playing, towards silence when not. A start ramps from
    /// the first sample that is not silent, so waiting for the decoder does not use it up.
    fn fade(&mut self, left: &mut [f32], right: &mut [f32], playing: bool, step: f32) {
        if !self.fades {
            self.gain = f32::from(u8::from(playing));
            return;
        }
        if playing && self.gain >= 1.0 {
            return;
        }
        let towards = if playing { step } else { -step };
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if self.gain == 0.0 && *l == 0.0 && *r == 0.0 {
                continue;
            }
            self.gain = (self.gain + towards).clamp(0.0, 1.0);
            *l *= self.gain;
            *r *= self.gain;
        }
    }

    fn render_block(&mut self, sh: &Shared, left: &mut [f32], right: &mut [f32], step: f64) {
        if let Some(snap) = sh.loop_state.load() {
            self.loop_snap = snap;
        }
        if self.stride > 2 {
            self.mixer.update_targets();
        }
        if sh.reverse.load(Relaxed) {
            self.path = Path::Cold;
            self.render_reverse(sh, left, right, step);
            return;
        }
        self.leave_reverse(sh);
        if sh.keylock.load(Relaxed) && self.keylock.stretch.is_some() {
            self.path = Path::Cold;
            self.render_keylocked(sh, left, right);
            return;
        }
        if self.keylock_engaged() {
            self.leave_keylock();
        }
        if self.varispeed_applies(step) {
            self.render_varispeed(sh, left, right, step);
            return;
        }
        if self.path == Path::Rubato {
            self.leave_varispeed();
        }
        self.render_interpolated(sh, left, right);
        self.path = Path::Linear;
        self.remember_last_frame(left, right);
    }

    /// Chooses the varispeed quality and builds its resampler. Allocates; control thread, before
    /// audio runs.
    pub(super) fn set_varispeed_quality(&mut self, quality: VarispeedQuality) {
        self.configure_varispeed(quality);
    }

    /// Test hook: lets the rubato path take exact unity too.
    #[cfg(test)]
    pub(super) fn disable_fades(&mut self) {
        self.fades = false;
    }

    #[cfg(test)]
    pub(super) fn force_varispeed_at_unity(&mut self, force: bool) {
        self.unity_bypass = !force;
    }

    fn service_handshake(&mut self, sh: &Shared) -> bool {
        let req = sh.request_epoch.load(Acquire);
        let ack = sh.ack_epoch.load(Acquire);
        if ack != req {
            return false;
        }

        let seq = sh.ack_seq.load(Acquire);
        if sh.drained_seq.load(Relaxed) != seq {
            // Everything buffered before the ack is stale.
            let stale = self.ring.slots();
            let skipped = discard(&mut self.ring, stale);
            self.consume(sh, skipped);
            self.ring_idx = sh.ack_target.load(Relaxed);
            self.stride = (sh.ack_stride.load(Relaxed) as usize).clamp(2, STEM_FRAME_FLOATS);
            sh.drained_seq.store(seq, Release);
        }
        if ack != self.last_control_ack {
            self.reset_playhead(sh, ack);
        }
        true
    }

    fn reset_playhead(&mut self, sh: &Shared, ack: u32) {
        self.last_control_ack = ack;
        let load_id = sh.ack_load_id.load(Relaxed);
        self.rev
            .reposition(self.ring_idx, load_id == self.playing_load_id);
        self.playing_load_id = load_id;
        self.read_idx = self.ring_idx;
        self.ring_wanted = self.ring_idx;
        self.prev_idx = self.ring_idx;
        self.next_idx = self.ring_idx;
        self.primed = false;
        self.have_first = false;
        self.phase = 0.0;
        self.path = Path::Cold;
        self.keylock.on_playhead_reset();
        // A jump or load while stopped must not fade out from the new place.
        if !sh.playing.load(Relaxed) {
            self.gain = 0.0;
        }
        self.release_slot(sh);
        if self.stride > 2 {
            // Stem mode: start from the control state, at the file's rate, with quiet filters.
            self.mixer.prepare(sh.file_sample_rate.load());
        }
        sh.position_frames.store(self.ring_idx, Relaxed);
    }

    fn consume(&mut self, sh: &Shared, samples: usize) {
        self.read_samples += samples as u64;
        sh.read_samples.store(self.read_samples, Relaxed);
    }

    fn reached_end(&self, sh: &Shared) -> bool {
        // Re-check readability after seeing end-of-stream: the decoder's last write may race.
        if self.slot.is_none()
            && self.ring_idx == self.read_idx
            && sh.end_of_stream.load(Acquire)
            && self.ring.slots() < self.stride
        {
            sh.playing.store(false, Relaxed);
            // A deck stopped by a failed read has not finished its track.
            if sh.fault() != Some(DeckFault::Read) {
                sh.finished.store(true, Relaxed);
            }
            return true;
        }
        false
    }

    fn note_starved(&self, sh: &Shared) {
        if !self.reached_end(sh) {
            sh.underruns.fetch_add(1, Relaxed);
        }
    }

    /// Asks the decoder to reposition the ring. Ignored while a request for the same target is
    /// already outstanding.
    fn request_ring(&mut self, sh: &Shared, target: i64) {
        if self.ring_wanted == target {
            return;
        }
        self.ring_wanted = target;
        sh.ring_req_target.store(target, Relaxed);
        sh.ring_req_base.store(self.last_control_ack, Relaxed);
        sh.ring_req_epoch.fetch_add(1, Release);
    }

    fn release_slot(&mut self, sh: &Shared) {
        if self.slot.is_some() {
            sh.prefetch.release();
        }
        self.slot = None;
    }

    fn current_slot<'a>(&self, sh: &'a Shared) -> Option<&'a PrefetchSlot> {
        self.slot.map(|index| sh.prefetch.slot(index))
    }

    /// True when the held slot holds the playing track's loop start.
    fn slot_usable(&self, sh: &Shared) -> bool {
        self.current_slot(sh)
            .is_some_and(|s| self.holds_loop_start(s))
    }

    fn holds_loop_start(&self, slot: &PrefetchSlot) -> bool {
        slot.load_id() == self.playing_load_id
            && slot.start() == self.loop_snap.start
            && slot.stride() == self.stride
    }

    /// True when the decoder published another usable slot for the same loop start than the one
    /// held (a live stem refill that replaced fallback with separated audio).
    fn refilled_slot_published(&self, sh: &Shared) -> bool {
        sh.prefetch.published().is_some_and(|index| {
            self.slot != Some(index) && self.holds_loop_start(sh.prefetch.slot(index))
        })
    }

    /// Switches to the prefetched loop start when the playhead wraps. Falls back to a ring
    /// reposition (not gapless) when no usable slot is published.
    fn enter_loop_slot(&mut self, sh: &Shared) {
        if !self.slot_usable(sh) || self.refilled_slot_published(sh) {
            self.slot = sh.prefetch.acquire();
            if !self.slot_usable(sh) {
                self.release_slot(sh);
                self.request_ring(sh, self.read_idx);
                return;
            }
        }
        let Some(slot) = self.current_slot(sh) else {
            return;
        };
        if !slot.contains(self.read_idx) {
            self.release_slot(sh);
            self.request_ring(sh, self.read_idx);
            return;
        }
        let next_ring_target = slot.start() + slot.length();
        self.request_ring(sh, next_ring_target);
    }

    fn read_slot_frame(&mut self, sh: &Shared) -> Option<[f32; STEM_FRAME_FLOATS]> {
        let slot = self.current_slot(sh)?;
        if !slot.contains(self.read_idx) {
            self.release_slot(sh);
            return None;
        }
        Some(slot.frame(self.read_idx - slot.start()))
    }

    fn read_ring_frame(&mut self, sh: &Shared) -> Option<[f32; STEM_FRAME_FLOATS]> {
        if self.ring_idx != self.read_idx {
            self.request_ring(sh, self.read_idx);
            return None;
        }
        let mut out = [0.0_f32; STEM_FRAME_FLOATS];
        let (got, _) = self.ring.pop_partial_slice(&mut out[..self.stride]);
        if got.len() < self.stride {
            return None;
        }
        self.consume(sh, self.stride);
        self.ring_idx += 1;
        // Reading moves the ring: a later request to an old target is new again.
        self.ring_wanted = self.ring_idx;
        Some(out)
    }

    /// Pulls the next source frame and its index. None when neither the slot nor the ring has it.
    fn pull_frame(&mut self, sh: &Shared) -> Option<(i64, [f32; 2])> {
        let loop_snap = self.loop_snap;
        if loop_snap.active() && self.read_idx >= loop_snap.end && self.read_idx > loop_snap.start {
            // Modulo keeps beat phase when a loop shrinks under the playhead.
            let len = loop_snap.end - loop_snap.start;
            self.read_idx = loop_snap.start + (self.read_idx - loop_snap.start) % len;
            self.enter_loop_slot(sh);
        }
        let index = self.read_idx;
        let frame = match self.read_slot_frame(sh) {
            Some(raw) => self.fold(raw),
            None => match self.read_history_frame() {
                Some(frame) => frame,
                None => {
                    let raw = self.read_ring_frame(sh)?;
                    self.fold(raw)
                }
            },
        };
        self.record_history(index, frame);
        self.read_idx += 1;
        Some((index, frame))
    }

    /// Stem frames are folded to stereo; plain frames pass through.
    fn fold(&mut self, raw: [f32; STEM_FRAME_FLOATS]) -> [f32; 2] {
        if self.stride > 2 {
            self.mixer.mix_frame(&raw)
        } else {
            [raw[0], raw[1]]
        }
    }

    fn pop_frame(&mut self, sh: &Shared) -> bool {
        let Some((index, frame)) = self.next_source_frame(sh) else {
            return false;
        };
        self.keylock.priming_pops += 1;
        self.prev = self.next;
        self.next = frame;
        self.prev_idx = self.next_idx;
        self.next_idx = index;
        true
    }

    fn prime_interpolator(&mut self, sh: &Shared) -> bool {
        if !self.have_first {
            let Some((index, frame)) = self.next_source_frame(sh) else {
                return false;
            };
            self.next = frame;
            self.next_idx = index;
            self.have_first = true;
        }
        if !self.pop_frame(sh) {
            return false;
        }
        self.primed = true;
        self.phase = 0.0;
        true
    }

    fn render_interpolated(&mut self, sh: &Shared, left: &mut [f32], right: &mut [f32]) {
        if !self.primed && !self.prime_interpolator(sh) {
            self.note_starved(sh);
            clear_tail(left, right, 0);
            return;
        }

        let ratio =
            sh.effective_rate() * (sh.file_sample_rate.load() / sh.device_sample_rate.load());
        for i in 0..left.len() {
            while self.phase >= 1.0 {
                if !self.pop_frame(sh) {
                    self.note_starved(sh);
                    clear_tail(left, right, i);
                    sh.position_frames.store(self.prev_idx, Relaxed);
                    return;
                }
                self.phase -= 1.0;
            }
            let t = self.phase as f32;
            left[i] = self.prev[0] + (self.next[0] - self.prev[0]) * t;
            right[i] = self.prev[1] + (self.next[1] - self.prev[1]) * t;
            self.phase += ratio;
        }
        self.heard = Some(self.prev_idx as f64 + self.phase - ratio);
        sh.position_frames.store(self.prev_idx, Relaxed);
    }
}

/// Length of the fade on pause and start.
const FADE_SECONDS: f64 = 0.003;

/// Gain change per device frame of that fade.
fn fade_step(sample_rate: f64) -> f32 {
    (1.0 / (FADE_SECONDS * sample_rate)).min(1.0) as f32
}

/// Zeroes `left` and `right` from index `from` onwards.
/// Discards up to `n` buffered items from the decode ring; returns how many were discarded.
fn discard(ring: &mut rtrb::Consumer<f32>, n: usize) -> usize {
    let count = n.min(ring.slots());
    if count > 0 {
        if let Ok(chunk) = ring.read_chunk(count) {
            chunk.commit_all();
        }
    }
    count
}

fn clear_tail(left: &mut [f32], right: &mut [f32], from: usize) {
    for s in left.iter_mut().skip(from) {
        *s = 0.0;
    }
    for s in right.iter_mut().skip(from) {
        *s = 0.0;
    }
}
