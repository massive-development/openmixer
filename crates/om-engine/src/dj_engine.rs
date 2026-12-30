//! The whole signal path: decks feed the mixer, which drives master (outputs 0/1) and headphone cue
//! (outputs 2/3).
//!
//! [`DjEngine::new`] returns two halves. [`DjEngine`] is the control side: deck handles, sync, FX,
//! the mixer control and the timer step, shareable across control threads. [`DjEngineAudio`] is the
//! audio side: it implements [`AudioCallback`] and moves to the device. Output channels: 0/1 master,
//! 2/3 headphone cue; a 2-channel device gets master only and a 1-channel device gets master left.
//!
//! Threads: control methods from any non-audio thread; `prepare`/`process` on the audio side only.

use crate::callback::AudioCallback;
use crate::deck::{Deck, DeckAudio, StemWindow, DEFAULT_RING_FRAMES, NUM_CUES};
use crate::deck_control::{DeckBank, DeckControl};
use crate::dvs::{DvsLink, DvsThruAudio, DvsThruTap};
use crate::fx_routing::FxRouting;
use crate::grid::{BeatGrid, PhraseGrid};
use crate::loudness::{Loudness, LoudnessControl, LoudnessTap};
use crate::mixer::{ChannelInput, Mixer, MixerControl, MAX_CHANNELS};
use crate::recorder::{Recorder, RecorderControl, RecorderTap};
use crate::sampler::{Sample, SampleRegistry, SamplerAudio, SamplerControl, SamplerError};
use crate::stem_control::{snapshot_stems, EngineCommands, StemBank, StemSetRegistry};
use crate::stem_gate::{QueuedStem, StemGate};
use crate::sync::{Sync, SyncDeckState};
use crate::timecode::{DeckTime, TimecodeLink, TimecodeTap};
use crate::video::VideoLink;
use om_broadcast::{BroadcastControl, BroadcastState, BroadcastTap, Broadcaster};
use om_connector::{AudioFeed, ConnectorTap};
use om_core::param_id::Namespace;
use om_core::state_id::MixerState;
use om_core::sync::LockExt;
use om_core::{
    AutomixSnapshot, BroadcastSnapshot, ChannelSnapshot, CommandSink, DeckSnapshot, EngineSnapshot,
    MixerSnapshot, ParameterRouter, SampleId, StateId, StemSetRef, StemSnapshot, XfaderAssign,
};
use om_lighting::{LightingFeed, LightingTap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

// The id grammar (om-core) and the engine must agree on every limit. A mismatch fails the build, so
// the parser never accepts an index the engine cannot hold. The engine has one deck per mixer
// channel, so the deck limit is the channel limit.
const _: () = assert!(om_core::param_id::MAX_CHANNELS as usize == MAX_CHANNELS);
const _: () = assert!(om_core::param_id::MAX_DECKS as usize == MAX_CHANNELS);
const _: () = assert!(om_core::param_id::HOTCUES_PER_DECK as usize == NUM_CUES);

/// Control side of the engine. See the module docs.
pub struct DjEngine {
    decks: Vec<Arc<Deck>>,
    controls: Vec<Arc<DeckControl>>,
    sync: Arc<Sync>,
    mixer: Arc<MixerControl>,
    fx: Arc<FxRouting>,
    stem_sets: Arc<StemSetRegistry>,
    stem_gate: Arc<StemGate>,
    sampler: Arc<SamplerControl>,
    samples: Arc<SampleRegistry>,
    recorder: Arc<RecorderControl>,
    loudness: Arc<LoudnessControl>,
    broadcast: Arc<BroadcastControl>,
    /// The reading end of the connector tap, for the app's local connector service.
    connector_audio: AudioFeed,
    /// The reading end of the lighting tap, for the app's lighting service.
    lighting_audio: LightingFeed,
    /// Timecode switches and the published lead clock, for the app's timecode service.
    timecode: Arc<TimecodeLink>,
    /// The heard deck's clock for the beat output, without timecode's offsets or fixed deck.
    beat_clock: Arc<TimecodeLink>,
    /// A second lighting tap, for the DMX output, so each reader has its own ring.
    dmx_audio: LightingFeed,
    /// DVS status and the thru switch.
    dvs: Arc<DvsLink>,
    /// The one thru producer, until the DVS service takes it.
    dvs_tap: Mutex<Option<DvsThruTap>>,
    /// Video status, written by the app's video service.
    video: Arc<VideoLink>,
    /// Control-timer ticks so far; stamps [`EngineSnapshot::ticks`].
    ticks: AtomicU64,
    /// Snapshots built so far; stamps [`EngineSnapshot::built`].
    builds: AtomicU64,
    /// The uncompensated latency last seen, so it is logged once.
    reported_excess: AtomicUsize,
}

/// Audio side of the engine. Implements [`AudioCallback`].
pub struct DjEngineAudio {
    decks: Vec<DeckAudio>,
    mixer: Mixer,
    deck_buffers: Vec<StereoBuffer>,
    master: StereoBuffer,
    cue: StereoBuffer,
    /// Taps the final master output (after gain and inserts) for mix recording.
    recorder: RecorderTap,
    /// Taps the same final master output for EBU R128 metering (idle until enabled).
    loudness: LoudnessTap,
    /// Taps the same final master output for the live broadcast (idle until started).
    broadcast: BroadcastTap,
    /// Taps it again for local connector clients (idle until one listens).
    connector: ConnectorTap,
    /// Taps it for WLED lighting (off until enabled).
    lighting: LightingTap,
    /// Lead-deck clock and LTC (off until enabled).
    timecode: TimecodeTap,
    beat_clock: TimecodeTap,
    /// Taps it for DMX lighting (off until enabled).
    dmx: LightingTap,
    /// Mixes the DVS input into master while thru is on.
    dvs: DvsThruAudio,
    max_block: usize,
}

struct StereoBuffer {
    left: Vec<f32>,
    right: Vec<f32>,
}

impl StereoBuffer {
    fn new() -> Self {
        Self {
            left: Vec::new(),
            right: Vec::new(),
        }
    }

    fn resize(&mut self, n: usize) {
        self.left.clear();
        self.left.resize(n, 0.0);
        self.right.clear();
        self.right.resize(n, 0.0);
    }
}

impl DjEngine {
    /// One deck per mixer channel. `num_decks` is clamped to the mixer's channel range. Control
    /// thread.
    pub fn new(num_decks: usize) -> (Self, DjEngineAudio) {
        let (mut mixer, mixer_control) = Mixer::new(num_decks);
        let (sampler_audio, sampler_control) = SamplerAudio::new();
        mixer.attach_sampler(sampler_audio);
        let count = mixer.num_channels();
        let sync = Arc::new(Sync::new(count));
        let mut decks = Vec::with_capacity(count);
        let mut deck_audio = Vec::with_capacity(count);
        let mut controls = Vec::with_capacity(count);
        for index in 0..count {
            let (deck, audio) = Deck::new(DEFAULT_RING_FRAMES);
            let deck = Arc::new(deck);
            controls.push(Arc::new(DeckControl::new(
                Arc::clone(&deck),
                Arc::clone(&sync),
                index,
            )));
            decks.push(deck);
            deck_audio.push(audio);
        }
        let fx = Arc::new(FxRouting::with_decks(&mixer_control, &decks));
        let (recorder_tap, recorder) = Recorder::create();
        let (loudness_tap, loudness) = Loudness::create();
        let (broadcast_tap, broadcast) = Broadcaster::create();
        let (connector_tap, connector_audio) = ConnectorTap::channel();
        let (lighting_tap, lighting_audio) = LightingTap::channel();
        let timecode = Arc::new(TimecodeLink::default());
        let beat_clock = Arc::new(TimecodeLink::default());
        let (dmx_tap, dmx_audio) = LightingTap::channel();
        let (dvs_tap, dvs_audio, dvs) = crate::dvs::create();
        let engine = Self {
            stem_gate: Arc::new(StemGate::new(&decks)),
            decks,
            controls,
            sync,
            mixer: Arc::new(mixer_control),
            fx,
            stem_sets: Arc::new(StemSetRegistry::default()),
            sampler: Arc::new(sampler_control),
            samples: Arc::new(SampleRegistry::default()),
            recorder: Arc::new(recorder),
            loudness: Arc::new(loudness),
            broadcast: Arc::new(broadcast),
            connector_audio,
            lighting_audio,
            timecode: Arc::clone(&timecode),
            beat_clock: Arc::clone(&beat_clock),
            dmx_audio,
            dvs,
            dvs_tap: Mutex::new(Some(dvs_tap)),
            video: Arc::default(),
            ticks: AtomicU64::new(0),
            builds: AtomicU64::new(0),
            reported_excess: AtomicUsize::new(0),
        };
        let audio = DjEngineAudio {
            decks: deck_audio,
            mixer,
            deck_buffers: (0..count).map(|_| StereoBuffer::new()).collect(),
            master: StereoBuffer::new(),
            cue: StereoBuffer::new(),
            recorder: recorder_tap,
            loudness: loudness_tap,
            broadcast: broadcast_tap,
            connector: connector_tap,
            lighting: lighting_tap,
            timecode: TimecodeTap::new(Arc::clone(&timecode)),
            beat_clock: TimecodeTap::new(Arc::clone(&beat_clock)),
            dmx: dmx_tap,
            dvs: dvs_audio,
            max_block: 0,
        };
        (engine, audio)
    }

    pub fn num_decks(&self) -> usize {
        self.decks.len()
    }

    pub fn deck(&self, index: usize) -> &Deck {
        &self.decks[index]
    }

    pub fn mixer(&self) -> &MixerControl {
        &self.mixer
    }

    /// Shared handle to the mixer's control side, for holders that outlive a borrow (plugin
    /// stages that must be detached later).
    pub fn mixer_handle(&self) -> Arc<MixerControl> {
        Arc::clone(&self.mixer)
    }

    pub fn fx(&self) -> &FxRouting {
        &self.fx
    }

    pub fn sync(&self) -> &Sync {
        &self.sync
    }

    pub fn deck_control(&self, index: usize) -> &DeckControl {
        &self.controls[index]
    }

    /// Beat grid for a deck (`None` removes it); the analysis pipeline plugs in here.
    pub fn set_grid(&self, deck: usize, grid: Option<Arc<dyn BeatGrid>>) {
        self.controls[deck].set_grid(grid);
    }

    /// Phrase positions of a deck for phrase lock (`None` when unknown). Call it after
    /// [`Self::set_grid`], which drops the old ones.
    pub fn set_phrase(&self, deck: usize, phrase: Option<PhraseGrid>) {
        self.sync.set_phrase(deck, phrase);
    }

    /// Registers a stem directory and returns the handle `Command::LoadStems` carries. Control
    /// thread.
    pub fn register_stem_set(&self, dir: &Path) -> StemSetRef {
        self.stem_sets.register(dir)
    }

    /// Registers a live separation of the track at `path` into `window` and returns the handle
    /// `Command::LoadStems` carries; loading it calls [`Deck::load_live_stems`]. Control thread.
    pub fn register_live_stem_set(&self, path: &Path, window: Arc<StemWindow>) -> StemSetRef {
        self.stem_sets.register_live(path, window)
    }

    /// The mix recorder's control side.
    pub fn recorder(&self) -> &RecorderControl {
        &self.recorder
    }

    /// The master bus's EBU R128 loudness meter: call `enable()` to start it, `reading()` to read
    /// momentary, short-term, integrated, LRA and true peak.
    pub fn loudness(&self) -> &LoudnessControl {
        &self.loudness
    }

    /// Shared handle to the recorder, for the app's `record.*` target.
    pub fn recorder_handle(&self) -> Arc<RecorderControl> {
        Arc::clone(&self.recorder)
    }

    /// DVS status and the thru switch, shared with the DVS service.
    pub fn dvs_link(&self) -> Arc<DvsLink> {
        Arc::clone(&self.dvs)
    }

    /// Video status, shared with the video service.
    pub fn video_link(&self) -> Arc<VideoLink> {
        Arc::clone(&self.video)
    }

    /// The single thru producer; `None` once taken.
    pub fn take_dvs_thru_tap(&self) -> Option<DvsThruTap> {
        self.dvs_tap.lock_unpoisoned().take()
    }

    /// The live broadcaster's control side.
    pub fn broadcast(&self) -> &BroadcastControl {
        &self.broadcast
    }

    /// Shared handle to the broadcaster, for the app's `broadcast.*` target.
    pub fn broadcast_handle(&self) -> Arc<BroadcastControl> {
        Arc::clone(&self.broadcast)
    }

    /// The master output for the local connector; only one server at a time may read it.
    pub fn connector_audio(&self) -> AudioFeed {
        self.connector_audio.clone()
    }

    /// MTC/LTC timecode; inactive until the app turns an output on.
    pub fn timecode(&self) -> Arc<TimecodeLink> {
        Arc::clone(&self.timecode)
    }

    /// The heard deck's media clock for beat outputs (Ableton Link); inactive until one is on.
    pub fn beat_clock(&self) -> Arc<TimecodeLink> {
        Arc::clone(&self.beat_clock)
    }

    /// The master output for WLED lighting; off until the reader enables it.
    pub fn lighting_audio(&self) -> LightingFeed {
        self.lighting_audio.clone()
    }

    /// The master output for DMX lighting; off until the reader enables it.
    pub fn dmx_audio(&self) -> LightingFeed {
        self.dmx_audio.clone()
    }

    /// The sampler's control side.
    pub fn sampler(&self) -> &SamplerControl {
        &self.sampler
    }

    /// Registers a decoded sample and returns the handle `Command::SamplerAssign` carries. Control
    /// thread.
    pub fn register_sample(&self, sample: Arc<Sample>) -> SampleId {
        self.samples.register(sample)
    }

    /// Drops a sample handle once its `Command::SamplerAssign` has been sent. A pad that holds the
    /// sample keeps it. Control thread.
    pub fn forget_sample(&self, id: SampleId) {
        self.samples.forget(id);
    }

    /// Decodes `path` at the engine's sample rate (off the audio thread; call from a worker) and
    /// registers it. The rate is the one the audio side was last prepared with.
    pub fn load_sample(&self, path: &Path) -> Result<SampleId, SamplerError> {
        let sample = Sample::load(path, self.sampler.engine_rate())?;
        Ok(self.samples.register(Arc::new(sample)))
    }

    /// A command sink that carries out `Command::LoadStems` against this engine's decks. Other
    /// commands go to `fallback` (for example the [`ParameterRouter`]) or are rejected.
    pub fn command_sink(&self, fallback: Option<Arc<dyn CommandSink>>) -> Arc<dyn CommandSink> {
        Arc::new(EngineCommands::new(
            self.decks.clone(),
            Arc::clone(&self.stem_sets),
            Arc::clone(&self.sampler),
            Arc::clone(&self.samples),
            fallback,
        ))
    }

    /// Registers the control surface with `router`: the `deck`, `mixer`, `fx`, `sync` and `stem`
    /// namespaces.
    pub fn register(&self, router: &ParameterRouter) {
        router.register_typed(
            Namespace::Deck,
            Arc::new(DeckBank::new(self.controls.clone())),
        );
        router.register_typed(Namespace::Mixer, self.mixer.clone());
        router.register_typed(Namespace::Fx, self.fx.clone());
        router.register_typed(Namespace::Sync, self.sync.clone());
        router.register_typed(
            Namespace::Stem,
            Arc::new(StemBank::new(Arc::clone(&self.stem_gate))),
        );
        router.register_typed(Namespace::Sampler, self.sampler.clone());
    }

    /// Control-timer step (about 20-50 Hz, control thread): sync rates and phase, FX tempo, slip
    /// ghosts.
    pub fn update_control(&self, elapsed_seconds: f64) {
        let decks: Vec<Option<&Deck>> = self.decks.iter().map(|d| Some(d.as_ref())).collect();
        self.sync.advance(elapsed_seconds);
        self.sync.apply(&decks);
        self.fx.follow_decks(&decks, &self.sync);
        for control in &self.controls {
            control.tick(elapsed_seconds);
        }
        self.stem_gate.service();
        // Free samples the audio thread has handed back (finished voices, replaced pad samples).
        self.sampler.reclaim();
        // Stages swapped out of the inserts go the same way, so an unloaded plugin ends.
        self.mixer.reclaim_inserts();
        self.report_excess_latency();
        self.ticks.fetch_add(1, Relaxed);
    }

    /// Logs once each time plugin latency passes the compensation bound.
    fn report_excess_latency(&self) {
        let excess = self.mixer.uncompensated_frames();
        let was = self.reported_excess.swap(excess, Relaxed);
        if excess > 0 && was == 0 {
            tracing::warn!(
                frames = excess,
                "plugin latency exceeds the compensation bound; a channel or master plays late"
            );
        }
    }

    /// One deck's state, copied out without allocating. `None` when the engine has no deck `index`.
    /// Control thread only.
    ///
    /// Takes no audio lock: deck values are atomics, loop bounds a seqlock read, and the sync and
    /// slip state are control-side mutexes that only control threads take.
    pub fn deck_snapshot(&self, index: usize) -> Option<DeckSnapshot> {
        let deck = self.decks.get(index)?;
        let control = self.controls.get(index)?;
        let states = self.sync_states();
        Some(self.read_deck(index, deck, control, &states))
    }

    /// The control loop's view of every deck, for sync, without allocating.
    fn sync_states(&self) -> [SyncDeckState; MAX_CHANNELS] {
        let mut states = [SyncDeckState::default(); MAX_CHANNELS];
        for (state, deck) in states.iter_mut().zip(&self.decks) {
            *state = SyncDeckState {
                position: deck.position_frames(),
                rate: deck.effective_rate(),
                playing: deck.is_playing() && !deck.is_reverse(),
                looping: deck.is_looping(),
                loop_frames: deck.loop_frames(),
                length_frames: deck.length_frames(),
                reposition_pending: deck.reposition_pending(),
                external_clock: deck.is_externally_clocked(),
            };
        }
        states
    }

    fn read_deck(
        &self,
        index: usize,
        deck: &Deck,
        control: &DeckControl,
        states: &[SyncDeckState],
    ) -> DeckSnapshot {
        let bounds = deck.loop_state();
        DeckSnapshot {
            loaded: deck.is_loaded(),
            playing: deck.is_playing(),
            keylock: deck.is_keylock(),
            reverse: deck.is_reverse(),
            looping: deck.is_looping(),
            slip: control.is_slipping(),
            quantize: control.is_quantize(),
            sync: self.sync.is_enabled(index),
            sync_master: self.sync.leader() == Some(index),
            sync_state: self.sync.sync_state(states, index),
            rate: deck.rate(),
            effective_rate: deck.effective_rate(),
            position_frames: deck.position_frames(),
            length_frames: deck.length_frames(),
            file_sample_rate: deck.file_sample_rate(),
            loop_start: bounds.start,
            loop_end: bounds.end,
            hotcues: std::array::from_fn(|cue| deck.hotcue(cue)),
            main_cue: deck.main_cue(),
            stems_live: deck.live_stems().state,
            fault: deck.fault(),
        }
    }

    /// The four stems of one deck as plain values, without a whole-engine snapshot. Changes still
    /// waiting for live stems read as applied, so pads, lamps and toggles follow the last press.
    /// `None` for an unknown deck. Control thread only.
    pub fn stem_snapshot(&self, index: usize) -> Option<[StemSnapshot; om_dsp::STEM_COUNT]> {
        let deck = self.decks.get(index)?;
        let mut stems = snapshot_stems(&deck.stem_control());
        self.stem_gate.overlay(index, &mut stems);
        Some(stems)
    }

    /// What waits for one stem of a deck whose live stems are separating.
    pub fn queued_stem(&self, deck: usize, stem: usize) -> QueuedStem {
        self.stem_gate.queued(deck, stem)
    }

    /// One state value, read straight from its source: what [`Self::snapshot`] would report for
    /// `id`, without building a snapshot. For single reads at message rate. Control thread only.
    pub fn read_state(&self, id: &StateId) -> Option<f64> {
        match id {
            StateId::Deck { deck, p } => self.deck_snapshot(*deck).map(|d| d.read(p)),
            StateId::Mixer(p) => self.read_mixer(p),
            StateId::Stem { deck, stem, p } => self
                .stem_snapshot(*deck)
                .and_then(|stems| stems.get(*stem).map(|s| s.read(p))),
            StateId::Sampler { pad, p } => {
                self.sampler.snapshot().pads.get(*pad).map(|s| s.read(p))
            }
            StateId::Record(p) => Some(self.recorder.snapshot().read(*p)),
            StateId::Broadcast(p) => Some(broadcast_snapshot(&self.broadcast).read(*p)),
            StateId::Dvs(p) => Some(self.dvs.status().read(*p)),
            StateId::Video(p) => Some(self.video.status().read(*p)),
        }
    }

    fn read_mixer(&self, p: &MixerState) -> Option<f64> {
        let mixer = &self.mixer;
        let value = match p {
            MixerState::Channel { ch, p } => {
                return (*ch < mixer.num_channels()).then(|| self.channel_snapshot(*ch).read(*p))
            }
            MixerState::Crossfader => mixer.crossfader(),
            MixerState::Master => mixer.master_gain(),
            MixerState::MasterLevel => mixer.master_peak_left().max(mixer.master_peak_right()),
        };
        Some(f64::from(value))
    }

    fn channel_snapshot(&self, ch: usize) -> ChannelSnapshot {
        ChannelSnapshot {
            trim: self.mixer.trim(ch),
            fader: self.mixer.fader(ch),
            filter: self.mixer.filter(ch),
            eq: std::array::from_fn(|band| self.mixer.eq(ch, band)),
            pfl: self.mixer.pfl(ch),
            assign: xfader_assign(self.mixer.crossfader_assign(ch)),
            peak_left: self.mixer.channel_peak_left(ch),
            peak_right: self.mixer.channel_peak_right(ch),
        }
    }

    /// How many snapshots this engine has built. A diagnostic hook: tests use it to count the
    /// captures a read path takes.
    pub fn snapshots_built(&self) -> u64 {
        self.builds.load(Relaxed)
    }

    /// The whole engine as plain values, for the UI and MIDI feedback. Control thread only.
    ///
    /// Pull-based: the caller asks, the engine answers from its atomics and control-side getters.
    /// It never blocks the audio thread and takes no mixer or deck audio lock (the same rule as
    /// [`DeckSnapshot`]; the mixer side is atomics only). Approximate: fields are read one by one,
    /// so a snapshot can mix two audio blocks. Automix is left at its default: the app overlays it.
    pub fn snapshot(&self) -> EngineSnapshot {
        let built = self.builds.fetch_add(1, Relaxed) + 1;
        let states = self.sync_states();
        let decks: Vec<DeckSnapshot> = self
            .decks
            .iter()
            .zip(&self.controls)
            .enumerate()
            .map(|(index, (deck, control))| self.read_deck(index, deck, control, &states))
            .collect();
        let mixer = MixerSnapshot {
            channels: (0..self.mixer.num_channels())
                .map(|ch| self.channel_snapshot(ch))
                .collect(),
            crossfader: self.mixer.crossfader(),
            master_gain: self.mixer.master_gain(),
            cue_level: self.mixer.cue_level(),
            cue_mix: self.mixer.cue_mix(),
            master_peak_left: self.mixer.master_peak_left(),
            master_peak_right: self.mixer.master_peak_right(),
        };
        let stems = (0..self.decks.len())
            .filter_map(|index| self.stem_snapshot(index))
            .collect();
        EngineSnapshot {
            ticks: self.ticks.load(Relaxed),
            built,
            decks,
            mixer,
            stems,
            fx: self.fx.snapshot(),
            sampler: self.sampler.snapshot(),
            automix: AutomixSnapshot::default(),
            record: self.recorder.snapshot(),
            broadcast: broadcast_snapshot(&self.broadcast),
            dvs: self.dvs.status(),
            video: self.video.status(),
        }
    }
}

/// The broadcaster's atomics as readers see them; lock-free.
fn broadcast_snapshot(control: &BroadcastControl) -> BroadcastSnapshot {
    let s = control.status();
    BroadcastSnapshot {
        live: s.state == BroadcastState::Streaming,
        connecting: matches!(
            s.state,
            BroadcastState::Connecting | BroadcastState::Reconnecting
        ),
        reconnecting: s.state == BroadcastState::Reconnecting,
        failed: s.has_error,
        no_audio: s.no_audio,
        elapsed_s: s.elapsed_ms as f64 / 1000.0,
        bytes: s.bytes_sent,
        dropped_frames: s.dropped_frames,
        bitrate_kbps: s.bitrate_kbps,
    }
}

impl DjEngineAudio {
    /// Renders `n` frames (at most `max_block`) through every deck, the mixer and the output map.
    fn render_block(&mut self, outputs: &mut [&mut [f32]], offset: usize, n: usize) {
        for (deck, buf) in self.decks.iter_mut().zip(self.deck_buffers.iter_mut()) {
            deck.render_stereo(&mut buf.left[..n], &mut buf.right[..n]);
        }
        let mut inputs = [ChannelInput::default(); MAX_CHANNELS];
        for (slot, buf) in inputs.iter_mut().zip(self.deck_buffers.iter()) {
            *slot = ChannelInput {
                left: Some(&buf.left[..n]),
                right: Some(&buf.right[..n]),
            };
        }
        let count = self.deck_buffers.len();
        self.mixer.process(
            &inputs[..count],
            &mut self.master.left[..n],
            &mut self.master.right[..n],
            &mut self.cue.left[..n],
            &mut self.cue.right[..n],
        );
        self.dvs.mix_into(
            &mut self.master.left[..n],
            &mut self.master.right[..n],
            self.mixer.master_gain(),
            self.mixer.plugin_delay(),
        );
        self.recorder
            .process(&self.master.left[..n], &self.master.right[..n]);
        self.loudness
            .process(&self.master.left[..n], &self.master.right[..n]);
        self.broadcast
            .process(&self.master.left[..n], &self.master.right[..n]);
        self.connector
            .process(&self.master.left[..n], &self.master.right[..n]);
        self.lighting
            .process(&self.master.left[..n], &self.master.right[..n]);
        self.dmx
            .process(&self.master.left[..n], &self.master.right[..n]);

        let mut decks = [(DeckTime::default(), 0.0); MAX_CHANNELS];
        if self.timecode.active() || self.beat_clock.active() {
            for (ch, (slot, deck)) in decks.iter_mut().zip(&self.decks).enumerate() {
                *slot = (deck.timecode_state(), self.mixer.channel_gain(ch));
            }
        }
        // Timecode is read off the deck clocks, which lead the outputs by the plugin delay.
        self.timecode.set_delay(self.mixer.plugin_delay());
        let ltc = self.timecode.process(&decks[..count], n);
        self.beat_clock.set_delay(self.mixer.plugin_delay());
        self.beat_clock.process(&decks[..count], n);

        let channels = outputs.len();
        for (c, out) in outputs.iter_mut().enumerate() {
            let source: Option<&[f32]> = match c {
                0 => Some(&self.master.left[..n]),
                1 if channels >= 2 => Some(&self.master.right[..n]),
                2 if channels >= 4 => Some(&self.cue.left[..n]),
                3 if channels >= 4 => Some(&self.cue.right[..n]),
                4 => Some(ltc),
                _ => None,
            };
            let dst = &mut out[offset..offset + n];
            match source {
                Some(src) => dst.copy_from_slice(src),
                None => dst.fill(0.0),
            }
        }
    }
}

impl DjEngineAudio {
    /// Chooses the varispeed interpolation for every deck (default: sinc, 128 taps). An
    /// engine-level setting with no UI. Allocates; call before the audio thread runs.
    pub fn set_varispeed_quality(&mut self, quality: crate::deck::VarispeedQuality) {
        for deck in &mut self.decks {
            deck.set_varispeed_quality(quality);
        }
    }
}

impl AudioCallback for DjEngineAudio {
    fn prepare(&mut self, sample_rate: f64, max_block_size: usize) {
        self.max_block = max_block_size.max(1);
        for deck in &mut self.decks {
            deck.prepare(sample_rate, self.max_block);
        }
        self.mixer.prepare(sample_rate, self.max_block);
        self.recorder.prepare(sample_rate);
        self.loudness.prepare(sample_rate);
        self.broadcast.prepare(sample_rate);
        self.connector.prepare(sample_rate);
        self.lighting.prepare(sample_rate);
        self.timecode.prepare(sample_rate, max_block_size);
        self.beat_clock.prepare(sample_rate, max_block_size);
        self.dmx.prepare(sample_rate);
        self.dvs.prepare(sample_rate, self.max_block);
        for buf in &mut self.deck_buffers {
            buf.resize(self.max_block);
        }
        self.master.resize(self.max_block);
        self.cue.resize(self.max_block);
    }

    fn process(&mut self, _inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        let total = outputs.first().map_or(0, |out| out.len());
        if self.max_block == 0 {
            // prepare() not called yet: silence rather than render at an unknown block size.
            for out in outputs.iter_mut() {
                out.fill(0.0);
            }
            return;
        }
        let mut done = 0;
        while done < total {
            let n = (total - done).min(self.max_block);
            self.render_block(outputs, done, n);
            done += n;
        }
    }
}

#[cfg(test)]
mod tests;

/// The engine's crossfader assignment as the snapshot's value type.
fn xfader_assign(assign: om_dsp::CrossfaderAssign) -> XfaderAssign {
    match assign {
        om_dsp::CrossfaderAssign::Thru => XfaderAssign::Thru,
        om_dsp::CrossfaderAssign::Left => XfaderAssign::Left,
        om_dsp::CrossfaderAssign::Right => XfaderAssign::Right,
    }
}
