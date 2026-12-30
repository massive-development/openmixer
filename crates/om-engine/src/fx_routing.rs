//! FX racks for the signal path: one per mixer channel plus one on master, each inserted at slot 0
//! of its chain. One `ParameterTarget` (router prefix "fx") reaches all of them.
//!
//! Ids: `master.<rack id>` and `ch<N>.<rack id>`, where `<rack id>` is an `FxRack` id ("bpm",
//! "fx<N>.enable", "fx<N>.mix", "fx<N>.<effect param>"), e.g. "master.fx1.mix", "ch0.fx2.enable".

use crate::deck::{Deck, DeckClock};
use crate::fx::beat_link::GridPiece;
use crate::fx::{FxFactory, FxRack, FxRackControl};
use crate::mixer::MixerControl;
use crate::sync::Sync;
use om_core::param_id::FxRack as RackId;
use om_core::{FxSnapshot, FxUnitSnapshot, ParamId, ParamTarget, ParameterTarget};
use std::sync::Arc;

pub const INSERT_SLOT: usize = 0;

pub struct FxRouting {
    channel_racks: Vec<FxRackControl>,
    master_rack: FxRackControl,
}

impl FxRouting {
    /// Creates one rack per channel and one for master, and inserts each into `mixer`. Control thread.
    /// The effects cannot follow a deck's beats; see [`Self::with_decks`].
    pub fn new(mixer: &MixerControl) -> Self {
        Self::with_clocks(mixer, &[])
    }

    /// [`Self::new`] for a mixer whose blocks come from `decks`, in channel order.
    pub fn with_decks(mixer: &MixerControl, decks: &[Arc<Deck>]) -> Self {
        let clocks: Vec<_> = decks.iter().map(|deck| deck.clock()).collect();
        Self::with_clocks(mixer, &clocks)
    }

    fn with_clocks(mixer: &MixerControl, clocks: &[Arc<DeckClock>]) -> Self {
        let factory = FxFactory::with_built_ins();
        let new_rack =
            || FxRack::with_clocks(FxFactory::builtin_names(), &factory, clocks.to_vec());
        let mut channel_racks = Vec::with_capacity(mixer.num_channels());
        for ch in 0..mixer.num_channels() {
            let rack = new_rack();
            channel_racks.push(rack.control());
            mixer.set_channel_insert(ch, INSERT_SLOT, Some(Box::new(rack)));
        }
        let rack = new_rack();
        let master_rack = rack.control();
        mixer.set_master_insert(INSERT_SLOT, Some(Box::new(rack)));
        Self {
            channel_racks,
            master_rack,
        }
    }

    pub fn channel_rack(&self, ch: usize) -> Option<&FxRackControl> {
        self.channel_racks.get(ch)
    }

    pub fn master_rack(&self) -> &FxRackControl {
        &self.master_rack
    }

    /// Feeds each rack the tempo of its deck (grid bpm x rate) and the grid around its playhead.
    /// Master follows the sync leader while it plays, else the first playing deck that has a grid.
    /// Racks with no deck to follow keep their last tempo and run freely. A deck with a grid overwrites a manually set `bpm` on
    /// every call. Control thread, about 30 Hz.
    pub fn follow_decks(&self, decks: &[Option<&Deck>], sync: &Sync) {
        let count = decks.len();
        for (d, rack) in self.channel_racks.iter().enumerate().take(count) {
            follow_deck(rack, Some(d), decks, sync);
        }
        let source = master_source_deck(sync, decks);
        follow_deck(&self.master_rack, source, decks, sync);
    }

    /// Switch and mix of every unit of every channel rack, from the control atomics. Control thread.
    pub fn snapshot(&self) -> FxSnapshot {
        FxSnapshot {
            channels: self
                .channel_racks
                .iter()
                .map(|rack| {
                    (0..rack.num_units())
                        .filter_map(|i| rack.unit(i))
                        .map(|u| FxUnitSnapshot {
                            effect: u.effect_name(),
                            enabled: u.is_enabled(),
                            mix: u.mix(),
                        })
                        .collect()
                })
                .collect(),
        }
    }

    /// The rack a parsed id names: `master`, or channel `ch<N>` when the engine has that channel.
    fn rack_for(&self, rack: RackId) -> Option<&FxRackControl> {
        match rack {
            RackId::Master => Some(&self.master_rack),
            RackId::Channel(ch) => self.channel_rack(usize::from(ch)),
        }
    }
}

impl ParamTarget for FxRouting {
    /// Handles `fx.<rack>.<rest>` ids.
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        match id {
            ParamId::Fx { rack, unit, p } => self
                .rack_for(*rack)
                .is_some_and(|rack| rack.set_fx(*unit, p, value)),
            _ => false,
        }
    }
}

impl ParameterTarget for FxRouting {
    /// The id after `fx.`: "master.fx1.mix", "ch0.bpm", and so on.
    fn set_parameter(&self, id: &str, value: f64) -> bool {
        match format!("fx.{id}").parse::<ParamId>() {
            Ok(parsed) => self.set_param(&parsed, value),
            Err(_) => false,
        }
    }
}

fn follow_deck(rack: &FxRackControl, index: Option<usize>, decks: &[Option<&Deck>], sync: &Sync) {
    let followed = index.and_then(|d| Some((d, sync.grid(d)?, (*decks.get(d)?)?)));
    let Some((d, grid, deck)) = followed else {
        return rack.follow_beats(None);
    };
    let bpm = grid.bpm_at(deck.position_frames());
    rack.set_tempo_from_grid_bpm(bpm, deck.effective_rate());
    let loop_start = deck.is_looping().then(|| deck.loop_state().start);
    let piece = GridPiece::around(d, grid.as_ref(), deck.position_frames(), loop_start);
    rack.follow_beats(Some(&piece));
}

/// Deck whose grid drives master: the sync leader, else the first deck. Either must play and have a
/// grid: a stopped deck's beat is not the one the room hears.
fn master_source_deck(sync: &Sync, decks: &[Option<&Deck>]) -> Option<usize> {
    let heard = |d: &usize| {
        let playing = decks
            .get(*d)
            .copied()
            .flatten()
            .is_some_and(Deck::is_playing);
        playing && sync.grid(*d).is_some()
    };
    let leader = sync.leader().filter(heard);
    leader.or_else(|| (0..decks.len()).find(heard))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{BeatGrid, FixedTempoGrid};
    use crate::mixer::Mixer;
    use std::sync::Arc;

    const RATE: f64 = 44_100.0;

    #[test]
    fn follow_decks_matches_engine_wiring_tempo_numbers() {
        let (_mixer, ctl) = Mixer::new(2);
        let routing = FxRouting::new(&ctl);
        let sync = Sync::new(2);
        sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
        sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(100.0, RATE, 0))));
        let (deck0, _a0) = Deck::new(1 << 12);
        let (deck1, _a1) = Deck::new(1 << 12);
        deck0.set_rate(1.1);
        deck0.play();
        deck1.play();
        let decks = [Some(&deck0), Some(&deck1)];

        routing.follow_decks(&decks, &sync);
        let tempo = |rack: &FxRackControl| rack.unit(0).unwrap().tempo();
        assert!((tempo(routing.channel_rack(0).unwrap()) - 132.0).abs() < 1e-9);
        assert!((tempo(routing.channel_rack(1).unwrap()) - 100.0).abs() < 1e-9);
        assert!(
            (tempo(routing.master_rack()) - 132.0).abs() < 1e-9,
            "master follows the first playing deck with a grid"
        );

        sync.set_leader(Some(1));
        routing.follow_decks(&decks, &sync);
        assert!(
            (tempo(routing.master_rack()) - 100.0).abs() < 1e-9,
            "master follows the sync leader"
        );
    }

    /// Deck A stays cued with a grid while deck B plays: the room hears B, so master follows B.
    #[test]
    fn master_follows_the_deck_that_plays_not_a_stopped_one() {
        let (_mixer, ctl) = Mixer::new(2);
        let routing = FxRouting::new(&ctl);
        let sync = Sync::new(2);
        sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(124.0, RATE, 0))));
        sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(140.0, RATE, 0))));
        let (deck0, _a0) = Deck::new(1 << 12);
        let (deck1, _a1) = Deck::new(1 << 12);
        let decks = [Some(&deck0), Some(&deck1)];
        let master = || {
            routing.follow_decks(&decks, &sync);
            routing.master_rack().unit(0).unwrap().tempo()
        };

        deck1.play();
        assert_eq!(master(), 140.0, "deck A is only cued");
        sync.set_leader(Some(0));
        assert_eq!(master(), 140.0, "a stopped leader is not heard either");
        deck0.play();
        assert_eq!(master(), 124.0, "the leader plays");
        deck0.pause();
        assert_eq!(master(), 140.0);

        // Deck B plays a track without a grid: nothing to follow, so the last tempo stays.
        sync.set_grid(1, None);
        assert_eq!(master(), 140.0, "not deck A's 124");
        deck1.pause();
        assert_eq!(master(), 140.0, "nothing plays");
    }

    /// 120 BPM for the first ten seconds, 150 from there.
    struct StepGrid;

    impl BeatGrid for StepGrid {
        fn bpm(&self) -> f64 {
            120.0
        }
        fn bpm_at(&self, frame: i64) -> f64 {
            if frame < 441_000 {
                120.0
            } else {
                150.0
            }
        }
        fn beat_at_frame(&self, frame: i64) -> f64 {
            frame as f64 / RATE * 2.0
        }
        fn frame_at_beat(&self, beat: f64) -> i64 {
            (beat / 2.0 * RATE) as i64
        }
    }

    #[test]
    fn effects_take_the_tempo_at_the_playhead() {
        let dir = om_testing::fs::TempDir::new("om_engine");
        let wav = dir.file("long.wav");
        om_testing::wav::write_float_wav(&wav, 2, 44_100, &vec![0.0; 2 * 600_000]);
        let (_mixer, ctl) = Mixer::new(2);
        let routing = FxRouting::new(&ctl);
        let sync = Sync::new(2);
        sync.set_grid(0, Some(Arc::new(StepGrid)));
        let (deck, mut audio) = Deck::new(1 << 12);
        crate::callback::AudioCallback::prepare(&mut audio, RATE, 256);
        deck.load(&wav).expect("loads");
        deck.play();
        let tempo = || {
            routing.follow_decks(&[Some(&deck), None], &sync);
            routing.channel_rack(0).unwrap().unit(0).unwrap().tempo()
        };
        assert_eq!(tempo(), 120.0);
        // The playhead moves once the audio side takes the seek.
        deck.pause();
        deck.seek(500_000);
        assert!(crate::deck::tests::pump_until_buffered(
            &deck, &mut audio, 256, 500_000
        ));
        deck.play();
        assert_eq!(tempo(), 150.0);
    }

    #[test]
    fn snapshot_reads_switch_and_mix_per_channel_unit() {
        let (_mixer, ctl) = Mixer::new(2);
        let routing = FxRouting::new(&ctl);
        assert!(routing.set_parameter("ch1.fx0.enable", 1.0));
        assert!(routing.set_parameter("ch1.fx0.mix", 0.25));
        let snap = routing.snapshot();
        assert_eq!(snap.channels.len(), 2);
        assert_eq!(snap.channels[1].len(), 8);
        let u = snap.unit(1, 0).unwrap();
        assert_eq!(u.effect, "echo");
        assert!(u.enabled);
        assert_eq!(u.mix, 0.25);
        let idle = snap.unit(0, 0).unwrap();
        assert!(!idle.enabled);
        assert_eq!(idle.mix, 1.0, "a fresh unit starts at full mix");
        assert!(snap.unit(2, 0).is_none());
    }

    #[test]
    fn ids_reach_the_channel_and_master_racks_and_bad_prefixes_are_rejected() {
        let (_mixer, ctl) = Mixer::new(2);
        let routing = FxRouting::new(&ctl);
        assert!(routing.set_parameter("ch0.fx1.mix", 0.4));
        assert_eq!(routing.channel_rack(0).unwrap().num_units(), 8);
        assert_eq!(routing.channel_rack(0).unwrap().unit(1).unwrap().mix(), 0.4);
        assert!(routing.set_parameter("master.fx2.enable", 1.0));
        assert!(routing.master_rack().unit(2).unwrap().is_enabled());
        assert!(
            !routing.set_parameter("ch2.fx1.mix", 0.4),
            "channel out of range"
        );
        assert!(!routing.set_parameter("chx.fx1.mix", 0.4));
        assert!(!routing.set_parameter(".fx1.mix", 0.4));
        assert!(!routing.set_parameter("master", 0.4));
    }
}
