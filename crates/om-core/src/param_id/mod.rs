//! Typed parameter ids. Ids stay strings on the wire (MIDI maps, UI, `ParameterTarget`); this module
//! is the one place that parses them and prints the canonical form.
//!
//! Grammar (segments split on `.`; every segment non-empty). Index segments are 1 to 3 digits.
//! Leading zeros parse but print canonically (`hotcue01` is `hotcue1`).
//! ```text
//! deck.<d>.play | cue | rate | keylock | reverse | nudge.back | nudge.forward | jog | seek | loop.exit | loop.reloop | sync | sync.master | slip | quantize
//! deck.<d>.grid.x2 | grid.half | grid.downbeat | grid.nudge.back | grid.nudge.forward | grid.meter
//! deck.<d>.hotcue<k>[.clear]          k < 8
//! deck.<d>.loop.quantized.<beats>     beats: digits with at most one dot, > 0 (e.g. 4, 0.5)
//! mixer.ch<c>.trim | fader | filter | pfl | xfader | eq.low | eq.mid | eq.high     c < 4
//! mixer.crossfader | mixer.crossfader.curve | mixer.master | mixer.cue.level | mixer.cue.mix
//! fx.master.bpm | fx.ch<c>.bpm                        rack is `master` or `ch<c>`, c < 4
//! fx.<rack>.fx<u>.enable | mix | bpm | <effect param>  u <= 999; <effect param> is one segment
//! sync.leader | sync.mode | sync.keep.pause | sync.keep.jump | sync.keep.load | sync.<d>.sync
//! stem.<d>.<s>.volume | mute | filter                s < 4
//! sampler.pad<p>.trigger | volume | gate | pitch | mode      p < 8
//! automix.enable | start | cancel | style
//! record.start | stop | toggle        value >= 0.5 triggers
//! broadcast.start | stop | toggle     value >= 0.5 triggers
//! dvs.enable | mode                   enable: >= 0.5 on, below off; mode: 0 absolute, 1 relative, 2 internal, 3 thru
//! video.enable | reload              enable: >= 0.5 on, below off; reload: >= 0.5 reopens the clips
//! connector.enable                   >= 0.5 on, below off
//! discord.enable                     >= 0.5 on, below off
//! laser.disarm                       >= 0.5 disarms the laser; no id arms it
//! lighting.enable                    >= 0.5 on, below off
//! lighting.brightness                0..1 (strip brightness, pixel mode)
//! lighting.pattern                   0 spectrum, 1 VU meter, 2 pulse
//! library.browse | browse.up | browse.down | load.<d>   browse: signed rows; the rest: >= 0.5 acts
//! controller.shift                   held shift layer; the mapper consumes it, never routed
//! <prefix>.<rest>                                     any other id: Ext, routed by prefix
//! ```
//! `<d>` < [`MAX_DECKS`]. Namespaces `deck`, `mixer`, `fx`, `sync`, `stem`, `sampler`, `automix`, `record`,
//! `broadcast`, `dvs`, `video`, `connector`, `discord`, `lighting`, `library`, `controller` are reserved: a malformed id in them is an error, never an `Ext`. Plugin prefixes must avoid them.
//!
//! Threads: pure data and parsing; usable from any thread.

mod error;
mod parse;
#[cfg(test)]
mod tests;
mod validate;

pub use error::ParamError;

use std::fmt;

/// Decks and mixer channels the engine can hold (mirrors the mixer's channel limit).
pub const MAX_DECKS: u8 = 4;
/// Mixer channels, and channel FX racks.
pub const MAX_CHANNELS: u8 = 4;
pub const HOTCUES_PER_DECK: u8 = 8;
pub const STEMS_PER_DECK: u8 = 4;
pub const SAMPLER_PADS: u8 = 8;
/// Largest FX unit index the grammar accepts (three digits).
pub const MAX_FX_UNIT: u16 = 999;
/// Largest loop size in beats the grammar accepts. The engine's sizes are 0.25 to 32 beats; the
/// bound keeps a hostile id from asking for a loop no grid could hold.
pub const MAX_LOOP_BEATS: f64 = 4096.0;

/// A parsed parameter id. `Display` prints the canonical id.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamId {
    Deck {
        deck: u8,
        p: DeckParam,
    },
    Mixer(MixerParam),
    Fx {
        rack: FxRack,
        unit: Option<u16>,
        p: FxParam,
    },
    Sync(SyncParam),
    Stem {
        deck: u8,
        stem: u8,
        p: StemParam,
    },
    Sampler {
        pad: u8,
        p: SamplerParam,
    },
    Automix(AutomixParam),
    Record(RecordParam),
    Broadcast(BroadcastParam),
    Dvs(DvsParam),
    Video(VideoParam),
    Connector(ConnectorParam),
    Discord(DiscordParam),
    Laser(LaserParam),
    Lighting(LightingParam),
    Library(LibraryParam),
    Controller(ControllerParam),
    /// An id outside the engine namespaces, routed to a registered prefix with `rest` as its id.
    Ext {
        prefix: String,
        rest: String,
    },
}

/// The engine namespaces: the first segment of an id that typed targets own. Ids under these roots
/// never reach string-prefix targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Namespace {
    Deck,
    Mixer,
    Fx,
    Sync,
    Stem,
    Sampler,
    Automix,
    Record,
    Broadcast,
    Dvs,
    Video,
    Connector,
    Discord,
    Lighting,
    Laser,
    Library,
    Controller,
}

impl Namespace {
    pub const ALL: [Namespace; 17] = [
        Namespace::Deck,
        Namespace::Mixer,
        Namespace::Fx,
        Namespace::Sync,
        Namespace::Stem,
        Namespace::Sampler,
        Namespace::Automix,
        Namespace::Record,
        Namespace::Broadcast,
        Namespace::Dvs,
        Namespace::Video,
        Namespace::Connector,
        Namespace::Discord,
        Namespace::Lighting,
        Namespace::Laser,
        Namespace::Library,
        Namespace::Controller,
    ];

    /// The root segment of this namespace's ids.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deck => "deck",
            Self::Mixer => "mixer",
            Self::Fx => "fx",
            Self::Sync => "sync",
            Self::Stem => "stem",
            Self::Sampler => "sampler",
            Self::Automix => "automix",
            Self::Record => "record",
            Self::Broadcast => "broadcast",
            Self::Dvs => "dvs",
            Self::Video => "video",
            Self::Connector => "connector",
            Self::Discord => "discord",
            Self::Lighting => "lighting",
            Self::Laser => "laser",
            Self::Library => "library",
            Self::Controller => "controller",
        }
    }

    /// The namespace named by `root`, if it is reserved.
    pub fn from_root(root: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|ns| ns.as_str() == root)
    }
}

/// True when the first segment of `prefix` is an engine namespace. Plugins may not register these.
pub fn is_reserved_prefix(prefix: &str) -> bool {
    let root = prefix.split('.').next().unwrap_or_default();
    Namespace::from_root(root).is_some()
}

/// The part of an FX id after its rack: `bpm` (rack tempo) or `fx<N>.<param>` (unit `N`).
#[derive(Debug, Clone, PartialEq)]
pub struct FxRackParam {
    pub unit: Option<u16>,
    pub p: FxParam,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeckParam {
    Play,
    /// Press the deck's Cue button: set the main cue when stopped, or jump to it and pause when
    /// playing.
    Cue,
    Rate,
    Keylock,
    /// Play backwards at the rate's speed while on (a turntable spun back).
    Reverse,
    /// Momentary pitch bend: held (>= 0.5) it plays a little slower, released it returns.
    NudgeBack,
    /// Momentary pitch bend: held (>= 0.5) it plays a little faster, released it returns.
    NudgeForward,
    Seek,
    /// Signed jog-wheel ticks: a short speed bend while playing, a fine seek while paused.
    Jog,
    LoopExit,
    LoopReloop,
    /// Loop length in beats, from the nearest grid step.
    LoopQuantized(f64),
    Hotcue {
        index: u8,
        clear: bool,
    },
    Sync,
    SyncMaster,
    Slip,
    Quantize,
    /// Beat-grid corrections for the loaded track: double or halve the tempo, set the nearest
    /// beat to the playhead as a downbeat, nudge the grid by 1/16 beat, or set the meter.
    GridDouble,
    GridHalf,
    GridDownbeatHere,
    GridNudgeBack,
    GridNudgeForward,
    GridBeatsPerBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerParam {
    Channel { ch: u8, p: ChannelParam },
    Crossfader,
    CrossfaderCurve,
    Master,
    CueLevel,
    CueMix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelParam {
    Trim,
    Fader,
    Filter,
    Pfl,
    Xfader,
    Eq(EqBand),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EqBand {
    Low,
    Mid,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxRack {
    Master,
    Channel(u8),
}

#[derive(Debug, Clone, PartialEq)]
pub enum FxParam {
    Enable,
    Mix,
    Bpm,
    /// An effect-specific parameter, named as the effect declares it.
    Effect(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncParam {
    Leader,
    /// 0 beat, 1 bar, 2 phrase, 3 tempo only.
    Mode,
    /// `sync.keep.pause`: sync stays on when its deck is paused.
    KeepOnPause,
    /// `sync.keep.jump`: sync stays on across a seek or a hot cue jump.
    KeepOnJump,
    /// `sync.keep.load`: sync stays on when a new track is loaded.
    KeepOnLoad,
    /// `sync.<d>.sync`: the deck follows the leader.
    DeckEnabled(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StemParam {
    Volume,
    Mute,
    Filter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplerParam {
    Trigger,
    Volume,
    Gate,
    Pitch,
    /// 0 one-shot, 1 gate, 2 loop; the nearest mode wins.
    Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordParam {
    /// A value of 0.5 or more starts recording.
    Start,
    /// A value of 0.5 or more stops recording.
    Stop,
    /// A value of 0.5 or more toggles recording.
    Toggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastParam {
    /// A value of 0.5 or more goes on air.
    Start,
    /// A value of 0.5 or more goes off air.
    Stop,
    /// A value of 0.5 or more toggles the broadcast.
    Toggle,
}

/// The digital vinyl system. v1 has no per-deck id: the controlled deck is a preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvsParam {
    /// A value of 0.5 or more enables DVS; below disables it.
    Enable,
    /// 0 absolute, 1 relative, 2 internal, 3 thru (rounded and clamped by the service).
    Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorParam {
    /// A value of 0.5 or more starts the local connector; below stops it.
    Enable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordParam {
    /// A value of 0.5 or more starts the built-in Discord bot; below stops it.
    Enable,
}

/// Disarming only: arming is a confirmed act on the Laser page, never a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaserParam {
    /// A value of 0.5 or more disarms the laser; anything less does nothing.
    Disarm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryParam {
    /// Moves the browser's selection by this many rows (negative is up); for encoders.
    Browse,
    /// A value of 0.5 or more moves the selection up one row.
    BrowseUp,
    /// A value of 0.5 or more moves the selection down one row.
    BrowseDown,
    /// A value of 0.5 or more loads the selected track into this deck.
    Load(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerParam {
    /// Held: bindings on the shift layer fire. Consumed by the controller mapper.
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingParam {
    /// A value of 0.5 or more starts the lighting output; below stops it.
    Enable,
    /// 0..1 of full strip brightness.
    Brightness,
    /// 0 spectrum, 1 VU meter, 2 pulse.
    Pattern,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoParam {
    /// A value of 0.5 or more enables video mixing; below disables it.
    Enable,
    /// A value of 0.5 or more reopens the configured clips; ignored while video is off.
    Reload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomixParam {
    Enable,
    Start,
    Cancel,
    Skip,
    Style,
}

impl ParamId {
    /// Whether `id` takes signed steps (encoder ticks), not a position.
    pub fn is_delta_id(id: &str) -> bool {
        id == "library.browse" || (id.starts_with("deck.") && id.ends_with(".jog"))
    }

    /// Whether `id` starts or stops something live, so a control surface may only fire it on a
    /// rising edge: a knob held above the middle must not press it again and again.
    pub fn is_edge_id(id: &str) -> bool {
        id.starts_with("record.") || id.starts_with("broadcast.")
    }

    /// Whether `id` reaches other people or starts a recording, worth naming when a map loads.
    pub fn is_live_id(id: &str) -> bool {
        Self::is_edge_id(id) || id == "connector.enable" || id == "discord.enable"
    }

    /// The engine namespace this id belongs to, or `None` for plugin (`Ext`) ids.
    pub fn namespace(&self) -> Option<Namespace> {
        match self {
            Self::Deck { .. } => Some(Namespace::Deck),
            Self::Mixer(_) => Some(Namespace::Mixer),
            Self::Fx { .. } => Some(Namespace::Fx),
            Self::Sync(_) => Some(Namespace::Sync),
            Self::Stem { .. } => Some(Namespace::Stem),
            Self::Sampler { .. } => Some(Namespace::Sampler),
            Self::Automix(_) => Some(Namespace::Automix),
            Self::Record(_) => Some(Namespace::Record),
            Self::Broadcast(_) => Some(Namespace::Broadcast),
            Self::Dvs(_) => Some(Namespace::Dvs),
            Self::Video(_) => Some(Namespace::Video),
            Self::Connector(_) => Some(Namespace::Connector),
            Self::Discord(_) => Some(Namespace::Discord),
            Self::Lighting(_) => Some(Namespace::Lighting),
            Self::Laser(_) => Some(Namespace::Laser),
            Self::Library(_) => Some(Namespace::Library),
            Self::Controller(_) => Some(Namespace::Controller),
            Self::Ext { .. } => None,
        }
    }
}

/// `Display` prints the canonical id, and that text parses back to the same value only for an id
/// that passes [`ParamId::validate`]. Ids from `FromStr` always do; check hand-built ids first.
impl fmt::Display for ParamId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deck { deck, p } => write!(f, "deck.{deck}.{p}"),
            Self::Mixer(p) => write!(f, "mixer.{p}"),
            Self::Fx { rack, unit, p } => match unit {
                Some(unit) => write!(f, "fx.{rack}.fx{unit}.{p}"),
                None => write!(f, "fx.{rack}.{p}"),
            },
            Self::Sync(p) => write!(f, "sync.{p}"),
            Self::Stem { deck, stem, p } => write!(f, "stem.{deck}.{stem}.{p}"),
            Self::Sampler { pad, p } => write!(f, "sampler.pad{pad}.{p}"),
            Self::Automix(p) => write!(f, "automix.{p}"),
            Self::Record(p) => write!(f, "record.{p}"),
            Self::Broadcast(p) => write!(f, "broadcast.{p}"),
            Self::Dvs(p) => write!(f, "dvs.{p}"),
            Self::Video(p) => write!(f, "video.{p}"),
            Self::Connector(p) => write!(f, "connector.{p}"),
            Self::Discord(p) => write!(f, "discord.{p}"),
            Self::Laser(p) => write!(f, "laser.{p}"),
            Self::Library(p) => write!(f, "library.{p}"),
            Self::Controller(p) => write!(f, "controller.{p}"),
            Self::Lighting(p) => write!(f, "lighting.{p}"),
            Self::Ext { prefix, rest } => write!(f, "{prefix}.{rest}"),
        }
    }
}

impl fmt::Display for DeckParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Play => f.write_str("play"),
            Self::Cue => f.write_str("cue"),
            Self::Rate => f.write_str("rate"),
            Self::Keylock => f.write_str("keylock"),
            Self::Reverse => f.write_str("reverse"),
            Self::NudgeBack => f.write_str("nudge.back"),
            Self::NudgeForward => f.write_str("nudge.forward"),
            Self::Seek => f.write_str("seek"),
            Self::Jog => f.write_str("jog"),
            Self::LoopExit => f.write_str("loop.exit"),
            Self::LoopReloop => f.write_str("loop.reloop"),
            Self::LoopQuantized(beats) => write!(f, "loop.quantized.{beats}"),
            Self::Hotcue {
                index,
                clear: false,
            } => write!(f, "hotcue{index}"),
            Self::Hotcue { index, clear: true } => write!(f, "hotcue{index}.clear"),
            Self::Sync => f.write_str("sync"),
            Self::SyncMaster => f.write_str("sync.master"),
            Self::Slip => f.write_str("slip"),
            Self::Quantize => f.write_str("quantize"),
            Self::GridDouble => f.write_str("grid.x2"),
            Self::GridHalf => f.write_str("grid.half"),
            Self::GridDownbeatHere => f.write_str("grid.downbeat"),
            Self::GridNudgeBack => f.write_str("grid.nudge.back"),
            Self::GridNudgeForward => f.write_str("grid.nudge.forward"),
            Self::GridBeatsPerBar => f.write_str("grid.meter"),
        }
    }
}

impl fmt::Display for MixerParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel { ch, p } => write!(f, "ch{ch}.{p}"),
            Self::Crossfader => f.write_str("crossfader"),
            Self::CrossfaderCurve => f.write_str("crossfader.curve"),
            Self::Master => f.write_str("master"),
            Self::CueLevel => f.write_str("cue.level"),
            Self::CueMix => f.write_str("cue.mix"),
        }
    }
}

impl fmt::Display for ChannelParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Trim => f.write_str("trim"),
            Self::Fader => f.write_str("fader"),
            Self::Filter => f.write_str("filter"),
            Self::Pfl => f.write_str("pfl"),
            Self::Xfader => f.write_str("xfader"),
            Self::Eq(band) => write!(f, "eq.{band}"),
        }
    }
}

impl fmt::Display for EqBand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Low => "low",
            Self::Mid => "mid",
            Self::High => "high",
        })
    }
}

impl fmt::Display for FxRack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Master => f.write_str("master"),
            Self::Channel(ch) => write!(f, "ch{ch}"),
        }
    }
}

impl fmt::Display for FxParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enable => f.write_str("enable"),
            Self::Mix => f.write_str("mix"),
            Self::Bpm => f.write_str("bpm"),
            Self::Effect(name) => f.write_str(name),
        }
    }
}

impl fmt::Display for SyncParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Leader => f.write_str("leader"),
            Self::Mode => f.write_str("mode"),
            Self::KeepOnPause => f.write_str("keep.pause"),
            Self::KeepOnJump => f.write_str("keep.jump"),
            Self::KeepOnLoad => f.write_str("keep.load"),
            Self::DeckEnabled(deck) => write!(f, "{deck}.sync"),
        }
    }
}

impl fmt::Display for StemParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Volume => "volume",
            Self::Mute => "mute",
            Self::Filter => "filter",
        })
    }
}

impl fmt::Display for SamplerParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Trigger => "trigger",
            Self::Volume => "volume",
            Self::Gate => "gate",
            Self::Pitch => "pitch",
            Self::Mode => "mode",
        })
    }
}

impl fmt::Display for RecordParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Toggle => "toggle",
        })
    }
}

impl fmt::Display for BroadcastParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Toggle => "toggle",
        })
    }
}

impl fmt::Display for DvsParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
            Self::Mode => "mode",
        })
    }
}

impl fmt::Display for ConnectorParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
        })
    }
}

impl fmt::Display for LibraryParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Browse => f.write_str("browse"),
            Self::BrowseUp => f.write_str("browse.up"),
            Self::BrowseDown => f.write_str("browse.down"),
            Self::Load(deck) => write!(f, "load.{deck}"),
        }
    }
}

impl fmt::Display for ControllerParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Shift => "shift",
        })
    }
}

impl fmt::Display for LaserParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disarm => "disarm",
        })
    }
}

impl fmt::Display for DiscordParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
        })
    }
}

impl fmt::Display for VideoParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
            Self::Reload => "reload",
        })
    }
}

impl fmt::Display for AutomixParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
            Self::Start => "start",
            Self::Cancel => "cancel",
            Self::Skip => "skip",
            Self::Style => "style",
        })
    }
}

impl fmt::Display for LightingParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enable => "enable",
            Self::Brightness => "brightness",
            Self::Pattern => "pattern",
        })
    }
}
