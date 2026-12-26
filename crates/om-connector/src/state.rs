//! The versioned JSON form of the mixer state.

use crate::set::SetInfo;
use crate::source::{SourceState, TrackMeta};
use om_core::{BroadcastSnapshot, DeckSnapshot, EngineSnapshot};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DeckStatus {
    Empty,
    Paused,
    Playing,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Track {
    pub id: Option<i64>,
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Deck {
    /// `A`, `B`, ...
    pub deck: char,
    pub state: DeckStatus,
    pub track: Option<Track>,
    pub bpm: Option<f64>,
    pub effective_bpm: Option<f64>,
    pub effective_rate: f64,
    pub key: Option<String>,
    pub position_sec: f64,
    pub duration_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Mix {
    pub crossfader: f64,
    pub master_gain: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Video {
    pub enabled: bool,
    pub ready_a: bool,
    pub ready_b: bool,
    pub ready_c: bool,
    pub ready_d: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Broadcast {
    pub live: bool,
    pub state: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Recording {
    pub active: bool,
    pub elapsed_sec: f64,
}

/// The mixer part of `/state`; the connector's own health is added when it is served.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct MixerView {
    /// Filled in by the server, which follows the decks over time.
    pub set: SetInfo,
    pub decks: Vec<Deck>,
    pub mix: Mix,
    pub video: Video,
    pub broadcast: Broadcast,
    pub recording: Recording,
}

impl From<&SourceState> for MixerView {
    fn from(source: &SourceState) -> Self {
        let engine = &source.engine;
        let decks = engine.decks.iter().enumerate().map(|(i, d)| {
            let meta = source.tracks.get(i).and_then(Option::as_ref);
            deck(i, d, meta)
        });
        Self {
            set: SetInfo::default(),
            decks: decks.collect(),
            mix: mix(engine),
            video: video(engine),
            broadcast: broadcast(&engine.broadcast),
            recording: Recording {
                active: engine.record.recording,
                elapsed_sec: round(engine.record.elapsed_s, 1),
            },
        }
    }
}

impl MixerView {
    pub fn playing(&self) -> bool {
        self.decks.iter().any(|d| d.state == DeckStatus::Playing)
    }
}

fn deck(index: usize, d: &DeckSnapshot, meta: Option<&TrackMeta>) -> Deck {
    // An unloaded deck must not show the metadata of the track it used to hold.
    let meta = meta.filter(|_| d.loaded);
    let bpm = meta.and_then(|m| m.bpm).filter(|b| *b > 0.0);
    Deck {
        deck: char::from(b'A'.saturating_add(index as u8)),
        state: status(d),
        track: meta.map(|m| Track {
            id: m.id,
            title: m.title.clone(),
            artist: m.artist.clone(),
        }),
        bpm: bpm.map(|b| round(b, 2)),
        // One decimal, so the small corrections of phase sync are not reported as tempo changes.
        effective_bpm: bpm.map(|b| round(b * d.effective_rate, 1)),
        effective_rate: round(d.effective_rate, 4),
        key: meta.map(|m| m.key.clone()).filter(|k| !k.is_empty()),
        position_sec: seconds(d.position_frames, d.file_sample_rate),
        duration_sec: seconds(d.length_frames, d.file_sample_rate),
    }
}

fn status(d: &DeckSnapshot) -> DeckStatus {
    match (d.loaded, d.playing) {
        (false, _) => DeckStatus::Empty,
        (true, false) => DeckStatus::Paused,
        (true, true) => DeckStatus::Playing,
    }
}

fn mix(engine: &EngineSnapshot) -> Mix {
    Mix {
        crossfader: round(f64::from(engine.mixer.crossfader), 3),
        master_gain: round(f64::from(engine.mixer.master_gain), 3),
    }
}

fn video(engine: &EngineSnapshot) -> Video {
    Video {
        enabled: engine.video.enabled,
        ready_a: engine.video.ready_a,
        ready_b: engine.video.ready_b,
        ready_c: engine.video.ready_c,
        ready_d: engine.video.ready_d,
    }
}

fn broadcast(b: &BroadcastSnapshot) -> Broadcast {
    let state = match (b.failed, b.live, b.connecting) {
        (true, _, _) => "error",
        (_, true, _) => "live",
        (_, _, true) => "connecting",
        _ => "off",
    };
    Broadcast {
        live: b.live && !b.failed,
        state,
    }
}

fn seconds(frames: i64, rate: f64) -> f64 {
    if rate > 0.0 {
        round(frames as f64 / rate, 3)
    } else {
        0.0
    }
}

fn round(value: f64, decimals: i32) -> f64 {
    let scale = 10f64.powi(decimals);
    (value * scale).round() / scale
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use om_core::{
        AutomixSnapshot, DvsSnapshot, FxSnapshot, MixerSnapshot, RecordSnapshot, SamplerSnapshot,
        VideoSnapshot,
    };

    pub(crate) fn source() -> SourceState {
        let deck = DeckSnapshot {
            loaded: true,
            playing: true,
            effective_rate: 1.02,
            position_frames: 48_000,
            length_frames: 96_000,
            file_sample_rate: 48_000.0,
            ..DeckSnapshot::default()
        };
        SourceState {
            engine: EngineSnapshot {
                ticks: 0,
                built: 1,
                decks: vec![deck, DeckSnapshot::default()],
                mixer: MixerSnapshot::default(),
                stems: Vec::new(),
                fx: FxSnapshot::default(),
                sampler: SamplerSnapshot::default(),
                automix: AutomixSnapshot::default(),
                record: RecordSnapshot::default(),
                broadcast: BroadcastSnapshot::default(),
                dvs: DvsSnapshot::default(),
                video: VideoSnapshot::default(),
            },
            tracks: vec![Some(TrackMeta {
                id: Some(7),
                title: "Song".into(),
                artist: "Artist".into(),
                bpm: Some(100.0),
                key: "8A".into(),
            })],
        }
    }

    #[test]
    fn decks_carry_state_tempo_and_position() {
        let view = MixerView::from(&source());
        let a = &view.decks[0];
        assert_eq!((a.deck, &a.state), ('A', &DeckStatus::Playing));
        assert_eq!(a.effective_bpm, Some(102.0));
        assert_eq!((a.position_sec, a.duration_sec), (1.0, 2.0));
        assert_eq!(view.decks[1].state, DeckStatus::Empty);
        assert_eq!(view.decks[1].track, None);
    }

    #[test]
    fn an_unloaded_deck_hides_old_metadata() {
        let mut source = source();
        source.engine.decks[0].loaded = false;
        let view = MixerView::from(&source);
        assert_eq!(view.decks[0].track, None);
        assert_eq!(view.decks[0].bpm, None);
    }
}
