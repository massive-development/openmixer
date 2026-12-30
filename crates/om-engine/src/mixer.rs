//! Mixer: channel strips, crossfader, master bus and PFL cue bus.
//!
//! [`Mixer::new`] returns the audio-side owner and a [`MixerControl`]. The control handle is the
//! shared entry point for MIDI, UI and tests: it writes atomics that the audio side reads at the
//! start of each chunk, and it queues insert changes. Threads: `prepare` on the control thread;
//! `process` on the audio thread; `MixerControl` from any non-audio thread.

mod channel;
mod control;
pub(crate) mod pdc;
mod shared;

use crate::sampler::SamplerAudio;
use crate::stage::{ProcessStage, StageChain};
use channel::{Bus, ChannelStrip};
use om_dsp::{Crossfader, CrossfaderCurve, PeakLimiter};
use pdc::CompDelay;
use shared::{assign_from_u8, MixerShared};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub use control::MixerControl;
pub use pdc::MAX_COMPENSATION_SECONDS;
pub use shared::{MAX_CHANNELS, MAX_GAIN, MAX_TRIM};

/// Meter decay time constant in seconds.
const METER_DECAY_SECONDS: f32 = 0.3;
const DEFAULT_SAMPLE_RATE: f64 = 44_100.0;
/// The master bus never leaves the mixer above this (0 dBFS): sums over full scale are turned
/// down instead of clipped, and anything below it passes unchanged.
pub const MASTER_CEILING: f32 = 1.0;
/// How fast the master limiter lets go after a peak.
const LIMITER_RELEASE_SECONDS: f64 = 0.2;

/// The master and headphone gains the last block ended on; `None` until the first block.
#[derive(Debug, Clone, Copy, Default)]
struct OutputGains {
    master: Option<f32>,
    cue_level: Option<f32>,
    cue_mix: Option<f32>,
}

/// A linear gain ramp over one block, from where the last block ended to the current value.
fn ramp(applied: &mut Option<f32>, target: f32, n: usize) -> (f32, f32) {
    let start = applied.replace(target).unwrap_or(target);
    (start, (target - start) / n as f32)
}

/// One channel's input. `None` on a side means silence; a missing right side copies the left.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChannelInput<'a> {
    pub left: Option<&'a [f32]>,
    pub right: Option<&'a [f32]>,
}

pub struct Mixer {
    shared: Arc<MixerShared>,
    channels: Vec<ChannelStrip>,
    crossfader: Crossfader,
    applied_crossfader: f32,
    applied_curve: CrossfaderCurve,
    master_inserts: StageChain,
    limiter: PeakLimiter,
    gains: OutputGains,
    sampler: Option<SamplerAudio>,
    /// The sampler's own output, so it can be delayed like a channel before it joins the master.
    sampler_bus: [Vec<f32>; 2],
    sampler_delay: CompDelay,
    /// Delays the PFL bus by the master inserts' latency, so it lines up with master in the phones.
    cue_delay: CompDelay,
    sample_rate: f64,
    max_block: usize,
    prepared: bool,
}

impl Mixer {
    /// Builds the mixer with `num_channels` clamped to `1..=MAX_CHANNELS`. Control thread.
    pub fn new(num_channels: usize) -> (Self, MixerControl) {
        let n = num_channels.clamp(1, MAX_CHANNELS);
        let shared = Arc::new(MixerShared::new(n));
        let mut channels = Vec::with_capacity(n);
        let mut channel_inserts = Vec::with_capacity(n);
        for index in 0..n {
            let (inserts, insert) = StageChain::new();
            channels.push(ChannelStrip::new(Arc::clone(&shared), index, inserts));
            channel_inserts.push(insert);
        }
        let (master_inserts, master_insert) = StageChain::new();
        let crossfader = Crossfader::default();
        let mixer = Self {
            shared: Arc::clone(&shared),
            channels,
            applied_crossfader: crossfader.position(),
            applied_curve: crossfader.curve(),
            crossfader,
            master_inserts,
            limiter: PeakLimiter::new(DEFAULT_SAMPLE_RATE, MASTER_CEILING, LIMITER_RELEASE_SECONDS),
            gains: OutputGains::default(),
            sampler: None,
            sampler_bus: [Vec::new(), Vec::new()],
            sampler_delay: CompDelay::default(),
            cue_delay: CompDelay::default(),
            sample_rate: DEFAULT_SAMPLE_RATE,
            max_block: 0,
            prepared: false,
        };
        let control = MixerControl::new(shared, channel_inserts, master_insert);
        (mixer, control)
    }

    pub fn num_channels(&self) -> usize {
        self.channels.len()
    }

    /// How much of channel `ch` the fader and crossfader let through. Audio thread.
    pub(crate) fn channel_gain(&self, ch: usize) -> f32 {
        let Some(strip) = self.shared.channels.get(ch) else {
            return 0.0;
        };
        let assign = assign_from_u8(strip.assign.load(Ordering::Relaxed));
        strip.fader.load() * Crossfader::gain_for(self.crossfader.gains(), assign)
    }

    /// Gives the mixer the sampler to mix into the master bus: after the channels are summed and
    /// before the master gain, the master inserts and the meters. Control thread, before audio runs.
    pub fn attach_sampler(&mut self, sampler: SamplerAudio) {
        self.sampler = Some(sampler);
    }

    /// Control thread, before audio runs. Sizes every buffer for `max_block_size` frames.
    pub fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        self.sample_rate = if sample_rate > 0.0 {
            sample_rate
        } else {
            DEFAULT_SAMPLE_RATE
        };
        self.max_block = max_block_size.max(1);
        for channel in &mut self.channels {
            channel.prepare(self.sample_rate, self.max_block);
        }
        self.master_inserts
            .prepare(self.sample_rate, self.max_block);
        self.limiter = PeakLimiter::new(self.sample_rate, MASTER_CEILING, LIMITER_RELEASE_SECONDS);
        self.gains = OutputGains::default();
        let max_delay = pdc::max_frames(self.sample_rate);
        self.sampler_bus = [vec![0.0; self.max_block], vec![0.0; self.max_block]];
        self.sampler_delay.prepare(max_delay);
        self.cue_delay.prepare(max_delay);
        if let Some(sampler) = self.sampler.as_mut() {
            sampler.prepare(self.sample_rate, self.max_block);
        }
        self.shared.master_peak_left.reset();
        self.shared.master_peak_right.reset();
        self.prepared = true;
    }

    /// Audio thread: the master gain, for signals mixed in after the mixer.
    pub(crate) fn master_gain(&self) -> f32 {
        self.shared.master_gain.load()
    }

    /// Audio thread: plugin delay from deck to master, for signals mixed in after the mixer.
    pub(crate) fn plugin_delay(&self) -> usize {
        self.shared.plugin_delay.load(Ordering::Relaxed)
    }

    /// Audio thread. Renders `master_l.len()` frames into the four outputs, which are overwritten.
    /// `inputs` holds one entry per channel; missing entries are silent. Before `prepare` the
    /// outputs are silenced.
    pub fn process(
        &mut self,
        inputs: &[ChannelInput<'_>],
        master_l: &mut [f32],
        master_r: &mut [f32],
        cue_l: &mut [f32],
        cue_r: &mut [f32],
    ) {
        let total = master_l.len();
        assert!(
            master_r.len() == total && cue_l.len() == total && cue_r.len() == total,
            "mixer outputs must have equal length"
        );
        if !self.prepared {
            for out in [master_l, master_r, cue_l, cue_r] {
                out.fill(0.0);
            }
            return;
        }
        let num = self.channels.len();
        let mut done = 0;
        while done < total {
            let n = self.max_block.min(total - done);
            let end = done + n;
            let mut shifted = [ChannelInput::default(); MAX_CHANNELS];
            for (c, slot) in shifted.iter_mut().enumerate().take(num) {
                if let Some(input) = inputs.get(c) {
                    slot.left = input.left.map(|s| &s[done..end]);
                    slot.right = input.right.map(|s| &s[done..end]);
                }
            }
            let mut bus = Bus {
                master_l: &mut master_l[done..end],
                master_r: &mut master_r[done..end],
                cue_l: &mut cue_l[done..end],
                cue_r: &mut cue_r[done..end],
            };
            self.process_chunk(&shifted[..num], &mut bus, n);
            done = end;
        }
    }

    fn process_chunk(&mut self, inputs: &[ChannelInput<'_>], bus: &mut Bus<'_>, n: usize) {
        bus.clear();
        let decay = (-(n as f32) / (self.sample_rate as f32 * METER_DECAY_SECONDS)).exp();
        self.sync_crossfader();
        let xf = self.crossfader.gains();
        let longest = self.align_channels();
        for (channel, input) in self.channels.iter_mut().zip(inputs) {
            channel.render(input.left, input.right, xf, bus, n, decay, longest);
        }
        let master = self.finish_master(bus, n, decay, longest);
        self.cue_delay
            .process(&mut bus.cue_l[..n], &mut bus.cue_r[..n], master);
        self.shared
            .plugin_delay
            .store(longest + master, Ordering::Relaxed);
        self.mix_headphones(bus, n);
    }

    /// Applies queued insert swaps and returns the latency every channel is padded to. Latency
    /// beyond the bound is left uncompensated and reported.
    fn align_channels(&mut self) -> usize {
        let mut slowest = 0;
        for channel in &mut self.channels {
            slowest = slowest.max(channel.apply_inserts());
        }
        self.master_inserts.apply_commands();
        let bound = pdc::max_frames(self.sample_rate);
        let worst = slowest.max(self.master_inserts.latency_frames());
        self.shared
            .uncompensated
            .store(worst.saturating_sub(bound), Ordering::Relaxed);
        slowest.min(bound)
    }

    /// Copies control-thread crossfader values into the DSP unit when they have changed.
    fn sync_crossfader(&mut self) {
        let position = self.shared.crossfader.load();
        if position != self.applied_crossfader {
            self.crossfader.set_position(position);
            self.applied_crossfader = position;
        }
        let curve = if self.shared.constant_power.load(Ordering::Relaxed) {
            CrossfaderCurve::ConstantPower
        } else {
            CrossfaderCurve::Linear
        };
        if curve != self.applied_curve {
            self.crossfader.set_curve(curve);
            self.applied_curve = curve;
        }
    }

    /// Returns the master inserts' compensated latency.
    fn finish_master(&mut self, bus: &mut Bus<'_>, n: usize, decay: f32, longest: usize) -> usize {
        self.mix_sampler(bus, n, longest);
        let target = self.shared.master_gain.load();
        let (mut gain, step) = ramp(&mut self.gains.master, target, n);
        for (l, r) in bus.master_l[..n].iter_mut().zip(&mut bus.master_r[..n]) {
            *l *= gain;
            *r *= gain;
            gain += step;
        }
        self.master_inserts.run(bus.master_l, bus.master_r, longest);
        // Last on the bus, so it also catches what a plugin adds.
        self.limiter
            .process(&mut bus.master_l[..n], &mut bus.master_r[..n], true);

        let (mut peak_l, mut peak_r) = (0.0_f32, 0.0_f32);
        for (l, r) in bus.master_l[..n].iter().zip(&bus.master_r[..n]) {
            peak_l = peak_l.max(l.abs());
            peak_r = peak_r.max(r.abs());
        }
        self.shared.master_peak_left.push(peak_l, decay);
        self.shared.master_peak_right.push(peak_r, decay);
        self.shared.blocks.fetch_add(1, Ordering::Relaxed);
        self.master_inserts
            .latency_frames()
            .min(pdc::max_frames(self.sample_rate))
    }

    fn mix_sampler(&mut self, bus: &mut Bus<'_>, n: usize, delay: usize) {
        let Some(sampler) = self.sampler.as_mut() else {
            return;
        };
        let [left, right] = &mut self.sampler_bus;
        let (left, right) = (&mut left[..n], &mut right[..n]);
        left.fill(0.0);
        right.fill(0.0);
        sampler.process(left, right);
        self.sampler_delay.process(left, right, delay);
        let dst = bus.master_l[..n].iter_mut().zip(&mut bus.master_r[..n]);
        for ((dst_l, dst_r), (l, r)) in dst.zip(left.iter().zip(right.iter())) {
            *dst_l += l;
            *dst_r += r;
        }
    }

    fn mix_headphones(&mut self, bus: &mut Bus<'_>, n: usize) {
        let target = self.shared.cue_level.load();
        let (mut level, level_step) = ramp(&mut self.gains.cue_level, target, n);
        let target = self.shared.cue_mix.load();
        let (mut mix, mix_step) = ramp(&mut self.gains.cue_mix, target, n);
        let master_l = bus.master_l[..n].iter();
        let master_r = bus.master_r[..n].iter();
        for ((cl, cr), (ml, mr)) in bus.cue_l[..n]
            .iter_mut()
            .zip(&mut bus.cue_r[..n])
            .zip(master_l.zip(master_r))
        {
            *cl = level * ((1.0 - mix) * *cl + mix * ml);
            *cr = level * ((1.0 - mix) * *cr + mix * mr);
            level += level_step;
            mix += mix_step;
        }
    }
}
