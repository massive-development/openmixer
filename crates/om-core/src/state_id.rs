//! Read-only ids: the state a controller map's feedback rules can read. They are not control
//! parameters, so they stay out of [`crate::ParamId`]: `deck.<d>.loaded`, `deck.<d>.position` and
//! `mixer.ch<c>.level` have no setter. Read by [`crate::EngineSnapshot::read`].
//!
//! Grammar (segments split on `.`):
//! ```text
//! deck.<d>.play | loaded | keylock | reverse | loop | cue | sync | sync.master | sync.state | slip | quantize | rate | position
//! deck.<d>.sync.state: 0 off, 1 armed, 2 tempo-matched, 3 locked
//! deck.<d>.hotcue<k>.set          k: any index; past the bank (8) reads as unset
//! mixer.ch<c>.pfl | fader | trim | filter | level | xfader   (xfader: 0 thru, 1 left, 2 right)
//! mixer.crossfader | mixer.master | mixer.master.level
//! stem.<d>.<s>.volume | mute | filter     s: 0..3 (drums, bass, vocals, other)
//! record.recording | elapsed | dropped | peak.l | peak.r     elapsed in seconds
//! broadcast.live | state | elapsed | bytes | dropped    state: 0 off, 1 connecting, 2 live, 3 error
//! dvs.enabled | locked | position | speed | remaining    position and remaining in vinyl seconds
//! video.enabled | frames | ready.a | ready.b    frames: mixed frames rendered
//! sampler.pad<n>.loaded | playing | volume | pitch | mode     mode reads 0 one-shot, 1 gate, 2 loop
//! ```
//! `<d>` and `<c>` are digits only; whether they name a real deck or channel is decided by the
//! snapshot, which knows the engine's size.

use crate::param_id::{ParamError, StemParam};
use std::str::FromStr;

/// A parsed read-only id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateId {
    Deck {
        deck: usize,
        p: DeckState,
    },
    Mixer(MixerState),
    /// The control values of `stem.<d>.<s>.*`, read back.
    Stem {
        deck: usize,
        stem: usize,
        p: StemParam,
    },
    /// Sampler pad state, `sampler.pad<n>.*`.
    Sampler {
        pad: usize,
        p: PadState,
    },
    /// Mix recording state, `record.*`.
    Record(RecordState),
    /// Live broadcast state, `broadcast.*`.
    Broadcast(BroadcastState),
    /// Digital vinyl system state, `dvs.*`.
    Dvs(DvsState),
    /// Video mixing state, `video.*`.
    Video(VideoState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordState {
    /// 1 while recording.
    Recording,
    /// Seconds recorded.
    Elapsed,
    /// Frames the recorder dropped.
    Dropped,
    PeakLeft,
    PeakRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastState {
    /// 1 while the server is taking the stream.
    Live,
    /// 0 off, 1 connecting, 2 live, 3 stopped with an error.
    State,
    /// Seconds on air.
    Elapsed,
    /// Bytes sent to the server.
    Bytes,
    /// Frames the broadcast ring dropped.
    Dropped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvsState {
    /// 1 while DVS is enabled.
    Enabled,
    /// 1 while the timecode is being read with a confirmed position.
    Locked,
    /// Needle position in vinyl seconds.
    Position,
    /// Signed speed factor, 1.0 normal.
    Speed,
    /// Vinyl seconds left under the needle.
    Remaining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoState {
    /// 1 while video is enabled.
    Enabled,
    /// Mixed frames rendered.
    Frames,
    /// 1 while deck A has a clip that opened and has not failed.
    ReadyA,
    ReadyB,
    ReadyC,
    ReadyD,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadState {
    /// A sample is assigned.
    Loaded,
    /// A voice of the pad is sounding.
    Playing,
    Volume,
    Pitch,
    /// 0 one-shot, 1 gate, 2 loop.
    Mode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeckState {
    Playing,
    Loaded,
    Keylock,
    Reverse,
    Looping,
    /// Loaded and stopped.
    Cue,
    Sync,
    SyncMaster,
    /// 0 off, 1 armed, 2 tempo-matched, 3 locked.
    SyncState,
    Slip,
    Quantize,
    Rate,
    /// Playhead as a fraction of the track.
    Position,
    Hotcue(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixerState {
    Channel { ch: usize, p: ChannelState },
    Crossfader,
    Master,
    MasterLevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelState {
    Pfl,
    Fader,
    Trim,
    Filter,
    /// Decaying peak, louder side.
    Level,
    /// Crossfader assignment: 0 thru, 1 left, 2 right.
    Xfader,
}

impl FromStr for StateId {
    type Err = ParamError;

    fn from_str(id: &str) -> Result<Self, ParamError> {
        if id.is_empty() {
            return Err(ParamError::Empty);
        }
        let parts: Vec<&str> = id.split('.').collect();
        let parsed = match parts.as_slice() {
            ["deck", deck, rest @ ..] => digits(deck)
                .zip(deck_state(rest))
                .map(|(deck, p)| Self::Deck { deck, p }),
            ["mixer", rest @ ..] => mixer_state(rest).map(Self::Mixer),
            ["stem", deck, stem, p] => digits(deck).zip(digits(stem)).and_then(|(deck, stem)| {
                let p = match *p {
                    "volume" => StemParam::Volume,
                    "mute" => StemParam::Mute,
                    "filter" => StemParam::Filter,
                    _ => return None,
                };
                Some(Self::Stem { deck, stem, p })
            }),
            ["sampler", pad, p] => pad
                .strip_prefix("pad")
                .and_then(digits)
                .zip(match *p {
                    "loaded" => Some(PadState::Loaded),
                    "playing" => Some(PadState::Playing),
                    "volume" => Some(PadState::Volume),
                    "pitch" => Some(PadState::Pitch),
                    "mode" => Some(PadState::Mode),
                    _ => None,
                })
                .map(|(pad, p)| Self::Sampler { pad, p }),
            ["record", p] => match *p {
                "recording" => Some(Self::Record(RecordState::Recording)),
                "elapsed" => Some(Self::Record(RecordState::Elapsed)),
                "dropped" => Some(Self::Record(RecordState::Dropped)),
                _ => None,
            },
            ["broadcast", p] => match *p {
                "live" => Some(Self::Broadcast(BroadcastState::Live)),
                "state" => Some(Self::Broadcast(BroadcastState::State)),
                "elapsed" => Some(Self::Broadcast(BroadcastState::Elapsed)),
                "bytes" => Some(Self::Broadcast(BroadcastState::Bytes)),
                "dropped" => Some(Self::Broadcast(BroadcastState::Dropped)),
                _ => None,
            },
            ["dvs", p] => match *p {
                "enabled" => Some(Self::Dvs(DvsState::Enabled)),
                "locked" => Some(Self::Dvs(DvsState::Locked)),
                "position" => Some(Self::Dvs(DvsState::Position)),
                "speed" => Some(Self::Dvs(DvsState::Speed)),
                "remaining" => Some(Self::Dvs(DvsState::Remaining)),
                _ => None,
            },
            ["video", "enabled"] => Some(Self::Video(VideoState::Enabled)),
            ["video", "frames"] => Some(Self::Video(VideoState::Frames)),
            ["video", "ready", "a"] => Some(Self::Video(VideoState::ReadyA)),
            ["video", "ready", "b"] => Some(Self::Video(VideoState::ReadyB)),
            ["video", "ready", "c"] => Some(Self::Video(VideoState::ReadyC)),
            ["video", "ready", "d"] => Some(Self::Video(VideoState::ReadyD)),
            ["record", "peak", side] => match *side {
                "l" => Some(Self::Record(RecordState::PeakLeft)),
                "r" => Some(Self::Record(RecordState::PeakRight)),
                _ => None,
            },
            _ => None,
        };
        parsed.ok_or_else(|| ParamError::Unknown(id.to_owned()))
    }
}

/// A non-empty run of ASCII digits.
fn digits(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn deck_state(rest: &[&str]) -> Option<DeckState> {
    Some(match rest {
        ["play"] => DeckState::Playing,
        ["loaded"] => DeckState::Loaded,
        ["keylock"] => DeckState::Keylock,
        ["reverse"] => DeckState::Reverse,
        ["loop"] => DeckState::Looping,
        ["cue"] => DeckState::Cue,
        ["sync"] => DeckState::Sync,
        ["sync", "master"] => DeckState::SyncMaster,
        ["sync", "state"] => DeckState::SyncState,
        ["slip"] => DeckState::Slip,
        ["quantize"] => DeckState::Quantize,
        ["rate"] => DeckState::Rate,
        ["position"] => DeckState::Position,
        [cue, "set"] => DeckState::Hotcue(digits(cue.strip_prefix("hotcue")?)?),
        _ => return None,
    })
}

fn mixer_state(rest: &[&str]) -> Option<MixerState> {
    Some(match rest {
        ["crossfader"] => MixerState::Crossfader,
        ["master"] => MixerState::Master,
        ["master", "level"] => MixerState::MasterLevel,
        [channel, p] => MixerState::Channel {
            ch: digits(channel.strip_prefix("ch")?)?,
            p: match *p {
                "pfl" => ChannelState::Pfl,
                "fader" => ChannelState::Fader,
                "trim" => ChannelState::Trim,
                "filter" => ChannelState::Filter,
                "level" => ChannelState::Level,
                "xfader" => ChannelState::Xfader,
                _ => return None,
            },
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_broadcast_id() {
        for (id, p) in [
            ("broadcast.live", BroadcastState::Live),
            ("broadcast.state", BroadcastState::State),
            ("broadcast.elapsed", BroadcastState::Elapsed),
            ("broadcast.bytes", BroadcastState::Bytes),
            ("broadcast.dropped", BroadcastState::Dropped),
        ] {
            assert_eq!(id.parse::<StateId>(), Ok(StateId::Broadcast(p)), "{id}");
        }
    }

    #[test]
    fn parses_every_read_id() {
        assert_eq!(
            "deck.1.play".parse::<StateId>(),
            Ok(StateId::Deck {
                deck: 1,
                p: DeckState::Playing
            })
        );
        assert_eq!(
            "deck.0.sync.master".parse::<StateId>(),
            Ok(StateId::Deck {
                deck: 0,
                p: DeckState::SyncMaster
            })
        );
        assert_eq!(
            "deck.0.sync.state".parse::<StateId>(),
            Ok(StateId::Deck {
                deck: 0,
                p: DeckState::SyncState
            })
        );
        assert_eq!(
            "deck.0.hotcue12.set".parse::<StateId>(),
            Ok(StateId::Deck {
                deck: 0,
                p: DeckState::Hotcue(12)
            })
        );
        assert_eq!(
            "mixer.ch2.xfader".parse::<StateId>(),
            Ok(StateId::Mixer(MixerState::Channel {
                ch: 2,
                p: ChannelState::Xfader
            }))
        );
        assert_eq!(
            "mixer.ch3.level".parse::<StateId>(),
            Ok(StateId::Mixer(MixerState::Channel {
                ch: 3,
                p: ChannelState::Level
            }))
        );
        assert_eq!(
            "mixer.master.level".parse::<StateId>(),
            Ok(StateId::Mixer(MixerState::MasterLevel))
        );
    }

    #[test]
    fn parses_stem_read_ids() {
        assert_eq!(
            "stem.1.3.mute".parse::<StateId>(),
            Ok(StateId::Stem {
                deck: 1,
                stem: 3,
                p: StemParam::Mute
            })
        );
        assert!("stem.1.3".parse::<StateId>().is_err());
        assert!("stem.1.x.mute".parse::<StateId>().is_err());
        assert!("stem.1.2.bogus".parse::<StateId>().is_err());
    }

    #[test]
    fn parses_sampler_read_ids() {
        assert_eq!(
            "sampler.pad3.playing".parse::<StateId>(),
            Ok(StateId::Sampler {
                pad: 3,
                p: PadState::Playing
            })
        );
        assert!("sampler.pad.playing".parse::<StateId>().is_err());
        assert!("sampler.pad1.trigger".parse::<StateId>().is_err());
        assert!("sampler.3.playing".parse::<StateId>().is_err());
    }

    #[test]
    fn parses_every_dvs_id() {
        for (id, p) in [
            ("dvs.enabled", DvsState::Enabled),
            ("dvs.locked", DvsState::Locked),
            ("dvs.position", DvsState::Position),
            ("dvs.speed", DvsState::Speed),
            ("dvs.remaining", DvsState::Remaining),
        ] {
            assert_eq!(id.parse::<StateId>(), Ok(StateId::Dvs(p)), "{id}");
        }
    }

    #[test]
    fn rejects_malformed_and_unknown_ids() {
        for id in [
            "",
            "deck",
            "deck.0",
            "deck.x.play",
            "deck..play",
            "deck.0.bogus",
            "deck.0.play.x",
            "deck.0.hotcue.set",
            "deck.0.hotcuex.set",
            "mixer",
            "mixer.ch0",
            "mixer.ch.pfl",
            "mixer.ch0.bogus",
            "mixer.master.bogus",
            "nope.0.play",
            "record",
            "record.bogus",
            "record.peak",
            "record.peak.x",
            "record.recording.x",
            "broadcast",
            "broadcast.bogus",
            "broadcast.live.x",
            "dvs",
            "dvs.bogus",
            "dvs.locked.x",
        ] {
            assert!(id.parse::<StateId>().is_err(), "{id}");
        }
    }

    #[test]
    fn video_ids_parse() {
        for (id, p) in [
            ("video.enabled", VideoState::Enabled),
            ("video.frames", VideoState::Frames),
            ("video.ready.a", VideoState::ReadyA),
            ("video.ready.b", VideoState::ReadyB),
            ("video.ready.c", VideoState::ReadyC),
            ("video.ready.d", VideoState::ReadyD),
        ] {
            assert_eq!(id.parse::<StateId>(), Ok(StateId::Video(p)), "{id}");
        }
        for bad in ["video", "video.ready", "video.ready.e", "video.bogus"] {
            assert!(bad.parse::<StateId>().is_err(), "{bad}");
        }
    }
}
