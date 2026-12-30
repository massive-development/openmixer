//! Plugin delay compensation (ADR 0007): channels, sampler and headphones stay aligned when a
//! stage reports latency. Rendered to buffers only, with every block allocation-checked.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_engine::{
    ChannelInput, Mixer, MixerControl, ProcessStage, Sample, SamplerAudio, SamplerControl,
    MAX_COMPENSATION_SECONDS,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const SR: f64 = 48_000.0;
const BLOCK: usize = 256;
const BLOCKS: usize = 8;

/// A plugin stand-in: delays by `latency` frames, reports it, and records its input delay.
struct Latent {
    latency: Arc<AtomicUsize>,
    input_delay: Arc<AtomicUsize>,
    ring: Vec<[f32; 2]>,
    at: usize,
}

impl Latent {
    fn new(latency: &Arc<AtomicUsize>) -> Box<Self> {
        Box::new(Self {
            latency: Arc::clone(latency),
            input_delay: Arc::default(),
            ring: vec![[0.0; 2]; 4_096],
            at: 0,
        })
    }
}

impl ProcessStage for Latent {
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let size = self.ring.len();
        let delay = self.latency.load(Ordering::Relaxed).min(size - 1);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.ring[self.at] = [*l, *r];
            [*l, *r] = self.ring[(self.at + size - delay) % size];
            self.at = (self.at + 1) % size;
        }
    }

    fn latency_frames(&self) -> usize {
        self.latency.load(Ordering::Relaxed)
    }

    fn set_input_delay(&mut self, frames: usize) {
        self.input_delay.store(frames, Ordering::Relaxed);
    }
}

fn latency(frames: usize) -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(frames))
}

fn mixer() -> (Mixer, MixerControl) {
    let (mut mixer, control) = Mixer::new(2);
    mixer.prepare(SR, BLOCK);
    (mixer, control)
}

struct Out {
    master: Vec<f32>,
    cue: Vec<f32>,
}

/// Runs `BLOCKS` blocks with a unit impulse at frame 0 of each channel named in `impulses`.
fn render(mixer: &mut Mixer, impulses: [bool; 2]) -> Out {
    let silence = vec![0.0; BLOCK];
    let mut impulse = silence.clone();
    impulse[0] = 1.0;
    let mut out = Out {
        master: vec![0.0; BLOCK * BLOCKS],
        cue: vec![0.0; BLOCK * BLOCKS],
    };
    let (mut mr, mut cr) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    for block in 0..BLOCKS {
        let inputs = impulses.map(|on| {
            let source: &[f32] = if on && block == 0 { &impulse } else { &silence };
            ChannelInput {
                left: Some(source),
                right: Some(source),
            }
        });
        let at = block * BLOCK..(block + 1) * BLOCK;
        let (master, cue) = (&mut out.master[at.clone()], &mut out.cue[at]);
        assert_no_alloc(|| mixer.process(&inputs, master, &mut mr, cue, &mut cr));
    }
    out
}

/// The frames that carry signal.
fn hits(signal: &[f32]) -> Vec<usize> {
    let loud = signal.iter().enumerate().filter(|(_, v)| v.abs() > 1e-4);
    loud.map(|(n, _)| n).collect()
}

/// Lets a delay change finish its crossfade.
fn settle(mixer: &mut Mixer) {
    render(mixer, [false; 2]);
}

/// `render` allocation-checks each block, the first one after `prepare` included.
#[test]
fn moving_the_crossfader_stop_to_stop_allocates_nothing() {
    let (mut mixer, control) = mixer();
    for position in [1.0, 0.0, 0.5, 1.0] {
        control.set_crossfader(position);
        render(&mut mixer, [true; 2]);
    }
}

#[test]
fn the_fast_channel_waits_for_the_slow_one() {
    let (mut mixer, control) = mixer();
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&latency(300)))));
    assert_eq!(hits(&render(&mut mixer, [true, false]).master), [300]);
    settle(&mut mixer);
    assert_eq!(hits(&render(&mut mixer, [false, true]).master), [300]);
    assert_eq!(control.plugin_delay_frames(), 300);
    assert_eq!(control.uncompensated_frames(), 0);
}

#[test]
fn latencies_in_one_chain_add_up() {
    let (mut mixer, control) = mixer();
    let first = Latent::new(&latency(100));
    let second = Latent::new(&latency(50));
    let seen = Arc::clone(&second.input_delay);
    assert!(control.set_channel_insert(0, 1, Some(first)));
    assert!(control.set_channel_insert(0, 2, Some(second)));
    assert_eq!(hits(&render(&mut mixer, [false, true]).master), [150]);
    assert_eq!(seen.load(Ordering::Relaxed), 100, "behind the first stage");
}

#[test]
fn headphones_stay_aligned_with_master_and_across_channels() {
    let (mut mixer, control) = mixer();
    control.set_pfl(0, true);
    control.set_cue_mix(0.0);
    let master_stage = Latent::new(&latency(64));
    let master_input = Arc::clone(&master_stage.input_delay);
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&latency(200)))));
    assert!(control.set_master_insert(1, Some(master_stage)));
    let out = render(&mut mixer, [true, false]);
    assert_eq!(hits(&out.master), [264]);
    assert_eq!(hits(&out.cue), [264]);
    assert_eq!(master_input.load(Ordering::Relaxed), 200);
    assert_eq!(control.plugin_delay_frames(), 264);
}

#[test]
fn a_latency_change_and_a_removal_realign_without_allocating() {
    let (mut mixer, control) = mixer();
    let reported = latency(100);
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&reported))));
    assert_eq!(hits(&render(&mut mixer, [true, false]).master), [100]);

    reported.store(700, Ordering::Relaxed);
    settle(&mut mixer);
    assert_eq!(hits(&render(&mut mixer, [true, false]).master), [700]);

    assert!(control.set_channel_insert(1, 1, None));
    settle(&mut mixer);
    assert_eq!(hits(&render(&mut mixer, [true, false]).master), [0]);
    assert_eq!(control.plugin_delay_frames(), 0);
}

#[test]
fn latency_beyond_the_bound_is_clamped_and_reported() {
    let (mut mixer, control) = mixer();
    let bound = (SR * MAX_COMPENSATION_SECONDS) as usize;
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&latency(bound + 10)))));
    render(&mut mixer, [false; 2]);
    assert_eq!(control.plugin_delay_frames(), bound);
    assert_eq!(control.uncompensated_frames(), 10);
}

#[test]
fn a_channel_without_input_still_plays_out_its_delayed_audio() {
    let (mut mixer, control) = mixer();
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&latency(BLOCK + 8)))));
    let mut impulse = vec![0.0; BLOCK];
    impulse[0] = 1.0;
    let (mut ml, mut mr) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let (mut cl, mut cr) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    let fed = [ChannelInput {
        left: Some(&impulse),
        right: None,
    }];
    mixer.process(&fed, &mut ml, &mut mr, &mut cl, &mut cr);
    assert_no_alloc(|| mixer.process(&[], &mut ml, &mut mr, &mut cl, &mut cr));
    assert_eq!(hits(&ml), [8]);
}

/// The master frame where a click on a sampler pad first sounds, with `frames` of channel latency.
fn pad_onset(frames: usize) -> usize {
    let (mut mixer, control) = mixer();
    let (audio, sampler): (SamplerAudio, SamplerControl) = SamplerAudio::new();
    mixer.attach_sampler(audio);
    mixer.prepare(SR, BLOCK);
    let mut click = vec![0.0; 2_048];
    click[..2].fill(1.0);
    let sample = Sample::from_interleaved("click", SR, click).expect("a sample");
    sampler.assign(0, Arc::new(sample)).expect("assigned");
    assert!(control.set_channel_insert(1, 1, Some(Latent::new(&latency(frames)))));
    render(&mut mixer, [false; 2]);
    sampler.trigger(0, 1.0);
    let heard = hits(&render(&mut mixer, [false; 2]).master);
    *heard.first().expect("the pad sounds")
}

#[test]
fn sampler_voices_are_delayed_with_the_decks() {
    assert_eq!(pad_onset(400), pad_onset(0) + 400);
}
