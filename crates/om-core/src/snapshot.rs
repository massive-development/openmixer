//! Engine state as plain values, read by id. The engine builds a snapshot on the control thread
//! (`DjEngine::snapshot`) from its atomics and control-side getters; readers (the UI, MIDI feedback)
//! then work on the copy, so they never hold an engine lock.
//!
//! Approximate by design: fields are read one at a time, not as one frame, so a snapshot can mix
//! values from two audio blocks (a playhead and a loop bound, say). Peaks are decaying meter values.
//! Nothing here is an audio-thread value; the snapshot is for display and feedback only.
//!
//! Automix state is not engine state: the engine leaves [`AutomixSnapshot`] at its default and the
//! app overlays the controller's own snapshot (`om-automix`) before readers see it.

use crate::param_id::{StemParam, HOTCUES_PER_DECK, SAMPLER_PADS, STEMS_PER_DECK};
use crate::state_id::{
    BroadcastState, ChannelState, DeckState, DvsState, MixerState, PadState, RecordState, StateId,
    VideoState,
};

/// One consistent-enough copy of the engine. See the module docs.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineSnapshot {
    /// Control-timer ticks (`DjEngine::update_control` calls) so far when the snapshot was taken.
    /// It advances on the control timer, not on each engine change, so it measures elapsed control
    /// time. It does not say whether any value moved; compare values for that.
    pub ticks: u64,
    /// Snapshots the engine has built, this one included: 1 for the first. Strictly increasing per
    /// engine, so two snapshots from one engine with different `built` values are separate captures.
    pub built: u64,
    pub decks: Vec<DeckSnapshot>,
    pub mixer: MixerSnapshot,
    pub stems: Vec<[StemSnapshot; STEMS_PER_DECK as usize]>,
    /// FX racks: units of each channel's rack, in rack order. Built on the control thread.
    pub fx: FxSnapshot,
    pub sampler: SamplerSnapshot,
    pub automix: AutomixSnapshot,
    pub record: RecordSnapshot,
    pub broadcast: BroadcastSnapshot,
    pub dvs: DvsSnapshot,
    pub video: VideoSnapshot,
}

impl EngineSnapshot {
    /// The value of one state id, or `None` when the id names nothing in this engine (an index out
    /// of range, or a channel the mixer does not have). Feeds [`crate::StateReader`].
    pub fn read(&self, id: &StateId) -> Option<f64> {
        match id {
            StateId::Deck { deck, p } => self.decks.get(*deck).map(|d| d.read(p)),
            StateId::Mixer(p) => self.mixer.read(p),
            StateId::Stem { deck, stem, p } => self
                .stems
                .get(*deck)
                .and_then(|d| d.get(*stem))
                .map(|s| s.read(p)),
            StateId::Sampler { pad, p } => self.sampler.pads.get(*pad).map(|s| s.read(p)),
            StateId::Record(p) => Some(self.record.read(*p)),
            StateId::Broadcast(p) => Some(self.broadcast.read(*p)),
            StateId::Dvs(p) => Some(self.dvs.read(*p)),
            StateId::Video(p) => Some(self.video.read(*p)),
        }
    }
}

/// One deck. Plain copies: no allocation, so the UI can take one per frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DeckSnapshot {
    pub loaded: bool,
    pub playing: bool,
    pub keylock: bool,
    /// Playing backwards.
    pub reverse: bool,
    /// A loop is set and enabled.
    pub looping: bool,
    pub slip: bool,
    pub quantize: bool,
    /// The deck follows the sync leader.
    pub sync: bool,
    pub sync_master: bool,
    /// Where this deck stands in sync, from off to phase locked.
    pub sync_state: SyncState,
    /// The user's tempo fader rate (1.0 = the track's own tempo). Sync never writes this.
    pub rate: f64,
    /// What the deck actually plays at: the fader rate times any temporary sync correction.
    pub effective_rate: f64,
    pub position_frames: i64,
    pub length_frames: i64,
    pub file_sample_rate: f64,
    /// Loop bounds in source frames; both zero when no loop is set.
    pub loop_start: i64,
    pub loop_end: i64,
    pub hotcues: [Option<i64>; HOTCUES_PER_DECK as usize],
    /// The deck's main cue point in source frames, or `None` when unset.
    pub main_cue: Option<i64>,
    /// Live stem separation on this deck. `Off` while the deck plays a plain file or file stems.
    pub stems_live: LiveStemState,
    /// Why the deck cannot go on with its track, until another one is loaded.
    pub fault: Option<DeckFault>,
}

/// Why a deck cannot go on playing its track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeckFault {
    /// The deck's decoder crashed. The deck is silent.
    Decoder,
    /// The file could not be read further, so playback stops where the good audio ends.
    Read,
}

/// A deck's sync status, from idle to following the leader's phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SyncState {
    /// Sync is off, or this deck has nothing to sync.
    #[default]
    Off,
    /// Sync is on but waiting for a leader, a grid or a playing follower.
    Armed,
    /// Following the leader's tempo, not yet phase locked (or tempo-only).
    TempoMatched,
    /// Following the leader's tempo and within the phase tolerance.
    Locked,
}

impl SyncState {
    /// Every state, in code order.
    pub const ALL: [Self; 4] = [Self::Off, Self::Armed, Self::TempoMatched, Self::Locked];

    /// The stable code `deck.<d>.sync.state` and snapshot packets carry.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// The state for a code; `None` outside 0..=3.
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }
}

/// Where a deck's live stem separation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LiveStemState {
    /// No live separation: a plain file or prepared stem files.
    #[default]
    Off,
    /// Live stems are attached but the decoder is producing the fallback (a quarter of the mix
    /// per stem) until separated audio is ready.
    Pending,
    /// The decoder is producing separated stems.
    Ready,
    /// Live stems were wanted but cannot run. The engine never reports this itself; the app
    /// overlays it when it knows why.
    Unavailable,
}

impl DeckSnapshot {
    /// The loop bounds are set (end after start), as `Loop::valid` in om-engine.
    pub fn loop_valid(&self) -> bool {
        self.loop_end > self.loop_start
    }

    /// Value of one deck state. Flags read as 1.0 or 0.0; `position` is 0 to 1 (0 when the track
    /// length is unknown). A hotcue index past the bank reads as unset.
    pub fn read(&self, p: &DeckState) -> f64 {
        match p {
            DeckState::Playing => flag(self.playing),
            DeckState::Loaded => flag(self.loaded),
            DeckState::Keylock => flag(self.keylock),
            DeckState::Reverse => flag(self.reverse),
            DeckState::Looping => flag(self.looping),
            DeckState::Cue => flag(self.loaded && !self.playing),
            DeckState::Sync => flag(self.sync),
            DeckState::SyncMaster => flag(self.sync_master),
            DeckState::SyncState => f64::from(self.sync_state.code()),
            DeckState::Slip => flag(self.slip),
            DeckState::Quantize => flag(self.quantize),
            DeckState::Rate => self.rate,
            DeckState::Position => {
                if self.length_frames > 0 {
                    self.position_frames as f64 / self.length_frames as f64
                } else {
                    0.0
                }
            }
            DeckState::Hotcue(index) => flag(self.hotcues.get(*index).copied().flatten().is_some()),
        }
    }
}

/// The mixer: channel strips in order, then the crossfader, master and cue.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MixerSnapshot {
    pub channels: Vec<ChannelSnapshot>,
    pub crossfader: f32,
    pub master_gain: f32,
    pub cue_level: f32,
    pub cue_mix: f32,
    pub master_peak_left: f32,
    pub master_peak_right: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ChannelSnapshot {
    pub trim: f32,
    pub fader: f32,
    pub filter: f32,
    /// Low, mid, high, in engine order.
    pub eq: [f32; 3],
    pub pfl: bool,
    /// Where the channel sits on the crossfader.
    pub assign: XfaderAssign,
    pub peak_left: f32,
    pub peak_right: f32,
}

/// A channel's crossfader assignment: bypassed (`Thru`), or routed to one side. The index
/// (`Thru` 0, `Left` 1, `Right` 2) is the value `mixer.ch<N>.xfader` takes as a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XfaderAssign {
    #[default]
    Thru,
    Left,
    Right,
}

impl XfaderAssign {
    /// The side channel `channel` starts on: A and C left, B and D right, so the crossfader fades
    /// between the decks at once.
    pub fn start(channel: usize) -> Self {
        if channel.is_multiple_of(2) {
            Self::Left
        } else {
            Self::Right
        }
    }

    /// The control value of this assignment: `Thru` 0, `Left` 1, `Right` 2.
    pub fn index(self) -> u8 {
        match self {
            Self::Thru => 0,
            Self::Left => 1,
            Self::Right => 2,
        }
    }
}

impl ChannelSnapshot {
    /// Value of one channel strip state.
    pub fn read(&self, p: ChannelState) -> f64 {
        match p {
            ChannelState::Pfl => flag(self.pfl),
            ChannelState::Fader => f64::from(self.fader),
            ChannelState::Trim => f64::from(self.trim),
            ChannelState::Filter => f64::from(self.filter),
            ChannelState::Level => f64::from(self.peak_left.max(self.peak_right)),
            ChannelState::Xfader => f64::from(self.assign.index()),
        }
    }
}

impl MixerSnapshot {
    /// Value of one mixer state; `None` for a channel the mixer does not have.
    pub fn read(&self, p: &MixerState) -> Option<f64> {
        match p {
            MixerState::Channel { ch, p } => self.channels.get(*ch).map(|channel| channel.read(*p)),
            MixerState::Crossfader => Some(f64::from(self.crossfader)),
            MixerState::Master => Some(f64::from(self.master_gain)),
            MixerState::MasterLevel => {
                Some(f64::from(self.master_peak_left.max(self.master_peak_right)))
            }
        }
    }
}

/// The channel FX racks as plain values: `channels[ch][unit]`. A channel the engine lacks, or a
/// unit past the rack, reads as absent. The master rack is not carried.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FxSnapshot {
    pub channels: Vec<Vec<FxUnitSnapshot>>,
}

impl FxSnapshot {
    /// One unit of one channel's rack.
    pub fn unit(&self, ch: usize, unit: usize) -> Option<&FxUnitSnapshot> {
        self.channels.get(ch).and_then(|units| units.get(unit))
    }
}

/// One FX unit: the effect it runs (`"echo"`, `"reverb"`, ...), its switch and its mix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FxUnitSnapshot {
    pub effect: &'static str,
    pub enabled: bool,
    /// Target mix, 0 to 1.
    pub mix: f32,
}

/// State of one stem of a deck.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StemSnapshot {
    /// The deck plays from stems (`Deck::load_stems`); otherwise the other fields are idle values.
    pub available: bool,
    pub muted: bool,
    /// Linear gain, 0 to 1.5.
    pub gain: f32,
    /// Sweep filter, -1 low-pass to +1 high-pass, 0 off.
    pub filter: f32,
}

impl Default for StemSnapshot {
    fn default() -> Self {
        Self {
            available: false,
            muted: false,
            gain: 1.0,
            filter: 0.0,
        }
    }
}

impl StemSnapshot {
    /// Value of one stem state, in the units its control id takes: gain, mute as 1.0 or 0.0, filter.
    pub fn read(&self, p: &StemParam) -> f64 {
        match p {
            StemParam::Volume => f64::from(self.gain),
            StemParam::Mute => flag(self.muted),
            StemParam::Filter => f64::from(self.filter),
        }
    }
}

/// How a sampler pad treats its sample once triggered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PadMode {
    /// Plays to the end; release is ignored.
    #[default]
    OneShot,
    /// Plays while held; release fades it out.
    Gate,
    /// Latches: a press starts the loop and the next press stops it. Release is ignored; stop-all
    /// and clear also end it.
    Loop,
}

impl PadMode {
    /// Stable numeric form (0, 1, 2) used by atomics and `sampler.pad<N>.mode` reads.
    pub fn as_u8(self) -> u8 {
        match self {
            Self::OneShot => 0,
            Self::Gate => 1,
            Self::Loop => 2,
        }
    }

    /// Inverse of [`PadMode::as_u8`]; unknown values fall back to one-shot.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Gate,
            2 => Self::Loop,
            _ => Self::OneShot,
        }
    }
}

/// One sampler pad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PadSnapshot {
    /// A sample is assigned.
    pub loaded: bool,
    /// At least one voice of the pad is sounding.
    pub playing: bool,
    /// Linear gain, 0 to 1.5.
    pub gain: f32,
    /// Varispeed in semitones, -24 to 24.
    pub pitch: f32,
    pub mode: PadMode,
    /// Hash of the assigned sample's name (0 when empty); lets a UI notice a changed sample.
    pub name_hash: u64,
}

impl Default for PadSnapshot {
    fn default() -> Self {
        Self {
            loaded: false,
            playing: false,
            gain: 1.0,
            pitch: 0.0,
            mode: PadMode::OneShot,
            name_hash: 0,
        }
    }
}

impl PadSnapshot {
    /// Value of one pad state: flags as 1.0 or 0.0, gain, semitones, mode as 0/1/2.
    pub fn read(&self, p: &PadState) -> f64 {
        match p {
            PadState::Loaded => flag(self.loaded),
            PadState::Playing => flag(self.playing),
            PadState::Volume => f64::from(self.gain),
            PadState::Pitch => f64::from(self.pitch),
            PadState::Mode => f64::from(self.mode.as_u8()),
        }
    }
}

/// The sampler: eight pads plus counters. Filled from atomics, no audio lock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SamplerSnapshot {
    pub pads: [PadSnapshot; SAMPLER_PADS as usize],
    /// Sounding voices over all pads.
    pub voices_active: u32,
    /// Commands the sampler dropped because its ring was full.
    pub dropped_cmds: u64,
}

impl Default for SamplerSnapshot {
    fn default() -> Self {
        Self {
            pads: [PadSnapshot::default(); SAMPLER_PADS as usize],
            voices_active: 0,
            dropped_cmds: 0,
        }
    }
}

/// Where the automix controller is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AutomixState {
    /// Nothing planned.
    #[default]
    Idle,
    /// The next track is being loaded on the idle deck.
    Loading,
    /// The next track is loaded and cued; a plan waits for its start beat.
    Armed,
    /// The plan is running.
    Transitioning,
    /// The plan ended; end-of-transition moves are being applied.
    Cleanup,
}

/// How a transition mixes the outgoing deck into the incoming one. `Auto` lets the planner pick.
/// The numeric form is the value of the `automix.style` id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AutomixStyle {
    #[default]
    Auto,
    Crossfade,
    BassSwap,
    EchoOut,
    Cut,
    /// Drums-only bridge on the outgoing deck (stems).
    StemBridge,
}

impl AutomixStyle {
    pub const ALL: [AutomixStyle; 6] = [
        Self::Auto,
        Self::Crossfade,
        Self::BassSwap,
        Self::EchoOut,
        Self::Cut,
        Self::StemBridge,
    ];

    /// Stable numeric form (the `automix.style` value).
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Crossfade => 1,
            Self::BassSwap => 2,
            Self::EchoOut => 3,
            Self::Cut => 4,
            Self::StemBridge => 5,
        }
    }

    /// Inverse of [`AutomixStyle::as_u8`]; unknown values fall back to `Auto`.
    pub fn from_u8(v: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|s| s.as_u8() == v)
            .unwrap_or_default()
    }

    /// The style for an `automix.style` value: rounded, out-of-range reads as `Auto`.
    pub fn from_value(value: f64) -> Self {
        if value.is_finite() && (0.0..=255.0).contains(&value.round()) {
            Self::from_u8(value.round() as u8)
        } else {
            Self::Auto
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Crossfade => "Crossfade",
            Self::BassSwap => "Bass swap",
            Self::EchoOut => "Echo out",
            Self::Cut => "Cut",
            Self::StemBridge => "Stem bridge",
        }
    }
}

/// The automix controller as readers see it (filled by `om-automix`, not by the engine).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AutomixSnapshot {
    /// `automix.enable`.
    pub enabled: bool,
    pub state: AutomixState,
    /// The style asked for (`Auto` stays `Auto`).
    pub style: AutomixStyle,
    /// The style of the plan in flight or armed, when there is one.
    pub plan_style: Option<AutomixStyle>,
    /// 0 to 1 through the running transition; 0 when none runs.
    pub progress: f64,
    /// Title of the track loaded or loading as the next one; empty when none.
    pub next_track_title: String,
    /// Tempo of that track, when it is analysed.
    pub next_track_bpm: Option<f64>,
    /// Camelot key of that track; empty when unknown.
    pub next_track_key: String,
    /// Beats of the outgoing deck left until its end; `None` when no deck leads.
    pub remaining_beats: Option<f64>,
    /// The last thing that went wrong or why a plan was dropped; empty when nothing did.
    pub last_error: String,
    /// Why the next transition waits, falls back or cannot happen.
    pub gates: Vec<crate::AutomixGate>,
    /// What the queue has lined up and left out.
    pub queue: crate::AutomixQueueReport,
    /// The windows, cue and reasons of the armed or running plan.
    pub plan: Option<crate::AutomixPlanInfo>,
}

/// Mix recording as readers see it (filled by the engine from the recorder's atomics).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RecordSnapshot {
    pub recording: bool,
    /// The writer stopped itself with an error.
    pub failed: bool,
    pub elapsed_s: f64,
    /// Bytes written so far, all parts of the recording.
    pub bytes: u64,
    pub dropped_frames: u64,
    pub peak_left: f32,
    pub peak_right: f32,
    /// Recording with less than 1 GiB of disk space left.
    pub low_disk: bool,
}

impl RecordSnapshot {
    pub fn read(&self, p: RecordState) -> f64 {
        match p {
            RecordState::Recording => flag(self.recording),
            RecordState::Elapsed => self.elapsed_s,
            RecordState::Dropped => self.dropped_frames as f64,
            RecordState::PeakLeft => f64::from(self.peak_left),
            RecordState::PeakRight => f64::from(self.peak_right),
        }
    }
}

/// The digital vinyl system as readers see it (filled by the engine from the atomics the app's DVS
/// service writes; all default while DVS is off).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DvsSnapshot {
    pub enabled: bool,
    /// Speed and position are both valid.
    pub locked: bool,
    /// Needle position in vinyl seconds.
    pub position_s: f64,
    /// Signed speed factor, 1.0 normal.
    pub speed: f64,
    /// Vinyl seconds left.
    pub remaining_s: f64,
}

impl DvsSnapshot {
    pub fn read(&self, p: DvsState) -> f64 {
        match p {
            DvsState::Enabled => flag(self.enabled),
            DvsState::Locked => flag(self.locked),
            DvsState::Position => self.position_s,
            DvsState::Speed => self.speed,
            DvsState::Remaining => self.remaining_s,
        }
    }
}

/// Video mixing as `video.*` feedback reads it (the engine copies it from the atomics the app's
/// video service writes; all default while video is off).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoSnapshot {
    pub enabled: bool,
    /// Mixed frames rendered since start.
    pub frames: u64,
    /// Deck A has a clip open that has not failed.
    pub ready_a: bool,
    pub ready_b: bool,
    pub ready_c: bool,
    pub ready_d: bool,
}

impl VideoSnapshot {
    pub fn read(&self, p: VideoState) -> f64 {
        match p {
            VideoState::Enabled => flag(self.enabled),
            VideoState::Frames => self.frames as f64,
            VideoState::ReadyA => flag(self.ready_a),
            VideoState::ReadyB => flag(self.ready_b),
            VideoState::ReadyC => flag(self.ready_c),
            VideoState::ReadyD => flag(self.ready_d),
        }
    }
}

/// The live broadcast as readers see it (filled by the engine from the broadcaster's atomics).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BroadcastSnapshot {
    /// The server is taking the stream.
    pub live: bool,
    /// The server connection is still being set up.
    pub connecting: bool,
    /// The connection dropped and is being set up again; `connecting` is also set.
    pub reconnecting: bool,
    /// The sender stopped itself with an error.
    pub failed: bool,
    /// On air, but the mixer delivers nothing, so silence is sent.
    pub no_audio: bool,
    pub elapsed_s: f64,
    /// Ogg bytes accepted by the socket.
    pub bytes: u64,
    pub dropped_frames: u64,
    pub bitrate_kbps: u32,
}

impl BroadcastSnapshot {
    pub fn read(&self, p: BroadcastState) -> f64 {
        match p {
            BroadcastState::Live => flag(self.live),
            BroadcastState::State => self.code(),
            BroadcastState::Elapsed => self.elapsed_s,
            BroadcastState::Bytes => self.bytes as f64,
            BroadcastState::Dropped => self.dropped_frames as f64,
        }
    }

    /// 0 off, 1 connecting, 2 live, 3 error.
    fn code(&self) -> f64 {
        match (self.failed, self.live, self.connecting) {
            (true, _, _) => 3.0,
            (_, true, _) => 2.0,
            (_, _, true) => 1.0,
            _ => 0.0,
        }
    }
}

fn flag(on: bool) -> f64 {
    if on {
        1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_states_read_from_the_snapshot() {
        let v = VideoSnapshot {
            enabled: true,
            frames: 42,
            ready_a: true,
            ready_b: false,
            ready_c: true,
            ready_d: false,
        };
        assert_eq!(v.read(VideoState::Enabled), 1.0);
        assert_eq!(v.read(VideoState::Frames), 42.0);
        assert_eq!(v.read(VideoState::ReadyA), 1.0);
        assert_eq!(v.read(VideoState::ReadyB), 0.0);
        assert_eq!(v.read(VideoState::ReadyC), 1.0);
        assert_eq!(v.read(VideoState::ReadyD), 0.0);
    }

    #[test]
    fn dvs_reads_its_flags_and_values() {
        let d = DvsSnapshot {
            enabled: true,
            locked: false,
            position_s: 12.5,
            speed: -0.5,
            remaining_s: 887.5,
        };
        assert_eq!(d.read(DvsState::Enabled), 1.0);
        assert_eq!(d.read(DvsState::Locked), 0.0);
        assert_eq!(d.read(DvsState::Position), 12.5);
        assert_eq!(d.read(DvsState::Speed), -0.5);
        assert_eq!(d.read(DvsState::Remaining), 887.5);
    }

    #[test]
    fn broadcast_reads_its_state_code_and_counters() {
        let mut b = BroadcastSnapshot {
            connecting: true,
            elapsed_s: 2.5,
            bytes: 9,
            dropped_frames: 3,
            ..BroadcastSnapshot::default()
        };
        assert_eq!(b.read(BroadcastState::State), 1.0);
        assert_eq!(b.read(BroadcastState::Live), 0.0);
        (b.connecting, b.live) = (false, true);
        assert_eq!(b.read(BroadcastState::State), 2.0);
        assert_eq!(b.read(BroadcastState::Live), 1.0);
        (b.live, b.failed) = (false, true);
        assert_eq!(b.read(BroadcastState::State), 3.0);
        assert_eq!(b.read(BroadcastState::Elapsed), 2.5);
        assert_eq!(b.read(BroadcastState::Bytes), 9.0);
        assert_eq!(b.read(BroadcastState::Dropped), 3.0);
    }
}
