//! The sync layer end to end on virtual decks: a hand-advanced clock, no audio.

use super::*;
use crate::grid::FixedTempoGrid;
use om_core::param_id::DeckParam;

const RATE: f64 = 44_100.0;

/// Stands in for an analysis grid: 3 beats per bar, tempo from a table.
struct MockGrid {
    bpm: f64,
    origin: i64,
}

impl BeatGrid for MockGrid {
    fn bpm(&self) -> f64 {
        self.bpm
    }
    fn beats_per_bar(&self) -> i32 {
        3
    }
    fn beat_at_frame(&self, f: i64) -> f64 {
        (f - self.origin) as f64 * self.bpm / (60.0 * RATE)
    }
    fn frame_at_beat(&self, b: f64) -> i64 {
        self.origin + (b * 60.0 * RATE / self.bpm).round() as i64
    }
}

/// Advances two virtual decks the way the audio thread would and lets Sync steer the follower.
struct Sim {
    decks: Vec<SyncDeckState>,
}

impl Sim {
    fn new() -> Self {
        Self {
            decks: vec![
                SyncDeckState {
                    position: 0,
                    rate: 1.0,
                    playing: true,
                },
                SyncDeckState {
                    position: 0,
                    rate: 1.0,
                    playing: true,
                },
            ],
        }
    }

    fn run(&mut self, sync: &Sync, seconds: f64) {
        let dt = 0.05;
        let mut t = 0.0;
        while t < seconds {
            let rates = sync.step(&self.decks);
            for (deck, rate) in self.decks.iter_mut().zip(rates) {
                if let Some(r) = rate {
                    deck.rate = r;
                }
                deck.position += (deck.rate * RATE * dt) as i64;
            }
            t += dt;
        }
    }
}

fn grid(bpm: f64, origin: i64) -> Arc<dyn BeatGrid> {
    Arc::new(MockGrid { bpm, origin })
}

#[test]
fn follower_converges_to_the_leaders_tempo_and_beat_phase() {
    let sync = Sync::new(2);
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(grid(126.0, 9000)));
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);

    let mut sim = Sim::new();
    assert!(sync.phase_error(&sim.decks, 1).abs() > 0.05);
    sim.run(&sync, 30.0);
    assert!((sim.decks[1].rate - 120.0 / 126.0).abs() < 0.01);
    assert!(sync.phase_error(&sim.decks, 1).abs() < 0.02);
}

#[test]
fn bar_mode_closes_whole_beat_offsets() {
    let sync = Sync::new(2);
    sync.set_grid(0, Some(grid(120.0, 0)));
    sync.set_grid(1, Some(grid(120.0, 22_050))); // one beat off
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync.set_mode(SyncMode::Bar);

    let mut sim = Sim::new();
    assert!((sync.phase_error(&sim.decks, 1).abs() - 1.0).abs() < 1e-6);
    sim.run(&sync, 40.0);
    assert!(sync.phase_error(&sim.decks, 1).abs() < 0.03);
}

#[test]
fn nothing_changes_when_sync_cannot_apply() {
    let sync = Sync::new(3);
    let mut sim = Sim::new();
    sim.decks.push(SyncDeckState::default());
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(100.0, RATE, 0))));
    sync.set_leader(Some(0));

    assert!(sync.step(&sim.decks)[1].is_none(), "not enabled");
    sync.set_enabled(1, true);
    sync.set_enabled(0, true);
    assert!(
        sync.step(&sim.decks)[0].is_none(),
        "leader never follows itself"
    );
    assert!(sync.step(&sim.decks)[1].is_some());
    sim.decks[0].playing = false;
    assert!(sync.step(&sim.decks)[1].is_none(), "leader stopped");
    sim.decks[0].playing = true;
    sync.set_grid(1, None);
    assert!(sync.step(&sim.decks)[1].is_none(), "no grid");
    assert_eq!(sync.phase_error(&sim.decks, 1), 0.0);
    sync.set_enabled(7, true); // out of range ignored
    assert!(!sync.is_enabled(7));
}

#[test]
fn a_stopped_follower_only_gets_the_tempo_match() {
    let sync = Sync::new(2);
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(100.0, RATE, 0))));
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    let mut sim = Sim::new();
    sim.decks[1].playing = false;
    sim.decks[1].position = 5000;
    let rate = sync.step(&sim.decks)[1].expect("tempo match");
    assert!((rate - 1.2).abs() < 1e-9);
}

#[test]
fn parameter_target_ids() {
    let sync = Sync::new(2);
    assert!(sync.set_parameter("leader", 0.0));
    assert_eq!(sync.leader(), Some(0));
    assert!(sync.set_parameter("1.sync", 1.0));
    assert!(sync.is_enabled(1));
    assert!(sync.set_parameter("1.sync", 0.0));
    assert!(!sync.is_enabled(1));
    assert!(sync.set_parameter("mode", 1.0));
    assert_eq!(sync.mode(), SyncMode::Bar);
    assert!(!sync.set_parameter("nope", 1.0));
    assert!(!sync.set_parameter("x.sync", 1.0));
}

#[test]
fn deck_integration_sets_follower_rate_through_apply() {
    let sync = Sync::new(2);
    assert!(sync.set_parameter("leader", 0.0));
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(96.0, RATE, 0))));
    sync.set_enabled(1, true);
    let (leader, _leader_audio) = Deck::new(1 << 12);
    let (follower, _follower_audio) = Deck::new(1 << 12);
    leader.play();
    leader.set_rate(1.0);
    sync.apply(&[Some(&leader), Some(&follower), None]);
    assert!((follower.rate() - 1.25).abs() < 1e-9);
    assert_eq!(leader.rate(), 1.0);
}

/// Two 4/4 decks: a leader at `lead` BPM and a follower at `follow`, offset by `origin` frames.
fn pair(lead: f64, follow: f64, origin: i64) -> Sync {
    let sync = Sync::new(2);
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(lead, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(follow, RATE, origin))));
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync
}

#[test]
fn saved_mode_values_keep_their_meaning() {
    for (value, mode) in [
        (-1.0, SyncMode::Beat),
        (0.0, SyncMode::Beat),
        (0.49, SyncMode::Beat),
        (0.5, SyncMode::Bar),
        (1.0, SyncMode::Bar),
        (2.0, SyncMode::Phrase),
        (3.0, SyncMode::Tempo),
        (127.0, SyncMode::Tempo),
        (f64::NAN, SyncMode::Beat),
    ] {
        assert_eq!(SyncMode::from_value(value), mode, "{value}");
    }
    for mode in SyncMode::ALL {
        assert_eq!(SyncMode::from_value(f64::from(mode.code())), mode);
    }
}

#[test]
fn tempo_only_never_nudges_the_phase() {
    let sync = pair(120.0, 126.0, 9000);
    sync.set_mode(SyncMode::Tempo);
    let mut sim = Sim::new();
    for _ in 0..200 {
        sim.run(&sync, 0.05);
        assert!((sim.decks[1].rate - 120.0 / 126.0).abs() < 1e-12);
    }
    assert_eq!(sync.phase_error(&sim.decks, 1), 0.0);
}

#[test]
fn half_and_double_followers_converge_on_the_beat_and_the_bar() {
    for (lead, follow, rate) in [(174.0, 86.0, 87.0 / 86.0), (86.0, 174.0, 172.0 / 174.0)] {
        for mode in [SyncMode::Beat, SyncMode::Bar] {
            let sync = pair(lead, follow, 9000);
            sync.set_mode(mode);
            let mut sim = Sim::new();
            assert!(
                sync.phase_error(&sim.decks, 1).abs() > 0.05,
                "{lead} {mode:?}"
            );
            sim.run(&sync, 60.0);
            assert!((sim.decks[1].rate - rate).abs() < 0.01, "{lead} {mode:?}");
            assert!(
                sync.phase_error(&sim.decks, 1).abs() < 0.03,
                "{lead} {mode:?}"
            );
        }
    }
}

#[test]
fn a_ride_through_the_switching_point_never_flips_a_playing_deck() {
    let sync = pair(130.0, 100.0, 0);
    let mut sim = Sim::new();
    sim.run(&sync, 1.0);
    let mut last = sim.decks[1].rate;
    for step in 0..60 {
        sim.decks[0].rate = 1.0 + f64::from(step) * 0.005;
        sim.run(&sync, 0.05);
        assert!((sim.decks[1].rate / last - 1.0).abs() < 0.1, "step {step}");
        last = sim.decks[1].rate;
    }
    assert!(last > 1.5, "still one to one: {last}");
}

#[test]
fn phrase_mode_measures_the_phrase_and_steers_within_the_bar() {
    let sync = pair(120.0, 120.0, 0);
    sync.set_mode(SyncMode::Phrase);
    let mut sim = Sim::new();
    let phrase = |first_beat| {
        Some(PhraseGrid {
            first_beat,
            beats: 16,
        })
    };
    sync.set_phrase(0, phrase(0.0));
    assert_eq!(sync.phase_error(&sim.decks, 1), 0.0, "one phrase: the bar");
    sync.set_phrase(1, phrase(4.0));
    assert!((sync.phase_error(&sim.decks, 1).abs() - 4.0).abs() < 1e-9);
    let matched = sim.decks[1].rate;
    sim.run(&sync, 30.0);
    assert_eq!(sim.decks[1].rate, matched, "a bar away: no slide");
    assert!((sync.phase_error(&sim.decks, 1).abs() - 4.0).abs() < 0.03);
    // Three tenths of a beat off the bar as well: only that part closes.
    sim.decks[1].position += (0.3 * 60.0 / 120.0 * RATE) as i64;
    sim.run(&sync, 60.0);
    assert!((sync.phase_error(&sim.decks, 1).abs() - 4.0).abs() < 0.03);
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    assert_eq!(sync.phrase(1), None, "a new grid drops the old phrase");
}

/// Two real decks under watch, both with a grid and both playing.
fn watched() -> (Sync, [Deck; 2]) {
    let sync = Sync::new(2);
    let decks = [Deck::new(1 << 12).0, Deck::new(1 << 12).0];
    for (d, deck) in decks.iter().enumerate() {
        sync.watch(d, deck.touches());
        sync.set_grid(d, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
        deck.play();
    }
    (sync, decks)
}

fn tick(sync: &Sync, decks: &[Deck; 2], seconds: f64) {
    sync.advance(seconds);
    sync.apply(&[Some(&decks[0]), Some(&decks[1])]);
}

#[test]
fn sync_survives_pause_jump_and_load_by_default() {
    let (sync, decks) = watched();
    sync.set_enabled(1, true);
    decks[1].pause();
    decks[1].seek(1000);
    decks[1].unload();
    tick(&sync, &decks, 0.03);
    assert!(sync.is_enabled(1));
}

#[test]
fn each_keep_setting_ends_sync_on_its_own_event_only() {
    type Event = fn(&Deck);
    let events: [(&str, Event); 3] = [
        ("keep.pause", |d| {
            // Paused and started again between two steps: still a pause.
            d.pause();
            d.play();
        }),
        ("keep.jump", |d| d.seek(1000)),
        ("keep.load", |d| d.unload()),
    ];
    for (id, _) in &events {
        for (event, act) in &events {
            let (sync, decks) = watched();
            assert!(sync.set_parameter(id, 0.0));
            sync.set_enabled(1, true);
            act(&decks[1]);
            tick(&sync, &decks, 0.03);
            assert_eq!(sync.is_enabled(1), id != event, "{id} off, {event}");
        }
    }
}

#[test]
fn a_press_after_the_event_wins() {
    let (sync, decks) = watched();
    sync.set_parameter("keep.jump", 0.0);
    decks[1].seek(1000);
    sync.set_enabled(1, true);
    decks[0].unload();
    sync.set_leader(Some(0));
    tick(&sync, &decks, 0.03);
    assert!(sync.is_enabled(1), "the jump came before the press");
    assert!(sync.is_leader_explicit(), "so did the load");
}

#[test]
fn a_leader_is_chosen_when_a_deck_wants_sync() {
    let (sync, decks) = watched();
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), None, "nobody asked");
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(0));
    assert!(!sync.is_leader_explicit());
}

#[test]
fn a_deck_in_hand_is_not_chosen_until_it_is_let_go() {
    let (sync, decks) = watched();
    sync.set_enabled(1, true);
    decks[0].set_deck_param(&DeckParam::Rate, 1.02);
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), None);
    tick(&sync, &decks, 1.1);
    assert_eq!(sync.leader(), Some(0));
    decks[0].set_deck_param(&DeckParam::Rate, 1.04);
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(0), "riding the leader's tempo keeps it");
    assert!((decks[1].rate() - 1.04).abs() < 1e-9);
}

#[test]
fn an_explicit_leader_outlasts_a_stop_and_a_touch_but_not_its_track() {
    let (sync, decks) = watched();
    sync.set_enabled(0, true);
    sync.set_enabled(1, true);
    sync.set_leader(Some(0));
    decks[0].seek(500);
    decks[0].pause();
    tick(&sync, &decks, 5.0);
    tick(&sync, &decks, 5.0);
    assert_eq!(sync.leader(), Some(0));
    decks[0].unload();
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(1), "the deck still playing takes over");
}

#[test]
fn a_chosen_leader_that_stops_hands_over_once() {
    let (sync, decks) = watched();
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    decks[0].pause();
    tick(&sync, &decks, 0.5);
    assert_eq!(sync.leader(), Some(0), "a cue stutter");
    tick(&sync, &decks, 1.0);
    assert_eq!(sync.leader(), Some(1));
    let on_air = decks[1].rate();
    decks[0].set_rate(1.3);
    decks[0].play();
    for _ in 0..100 {
        tick(&sync, &decks, 0.03);
        assert_eq!(sync.leader(), Some(1));
    }
    assert_eq!(decks[1].rate(), on_air, "a restarted deck moves nobody");
}
