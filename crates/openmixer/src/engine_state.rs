//! The engine as a [`StateReader`]: the ids a controller map's feedback rules can read. A single
//! read (what each toggle or relative MIDI message does) takes that one value from the engine; a
//! pass over many keys shares one [`EngineSnapshot`]. Both report what the UI reads, on a control
//! thread, never the audio one.
//!
//! ```text
//! deck.<N>.play | loaded | keylock | loop | cue (loaded and stopped) | sync | sync.master
//! deck.<N>.slip | quantize | rate | position (0-1)
//! deck.<N>.hotcue<K>.set (1 when the cue exists)
//! mixer.ch<N>.pfl | fader | trim | filter | level (decaying peak)
//! mixer.crossfader | mixer.master (gain) | mixer.master.level (decaying peak, louder side)
//! ```

use om_core::{StateId, StateKey, StateReader};
use om_engine::DjEngine;
use std::sync::Arc;

pub struct EngineStateReader {
    engine: Arc<DjEngine>,
}

impl EngineStateReader {
    pub fn new(engine: Arc<DjEngine>) -> Self {
        Self { engine }
    }
}

impl StateReader for EngineStateReader {
    fn read_state(&self, id: &str) -> Option<f64> {
        let id: StateId = id.parse().ok()?;
        self.engine.read_state(&id)
    }

    /// One snapshot for the whole pass: every rule reads the same capture, and the ids were parsed
    /// when the keys were made.
    fn read_states(&self, keys: &[StateKey], out: &mut [Option<f64>]) {
        if keys.is_empty() {
            return;
        }
        let snapshot = self.engine.snapshot();
        for (key, slot) in keys.iter().zip(out.iter_mut()) {
            *slot = key.state_id().and_then(|id| snapshot.read(id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_controllers::midi::{MapMode, Mapping, MidiEvent, MidiKind, MidiMapper};
    use om_core::{ParameterTarget, StateId};

    struct ToMixer(Arc<DjEngine>);

    impl ParameterTarget for ToMixer {
        fn set_parameter(&self, id: &str, value: f64) -> bool {
            assert_eq!(id, "mixer.crossfader");
            self.0.mixer().set_crossfader(value as f32);
            true
        }
    }

    fn every_state_id() -> Vec<String> {
        const DECK: &str = "play loaded keylock loop cue sync sync.master sync.state slip quantize rate position hotcue0.set hotcue2.set hotcue9.set";
        let mut ids: Vec<String> = Vec::new();
        for d in 0..5 {
            ids.extend(DECK.split(' ').map(|p| format!("deck.{d}.{p}")));
            for s in 0..5 {
                ids.extend(["volume", "mute", "filter"].map(|p| format!("stem.{d}.{s}.{p}")));
            }
            let channel = ["pfl", "fader", "trim", "filter", "level", "xfader"];
            ids.extend(channel.map(|p| format!("mixer.ch{d}.{p}")));
        }
        for pad in 0..9 {
            let pads = ["loaded", "playing", "volume", "pitch", "mode"];
            ids.extend(pads.map(|p| format!("sampler.pad{pad}.{p}")));
        }
        let rest = "mixer.crossfader mixer.master mixer.master.level record.recording record.elapsed record.dropped record.peak.l record.peak.r broadcast.live broadcast.state broadcast.elapsed broadcast.bytes broadcast.dropped dvs.enabled dvs.locked dvs.position dvs.speed dvs.remaining video.enabled video.frames video.ready.a video.ready.b";
        ids.extend(rest.split(' ').map(str::to_owned));
        ids
    }

    /// The same read through the string adapter and through a snapshot; unknown ids read `None`.
    #[test]
    fn reports_deck_and_mixer_state_by_id_and_rejects_unknown_ids() {
        let (engine, _audio) = DjEngine::new(2);
        let engine = Arc::new(engine);
        let reader = EngineStateReader::new(Arc::clone(&engine));
        assert_eq!(reader.read_state("deck.0.play"), Some(0.0));
        engine.deck(0).play();
        assert_eq!(reader.read_state("deck.0.play"), Some(1.0));

        engine.mixer().set_pfl(1, true);
        assert_eq!(reader.read_state("mixer.ch1.pfl"), Some(1.0));
        engine.deck_control(0).set_slip(true);
        assert_eq!(reader.read_state("deck.0.slip"), Some(1.0));
        engine.deck(1).set_hotcue(2, 1000);
        assert_eq!(reader.read_state("deck.1.hotcue2.set"), Some(1.0));
        assert_eq!(reader.read_state("deck.1.hotcue3.set"), Some(0.0));
        engine.sync().set_leader(Some(1));
        assert_eq!(reader.read_state("deck.1.sync.master"), Some(1.0));
        for id in [
            "mixer.master.level",
            "mixer.crossfader",
            "mixer.ch0.level",
            "deck.0.cue",
            "deck.0.loop",
            "deck.0.position",
        ] {
            assert!(reader.read_state(id).is_some(), "{id}");
        }

        for id in [
            "",
            "deck",
            "deck.99.play",
            "deck.0.bogus",
            "deck.x.play",
            "deck..play",
            "mixer.ch99.pfl",
            "mixer.ch0.bogus",
            "mixer.ch0",
            "nope.0.play",
            "deck.0.hotcuex.set",
        ] {
            assert_eq!(reader.read_state(id), None, "{id}");
        }
    }

    /// A fast jog trace through the mapper: every relative message reads the current value, none
    /// builds a snapshot, and the steps add up to what the engine ends on.
    #[test]
    fn a_jog_trace_reads_single_values_without_building_snapshots() {
        let (engine, _audio) = DjEngine::new(4);
        let engine = Arc::new(engine);
        let mapper = MidiMapper::new();
        mapper.set_state_reader(Arc::new(EngineStateReader::new(Arc::clone(&engine))));
        mapper.set_target(Arc::new(ToMixer(Arc::clone(&engine))));
        mapper
            .add_binding(Mapping {
                kind: MidiKind::Cc,
                number: 10,
                target: "mixer.crossfader".into(),
                mode: MapMode::Relative,
                min: -1.0,
                max: 1.0,
                step: 0.001,
                ..Mapping::default()
            })
            .expect("binding");
        let start = f64::from(engine.mixer().crossfader());

        let before = engine.snapshots_built();
        for _ in 0..500 {
            mapper.handle_event(&MidiEvent::from_bytes(&[0xB0, 10, 65]).expect("cc"));
        }
        assert_eq!(engine.snapshots_built(), before);
        let moved = f64::from(engine.mixer().crossfader()) - start;
        assert!((moved - 0.5).abs() < 1e-3, "moved {moved}");
    }

    /// Every id the grammar can name reads the same value directly as from a snapshot.
    #[test]
    fn single_reads_match_a_snapshot_for_every_state_id() {
        let (engine, _audio) = DjEngine::new(4);
        engine.deck(0).play();
        engine.deck(1).set_hotcue(2, 1000);
        engine.mixer().set_pfl(1, true);
        engine.mixer().set_fader(2, 0.25);
        engine.sync().set_leader(Some(1));
        let snap = engine.snapshot();
        let ids = every_state_id();
        assert!(ids.len() > 100);
        for id in ids {
            let parsed: StateId = id.parse().unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(engine.read_state(&parsed), snap.read(&parsed), "{id}");
        }
    }

    /// A feedback pass over many rules takes one snapshot, not one per rule.
    #[test]
    fn a_pass_over_many_keys_builds_one_snapshot() {
        let (engine, _audio) = DjEngine::new(2);
        let engine = Arc::new(engine);
        let reader = EngineStateReader::new(Arc::clone(&engine));
        let keys: Vec<StateKey> = [
            "deck.0.play",
            "deck.1.play",
            "deck.0.hotcue1.set",
            "mixer.ch0.level",
            "mixer.ch1.fader",
            "mixer.master.level",
            "plugin.thing",
        ]
        .iter()
        .map(|id| StateKey::new(id))
        .collect();
        let mut out = vec![None; keys.len()];

        let before = engine.snapshots_built();
        reader.read_states(&keys, &mut out);
        assert_eq!(engine.snapshots_built() - before, 1);
        assert_eq!(out[0], Some(0.0));
        assert!(out[3].is_some());
        assert_eq!(out[6], None, "an id that is not engine state reads None");

        let before = engine.snapshots_built();
        reader.read_states(&[], &mut []);
        assert_eq!(engine.snapshots_built() - before, 0, "no keys, no snapshot");
    }

    /// Snapshot form of the same cases: parsed ids read from one snapshot.
    #[test]
    fn a_snapshot_answers_the_same_ids_as_the_string_reader() {
        let (engine, _audio) = DjEngine::new(2);
        engine.deck(0).play();
        engine.mixer().set_pfl(1, true);
        engine.deck(1).set_hotcue(2, 1000);
        engine.sync().set_leader(Some(1));
        let snap = engine.snapshot();
        let reader = EngineStateReader::new(Arc::new(engine));
        for id in [
            "deck.0.play",
            "deck.0.loaded",
            "deck.0.cue",
            "deck.0.position",
            "mixer.ch1.pfl",
            "deck.1.hotcue2.set",
            "deck.1.sync.master",
            "mixer.master.level",
            "deck.0.bogus",
        ] {
            let parsed: Option<StateId> = id.parse().ok();
            let from_snapshot = parsed.and_then(|p| snap.read(&p));
            assert_eq!(from_snapshot, reader.read_state(id), "{id}");
        }
        assert_eq!(snap.read(&"deck.0.play".parse().unwrap()), Some(1.0));
    }
}
