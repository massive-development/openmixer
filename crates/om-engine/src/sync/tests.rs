//! The sync layer end to end on virtual decks: a hand-advanced clock, no audio.

use super::state::DeckAction;
use super::*;
use crate::deck::DeckAudio;
use crate::deck_control::DeckControl;
use crate::grid::FixedTempoGrid;
use crate::quantizer::Loop;
use om_core::param_id::DeckParam;
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::Path;
use std::time::Duration;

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
                    looping: false,
                    ..SyncDeckState::default()
                },
                SyncDeckState {
                    position: 0,
                    rate: 1.0,
                    playing: true,
                    looping: false,
                    ..SyncDeckState::default()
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

    /// Runs using the full plan, applying one-step playhead realignments too.
    fn run_planned(&mut self, sync: &Sync, seconds: f64) {
        let dt = 0.05;
        let mut t = 0.0;
        while t < seconds {
            let actions = sync.plan(&self.decks);
            for (deck, action) in self.decks.iter_mut().zip(actions) {
                if let DeckAction::Follow(action) = action {
                    deck.rate = action.rate;
                    if let Some(frame) = action.realign_to_frame {
                        deck.position = frame;
                    }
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
    assert!(
        (follower.rate() - 1.0).abs() < 1e-9,
        "the fader is untouched"
    );
    assert!((follower.effective_rate() - 1.25).abs() < 1e-9);
    assert_eq!(leader.rate(), 1.0);
    assert!((leader.effective_rate() - 1.0).abs() < 1e-9);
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
fn phrase_mode_moves_a_deck_to_the_phrase_in_one_step() {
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

    let actions = sync.plan(&sim.decks);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    assert_eq!(
        action.rate, matched,
        "a jump closes the phrase, not a slide"
    );
    let target = sim.decks[1].position + 88_200; // four beats at 120 BPM, 44.1 kHz
    assert_eq!(action.realign_to_frame, Some(target));

    // Applying the pull and letting the control timer see it locks the phrase.
    sim.decks[1].position = target;
    sim.run_planned(&sync, 0.05);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::Locked);

    // A sub-beat error within the bar is closed by the quick temporary correction.
    sim.decks[1].position += (0.3 * 60.0 / 120.0 * RATE) as i64;
    assert!(sync.phase_error(&sim.decks, 1).abs() > 0.05);
    sim.run_planned(&sync, 2.0);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);

    // A deck in a loop cannot be jumped outside it to reach the phrase.
    sync.set_phrase(1, phrase(4.0));
    sim.decks[1].looping = true;
    sim.decks[1].position = 0;
    let actions = sync.plan(&sim.decks);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    assert_eq!(action.realign_to_frame, None, "no playhead jump in a loop");
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::TempoMatched);

    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    assert_eq!(sync.phrase(1), None, "a new grid drops the old phrase");
}

/// Two real decks under watch, both with a grid and both playing.
fn watched_with(leader_origin: i64, follower_origin: i64) -> (Sync, [Deck; 2]) {
    let sync = Sync::new(2);
    let decks = [Deck::new(1 << 12).0, Deck::new(1 << 12).0];
    for (d, deck) in decks.iter().enumerate() {
        sync.watch(d, deck.touches());
        let origin = if d == 0 {
            leader_origin
        } else {
            follower_origin
        };
        sync.set_grid(d, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, origin))));
        deck.play();
    }
    (sync, decks)
}

fn watched() -> (Sync, [Deck; 2]) {
    watched_with(0, 0)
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
    assert!((decks[1].rate() - 1.0).abs() < 1e-9, "follower fader kept");
    assert!((decks[1].effective_rate() - 1.04).abs() < 1e-9);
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
    let on_air = decks[1].effective_rate();
    decks[0].set_rate(1.3);
    decks[0].play();
    for _ in 0..100 {
        tick(&sync, &decks, 0.03);
        assert_eq!(sync.leader(), Some(1));
    }
    assert_eq!(
        decks[1].effective_rate(),
        on_air,
        "a restarted deck moves nobody"
    );
}

#[test]
fn phase_lock_closes_a_beat_in_seconds_with_more_than_the_old_five_percent() {
    let sync = pair(120.0, 120.0, 22_050); // follower one beat behind
    sync.set_mode(SyncMode::Bar);
    let mut sim = Sim::new();
    let dt = 0.05;
    let mut max_nudge = 0.0_f64;
    let mut ticks = 0;
    while ticks < 100 {
        let rates = sync.step(&sim.decks);
        if let Some(rate) = rates[1] {
            max_nudge = max_nudge.max((rate - 1.0).abs());
            sim.decks[1].rate = rate;
        }
        for deck in &mut sim.decks {
            deck.position += (deck.rate * RATE * dt) as i64;
        }
        ticks += 1;
        if sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE {
            break;
        }
    }
    assert!(max_nudge > 0.05, "a quicker correction than the old 5% cap");
    assert!(
        (max_nudge - MAX_NUDGE).abs() < 1e-12,
        "a one-beat error asks for the full 20% correction"
    );
    assert!(ticks < 80, "closed within 4 s, took {} ticks", ticks);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::Locked);
}

#[test]
fn phase_correction_magnitude_is_gain_times_error_capped_at_max_nudge() {
    for error in [0.02, 0.1, 0.25, 1.0] {
        let origin = (error * 60.0 / 120.0 * RATE) as i64;
        let sync = pair(120.0, 120.0, origin);
        sync.set_mode(SyncMode::Bar);
        let sim = Sim::new();
        let actions = sync.plan(&sim.decks);
        let DeckAction::Follow(action) = actions[1] else {
            panic!("expected the follower to act at error {error}");
        };
        let expected = 1.0 + (PHASE_GAIN * error).clamp(-MAX_NUDGE, MAX_NUDGE);
        assert!(
            (action.rate - expected).abs() < 1e-9,
            "error {error}: rate {} expected {expected}",
            action.rate
        );
    }
}

#[test]
fn apply_keeps_the_tempo_fader_and_releases_the_correction_when_sync_turns_off() {
    let sync = Sync::new(2);
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(126.0, RATE, 0))));
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    let (leader, _leader_audio) = Deck::new(1 << 12);
    let (follower, _follower_audio) = Deck::new(1 << 12);
    leader.play();
    follower.play();
    follower.set_rate(1.05);
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert!((follower.rate() - 1.05).abs() < 1e-12);
    assert!((follower.effective_rate() - 120.0 / 126.0).abs() < 1e-9);

    leader.set_rate(1.04);
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert!((follower.rate() - 1.05).abs() < 1e-12, "fader still kept");
    assert!((follower.effective_rate() - 1.04 * 120.0 / 126.0).abs() < 1e-9);

    sync.set_enabled(1, false);
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert!((follower.effective_rate() - 1.05).abs() < 1e-12);
}

#[test]
fn sync_state_moves_from_off_and_armed_to_locked_and_tempo_matched() {
    let sync = Sync::new(2);
    let mut sim = Sim::new();
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::Off);
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    assert_eq!(
        sync.sync_state(&sim.decks, 1),
        SyncState::Armed,
        "no grids yet"
    );
    sync.set_grid(0, Some(grid(120.0, 0)));
    sync.set_grid(1, Some(grid(126.0, 9000)));
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::TempoMatched);
    sim.run(&sync, 5.0);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::Locked);
    sync.set_mode(SyncMode::Tempo);
    assert_eq!(
        sync.sync_state(&sim.decks, 1),
        SyncState::TempoMatched,
        "tempo-only never locks phase"
    );
    sync.set_enabled(1, false);
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::Off);
}

#[test]
fn a_jump_waits_for_the_handling_hold_then_aligns_quickly() {
    let (sync, decks) = watched_with(0, 22_050); // one beat behind on the bar
    sync.set_mode(SyncMode::Tempo);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03); // consumes the enable trigger in tempo-only mode
    sync.set_mode(SyncMode::Bar);

    decks[1].seek(1000);
    tick(&sync, &decks, 0.03);
    assert!(
        (decks[1].effective_rate() - 1.0).abs() < 1e-9,
        "phase is held while the deck is in the user's hands"
    );
    tick(&sync, &decks, 1.1);
    assert!(
        decks[1].effective_rate() > 1.0,
        "after the handling hold the follower is nudged quickly"
    );
}

#[test]
fn a_grid_arriving_or_play_being_pressed_aligns_without_waiting_out_handling() {
    // A grid arriving on a handled deck triggers the alignment.
    let (sync, decks) = watched_with(0, 0);
    sync.set_mode(SyncMode::Tempo);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    sync.set_mode(SyncMode::Bar);
    sync.set_grid(1, None);
    decks[1].seek(1000);
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 22_050))));
    tick(&sync, &decks, 0.03);
    assert!(
        decks[1].effective_rate() > 1.0,
        "grid ready on load aligns despite handling"
    );

    // Pressing play on a handled deck triggers the alignment too.
    let (sync, decks) = watched_with(0, 22_050);
    sync.set_mode(SyncMode::Tempo);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03); // consume the enable trigger
    sync.set_mode(SyncMode::Bar);
    decks[1].pause();
    decks[1].seek(1000);
    tick(&sync, &decks, 0.03); // the jump is now handled, deck stopped
    assert!((decks[1].effective_rate() - 1.0).abs() < 1e-9);
    decks[1].play();
    tick(&sync, &decks, 0.03);
    assert!(
        decks[1].effective_rate() > 1.0,
        "pressing play aligns despite the fresh handling hold"
    );
}

#[test]
fn a_loop_wrap_off_the_beat_is_pulled_back_quickly() {
    let sync = pair(120.0, 120.0, 0);
    sync.set_mode(SyncMode::Beat);
    let mut sim = Sim::new();
    sim.run(&sync, 1.0);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);
    let beat_frames = (60.0 / 120.0 * RATE) as i64;
    sim.decks[1].position += (0.3 * beat_frames as f64) as i64;
    assert!(sync.phase_error(&sim.decks, 1).abs() > 0.1);
    sim.run(&sync, 2.0);
    assert!(sync.phase_error(&sim.decks, 1).abs() < LOCK_TOLERANCE);
}

#[test]
fn a_leader_jump_holds_followers_until_the_leader_is_let_go() {
    let (sync, decks) = watched_with(0, 22_050);
    sync.set_mode(SyncMode::Tempo);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    sync.set_mode(SyncMode::Bar);

    decks[0].seek(1000);
    tick(&sync, &decks, 0.03);
    assert!(
        (decks[1].effective_rate() - 1.0).abs() < 1e-9,
        "followers do not chase a leader whose playhead is moving"
    );
    tick(&sync, &decks, 1.1);
    assert!(decks[1].effective_rate() > 1.0);
}

#[test]
fn a_new_leader_replaces_the_correction_without_touching_the_fader() {
    let sync = Sync::new(3);
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(100.0, RATE, 0))));
    sync.set_grid(2, Some(Arc::new(FixedTempoGrid::new(90.0, RATE, 0))));
    let decks = [
        Deck::new(1 << 12).0,
        Deck::new(1 << 12).0,
        Deck::new(1 << 12).0,
    ];
    for deck in &decks {
        deck.play();
    }
    decks[1].set_rate(1.03);
    sync.set_enabled(1, true);
    sync.set_leader(Some(0));
    sync.apply(&[Some(&decks[0]), Some(&decks[1]), Some(&decks[2])]);
    assert!((decks[1].rate() - 1.03).abs() < 1e-12);
    assert!((decks[1].effective_rate() - 1.2).abs() < 1e-9);

    sync.set_leader(Some(2));
    sync.apply(&[Some(&decks[0]), Some(&decks[1]), Some(&decks[2])]);
    assert!((decks[1].rate() - 1.03).abs() < 1e-12);
    assert!((decks[1].effective_rate() - 0.9).abs() < 1e-9);
}

#[test]
fn slip_ghost_uses_the_synced_effective_rate_and_keeps_the_fader() {
    let (_dir, path) = real_track();
    let (follower_deck, _follower_audio) = loaded_deck(&path);
    let sync = Arc::new(Sync::new(2));
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(100.0, RATE, 0))));
    let leader = Arc::new(Deck::new(1 << 12).0);
    let follower = Arc::new(follower_deck);
    leader.play();
    follower.play();
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert!((follower.rate() - 1.0).abs() < 1e-12);
    assert!((follower.effective_rate() - 1.2).abs() < 1e-9);

    let control = DeckControl::new(Arc::clone(&follower), Arc::clone(&sync), 1);
    control.set_slip(true);
    control.tick(1.0);
    control.set_slip(false);
    let expected = (follower.effective_rate() * follower.file_sample_rate()) as i64;
    assert_eq!(
        follower.pending_target(),
        expected,
        "slip resumed at the corrected rate, not the fader rate"
    );
    assert!((follower.rate() - 1.0).abs() < 1e-12, "fader kept");
}

#[test]
fn a_play_trigger_on_a_leader_does_not_survive_demotion() {
    let (sync, decks) = watched_with(0, 22_050);
    sync.set_mode(SyncMode::Bar);
    sync.set_leader(Some(0));
    sync.set_enabled(0, true);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);

    // Handling on deck 0, with a fresh play press while it leads.
    decks[0].pause();
    decks[0].seek(1000);
    decks[0].play();
    tick(&sync, &decks, 0.03);
    sync.set_leader(Some(1));
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(1));
    assert!(
        (decks[0].effective_rate() - 1.0).abs() < 1e-9,
        "demoted leader waits for the handling hold, got {}",
        decks[0].effective_rate()
    );
    tick(&sync, &decks, 1.1);
    assert!(
        (decks[0].effective_rate() - 1.0).abs() > 1e-6,
        "after the hold the new follower aligns"
    );
}

#[test]
fn a_seek_during_alignment_clears_the_trigger_and_holds_phase() {
    let (sync, decks) = watched_with(0, 22_050);
    sync.set_mode(SyncMode::Bar);
    sync.set_leader(Some(0));
    decks[1].seek(1000);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert!(
        decks[1].effective_rate() > 1.0,
        "the enable trigger aligns despite the fresh handling hold"
    );

    decks[1].seek(2000);
    tick(&sync, &decks, 0.03);
    assert!(
        (decks[1].effective_rate() - 1.0).abs() < 1e-9,
        "a new seek clears the trigger and holds phase"
    );
}

#[test]
fn loading_with_keep_load_off_clears_the_trigger_and_releases_sync() {
    let (sync, decks) = watched_with(0, 22_050);
    sync.set_mode(SyncMode::Bar);
    sync.set_parameter("keep.load", 0.0);
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert!(
        (decks[1].effective_rate() - 1.0).abs() > 1e-6,
        "enable trigger corrects phase"
    );

    decks[1].unload();
    tick(&sync, &decks, 0.03);
    assert!(!sync.is_enabled(1));
    assert!(
        (decks[1].effective_rate() - decks[1].rate()).abs() < 1e-12,
        "keep-load off releases the sync correction"
    );
}

#[test]
fn phrase_realignment_skips_targets_before_the_start_and_past_the_end() {
    let phrase = |first_beat| {
        Some(PhraseGrid {
            first_beat,
            beats: 16,
        })
    };

    // Start: the nearest phrase target is beat -4, before frame 0. Once both decks have played
    // four beats, the same phase offset maps to frame 0 inside the track.
    let sync = pair(120.0, 120.0, 0);
    sync.set_mode(SyncMode::Phrase);
    sync.set_phrase(0, phrase(4.0));
    sync.set_phrase(1, phrase(0.0));
    let mut sim = Sim::new();
    for deck in &mut sim.decks {
        deck.length_frames = 352_800;
    }
    let actions = sync.plan(&sim.decks);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    assert_eq!(action.realign_to_frame, None, "no negative jump");
    let beat4 = 88_200;
    sim.decks[0].position = beat4;
    sim.decks[1].position = beat4;
    sync.advance(0.05);
    let actions = sync.plan(&sim.decks);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    let target = action.realign_to_frame.expect("in-range target");
    assert!((0..sim.decks[1].length_frames).contains(&target));
    assert_eq!(target, 0);

    // End: the nearest phrase target is past the end of the track, so no jump is issued.
    let sync = pair(120.0, 120.0, 0);
    sync.set_mode(SyncMode::Phrase);
    sync.set_phrase(0, phrase(0.0));
    sync.set_phrase(1, phrase(4.0));
    let mut sim = Sim::new();
    for deck in &mut sim.decks {
        deck.length_frames = 264_600; // 12 beats
        deck.position = 220_500; // beat 10; target beat 14 is past the end
    }
    let actions = sync.plan(&sim.decks);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    assert_eq!(action.realign_to_frame, None, "no jump past the track end");
    assert!(
        (action.rate - 1.0).abs() < 1e-9,
        "bar steering falls back to base"
    );
    assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::TempoMatched);
}

fn loaded_deck(path: &Path) -> (Deck, DeckAudio) {
    let (deck, mut audio) = Deck::new(1 << 12);
    audio.prepare(RATE, 64);
    deck.load(path).expect("load");
    let (mut l, mut r) = ([0.0_f32; 64], [0.0_f32; 64]);
    assert!(
        wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
            audio.render_stereo(&mut l, &mut r);
            deck.handshake_settled() && deck.buffered_frames() >= 1024
        }),
        "the deck did not buffer"
    );
    (deck, audio)
}

fn real_track() -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new("om_sync_realign");
    let path = dir.file("track.wav");
    let frames = 4 * RATE as usize;
    write_float_wav(&path, 2, RATE as u32, &vec![0.0_f32; frames * 2]);
    (dir, path)
}

#[test]
fn real_deck_realign_is_not_reissued_while_pending_and_lands() {
    let (_dir, path) = real_track();
    let sync = Sync::new(2);
    let (leader, _leader_audio) = loaded_deck(&path);
    let (follower, mut follower_audio) = loaded_deck(&path);
    sync.watch(0, leader.touches());
    sync.watch(1, follower.touches());
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_phrase(
        0,
        Some(PhraseGrid {
            first_beat: 0.0,
            beats: 16,
        }),
    );
    sync.set_phrase(
        1,
        Some(PhraseGrid {
            first_beat: 4.0,
            beats: 16,
        }),
    );
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync.set_mode(SyncMode::Phrase);
    leader.play();
    follower.play();
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert!(follower.reposition_pending());
    assert_eq!(follower.pending_target(), 88_200);
    let requested = follower.reposition_count();

    sync.advance(0.2);
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert_eq!(
        follower.reposition_count(),
        requested,
        "a pending reposition is not issued again"
    );

    let (mut l, mut r) = ([0.0_f32; 64], [0.0_f32; 64]);
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        follower_audio.render_stereo(&mut l, &mut r);
        !follower.reposition_pending() && follower.position_frames() >= 88_200
    }));
    assert!(follower.position_frames() < 88_200 + 512);
}

#[test]
fn realign_stays_in_an_active_loop_and_refuses_a_loop_race() {
    let (_dir, path) = real_track();
    let follower = loaded_deck(&path).0;
    let leader = Deck::new(1 << 12).0;
    leader.play();
    follower.play();
    let sync = Sync::new(2);
    sync.watch(0, leader.touches());
    sync.watch(1, follower.touches());
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_phrase(
        0,
        Some(PhraseGrid {
            first_beat: 0.0,
            beats: 16,
        }),
    );
    sync.set_phrase(
        1,
        Some(PhraseGrid {
            first_beat: 4.0,
            beats: 16,
        }),
    );
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync.set_mode(SyncMode::Phrase);
    let beat_loop = Loop {
        start: 1000,
        end: 5000,
    };
    assert!(follower.set_loop(beat_loop));
    let requested = follower.reposition_count();
    sync.apply(&[Some(&leader), Some(&follower)]);
    assert_eq!(
        follower.reposition_count(),
        requested,
        "a looping deck is not repositioned for the phrase"
    );
    assert!(follower.is_looping());

    // Race: the plan saw no loop and asked for a phrase jump; the loop is enabled before the
    // reposition is applied. The alignment is refused and the loop stays active.
    follower.exit_loop();
    let states = [
        SyncDeckState {
            position: leader.position_frames(),
            rate: leader.effective_rate(),
            playing: true,
            looping: false,
            loop_frames: 0,
            length_frames: leader.length_frames(),
            reposition_pending: false,
            external_clock: false,
        },
        SyncDeckState {
            position: follower.position_frames(),
            rate: follower.effective_rate(),
            playing: true,
            looping: false,
            loop_frames: 0,
            length_frames: follower.length_frames(),
            reposition_pending: false,
            external_clock: false,
        },
    ];
    let actions = sync.plan(&states);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    let target = action.realign_to_frame.expect("state asked for a jump");
    assert!(follower.set_loop(beat_loop));
    let revision = follower.control_revision();
    assert!(!follower.realign_at(target, revision));
    assert_eq!(follower.reposition_count(), requested);
    assert!(follower.is_looping(), "the loop is not exited");
}

fn phrase_pair_for_realign(path: &Path) -> (Sync, Deck, Deck) {
    let follower = loaded_deck(path).0;
    let leader = Deck::new(1 << 12).0;
    leader.play();
    follower.play();
    let sync = Sync::new(2);
    sync.watch(0, leader.touches());
    sync.watch(1, follower.touches());
    sync.set_grid(0, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_grid(1, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    sync.set_phrase(
        0,
        Some(PhraseGrid {
            first_beat: 0.0,
            beats: 16,
        }),
    );
    sync.set_phrase(
        1,
        Some(PhraseGrid {
            first_beat: 4.0,
            beats: 16,
        }),
    );
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    sync.set_mode(SyncMode::Phrase);
    (sync, leader, follower)
}

#[test]
fn a_user_seek_between_plan_and_apply_is_not_overwritten() {
    let (_dir, path) = real_track();
    let (sync, leader, follower) = phrase_pair_for_realign(&path);
    let pairs = [Some(&leader), Some(&follower)];
    let (states, revisions) = sync.collect_states(&pairs);
    let actions = sync.plan(&states);
    let DeckAction::Follow(action) = actions[1] else {
        panic!("expected the follower to act");
    };
    let target = action.realign_to_frame.expect("plan asks for a jump");
    let revision = revisions[1].expect("follower revision");
    let requested = follower.reposition_count();
    follower.seek(1234);
    let sought = follower.reposition_count();
    assert_eq!(sought, requested + 1);
    assert!(
        !follower.realign_at(target, revision),
        "a stale sync revision cannot claim a reposition after the user seek"
    );
    assert_eq!(follower.pending_target(), 1234);
    sync.apply_actions(&pairs, &revisions, actions);
    assert_eq!(
        follower.reposition_count(),
        sought,
        "stale sync realignment does not issue a second reposition"
    );
    assert_eq!(
        follower.pending_target(),
        1234,
        "the user seek target is kept"
    );
}

#[test]
fn a_load_between_plan_and_apply_is_not_overwritten() {
    let (_dir, path) = real_track();
    let (sync, leader, follower) = phrase_pair_for_realign(&path);
    let pairs = [Some(&leader), Some(&follower)];
    let (states, revisions) = sync.collect_states(&pairs);
    let actions = sync.plan(&states);
    let requested = follower.reposition_count();
    follower.load(&path).expect("reload");
    let loaded = follower.reposition_count();
    assert_eq!(loaded, requested + 1);
    sync.apply_actions(&pairs, &revisions, actions);
    assert_eq!(
        follower.reposition_count(),
        loaded,
        "stale sync realignment does not overwrite the load reposition"
    );
    assert_eq!(follower.pending_target(), 0, "the load target is kept");
}

#[test]
fn a_turntable_deck_is_never_made_a_follower() {
    let (sync, decks) = watched();
    decks[1].set_externally_clocked(true);
    decks[1].set_rate(1.03);
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert!((decks[1].effective_rate() - 1.03).abs() < 1e-9);
}

#[test]
fn a_following_deck_is_released_when_a_turntable_takes_it_over() {
    let (sync, decks) = watched();
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    decks[0].set_rate(1.05);
    tick(&sync, &decks, 1.5);
    assert!((decks[1].effective_rate() - 1.05).abs() < 0.3, "following");
    assert!((decks[1].effective_rate() - 1.0).abs() > 1e-6);
    decks[1].set_externally_clocked(true);
    tick(&sync, &decks, 0.03);
    assert!((decks[1].effective_rate() - 1.0).abs() < 1e-9);
}

#[test]
fn a_turntable_deck_leads_although_its_rate_keeps_moving() {
    let (sync, decks) = watched();
    decks[0].set_externally_clocked(true);
    sync.set_enabled(1, true);
    decks[0].set_deck_param(&DeckParam::Rate, 1.04);
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(0), "a platter move is not handling");
    decks[0].set_deck_param(&DeckParam::Rate, 1.06);
    tick(&sync, &decks, 0.03);
    assert!((decks[1].effective_rate() - 1.06).abs() < 0.3);
}

#[test]
fn a_turntable_deck_with_sync_on_still_leads_a_running_one() {
    let (sync, decks) = watched();
    decks[1].set_externally_clocked(true);
    sync.set_enabled(0, true);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert_eq!(sync.leader(), Some(1));
}

/// A grid at 120 BPM for the first ten seconds and 150 BPM from there.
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
        let seconds = frame as f64 / RATE;
        (seconds.min(10.0) * 120.0 + (seconds - 10.0).max(0.0) * 150.0) / 60.0
    }
    fn frame_at_beat(&self, beat: f64) -> i64 {
        let seconds = if beat < 20.0 {
            beat / 2.0
        } else {
            10.0 + (beat - 20.0) / 2.5
        };
        (seconds * RATE).round() as i64
    }
}

#[test]
fn a_follower_matches_the_tempo_at_the_leaders_playhead() {
    let sync = pair(120.0, 150.0, 0);
    sync.set_grid(0, Some(Arc::new(StepGrid)));
    sync.set_enabled(1, true);
    sync.set_mode(SyncMode::Tempo);
    let mut sim = Sim::new();
    let rate = |sim: &Sim| sync.step(&sim.decks)[1].expect("follows");
    assert!((rate(&sim) - 120.0 / 150.0).abs() < 1e-9);
    sim.decks[0].position = 500_000;
    assert!((rate(&sim) - 1.0).abs() < 1e-9);
}

#[test]
fn a_loop_shorter_than_half_a_beat_is_not_chased_for_phase() {
    for looped in [0, 1] {
        let sync = pair(120.0, 120.0, 5_000);
        let mut sim = Sim::new();
        let nudged = sync.step(&sim.decks)[1].expect("follows");
        assert!((nudged - 1.0).abs() > 0.01, "{nudged}");
        // A quarter beat at 120 BPM.
        sim.decks[looped].looping = true;
        sim.decks[looped].loop_frames = 5_512;
        assert_eq!(sync.step(&sim.decks)[1], Some(1.0), "deck {looped}");
        assert_eq!(sync.sync_state(&sim.decks, 1), SyncState::TempoMatched);
        // Half a beat is held as before.
        sim.decks[looped].loop_frames = 11_025;
        assert_ne!(sync.step(&sim.decks)[1], Some(1.0), "deck {looped}");
    }
}

#[test]
fn a_leader_that_stops_leaves_the_follower_on_tempo_without_the_nudge() {
    let (sync, decks) = watched_with(0, 5_000);
    sync.set_enabled(1, true);
    tick(&sync, &decks, 0.03);
    assert!(
        (decks[1].effective_rate() - 1.0).abs() > 0.01,
        "a nudge is running"
    );
    decks[0].pause();
    for seconds in [0.03, 1.5, 0.03] {
        tick(&sync, &decks, seconds);
        assert!((decks[1].effective_rate() - 1.0).abs() < 1e-9);
    }
}
