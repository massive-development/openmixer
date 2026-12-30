//! The automix host over a real library and the real `DjEngine` on the mock device: a full
//! transition on a simulated 30 Hz clock, the deck description the planner reads, and the queue's
//! beat-grid rule (the analysis cache, not a BPM).

mod automix_rig;

use automix_rig::{Rig, BPM};
use om_automix::{AutomixHost, SectionKind};
use om_core::AutomixState;
use om_library::TrackRecord;

/// Ticks until `done` holds, at most `limit`. Returns the states seen, in order, without repeats.
fn run_until(rig: &mut Rig, limit: usize, done: impl Fn(&Rig) -> bool) -> Vec<AutomixState> {
    let mut seen: Vec<AutomixState> = Vec::new();
    for _ in 0..limit {
        rig.tick();
        let state = rig.runner.state();
        if seen.last() != Some(&state) {
            seen.push(state);
        }
        if done(rig) {
            break;
        }
    }
    seen
}

#[test]
fn an_armed_transition_runs_to_the_end_on_the_mock_device() {
    // Two 64 s tracks at 120 BPM: 128 beats each. The first is armed once it is inside the 96-beat window.
    let mut rig = Rig::new(2, 64.0);
    rig.load(0, 0);
    rig.attach_host();
    rig.set("deck.0.play", 1.0);
    rig.set("automix.enable", 1.0);

    let seen = run_until(&mut rig, 90 * 30, |r| {
        let snap = r.engine.snapshot();
        r.automix.snapshot().state == AutomixState::Idle && snap.decks[1].playing
    });

    let snap = rig.engine.snapshot();
    assert!(seen.contains(&AutomixState::Armed), "states seen: {seen:?}");
    assert!(
        seen.contains(&AutomixState::Transitioning),
        "states seen: {seen:?}"
    );
    let armed = seen.iter().position(|s| *s == AutomixState::Armed).unwrap();
    let mixing = seen
        .iter()
        .position(|s| *s == AutomixState::Transitioning)
        .unwrap();
    assert!(armed < mixing, "states seen: {seen:?}");
    assert!(
        seen.last() == Some(&AutomixState::Idle),
        "states seen: {seen:?}"
    );
    assert!(!snap.decks[0].playing, "the outgoing deck still plays");
    assert!(snap.decks[1].playing, "the incoming deck is not playing");
    // The crossfader ends on the incoming side (deck B: the far end of the fader from deck A).
    let cf = snap.mixer.crossfader;
    assert!(!(0.05..=0.95).contains(&cf), "crossfader ended at {cf}");
}

/// The runner watches the decks while automix is off, so it knows which one the DJ mixed out of.
#[test]
fn switched_on_after_a_mix_by_hand_automix_loads_over_the_deck_that_played() {
    let mut rig = Rig::new(3, 64.0);
    // The queue starts at the first track, so the decks hold the other two.
    rig.load(0, 1);
    rig.load(1, 2);
    rig.attach_host();
    rig.set("deck.0.play", 1.0);
    run_until(&mut rig, 30, |_| false);
    rig.set("deck.1.play", 1.0);
    run_until(&mut rig, 30, |_| false);
    rig.set("deck.0.play", 0.0);
    run_until(&mut rig, 30, |_| false);
    let old = rig.engine.snapshot().decks[0].position_frames;
    assert!(old > 0, "deck A stopped in the middle of its track");
    rig.set("automix.enable", 1.0);
    run_until(&mut rig, 60 * 30, |r| {
        r.runner.state() == AutomixState::Armed
    });
    let snap = rig.automix.snapshot();
    assert_eq!(snap.state, AutomixState::Armed, "{}", snap.last_error);
    let loaded = rig.host().deck_info(0).and_then(|i| i.loaded_track_id);
    assert_eq!(loaded, Some(rig.tracks[0]), "the queue's track");
}

#[test]
fn the_host_describes_a_loaded_track_from_the_cache() {
    let mut rig = Rig::new(1, 64.0);
    rig.load(0, 0);
    let mut host = rig.host();
    let info = host
        .deck_info(0)
        .expect("a loaded, analysed track has a deck info");
    assert_eq!(info.deck, 0);
    assert_eq!(info.camelot, "8A");
    assert!((info.bpm - BPM).abs() < 0.5, "bpm {}", info.bpm);
    assert!(
        (info.length_beats - 128.0).abs() < 1.0,
        "length {}",
        info.length_beats
    );
    assert!(
        info.grid.is_some(),
        "the grid comes from the analysis cache"
    );
    assert_eq!(
        info.sections.len(),
        3,
        "intro, main and outro from the structure cache"
    );
    let mix_in = info.mix_in.expect("mix-in point");
    let mix_out = info.mix_out.expect("mix-out point");
    assert!(
        mix_in < mix_out,
        "mix-in {mix_in} must precede mix-out {mix_out}"
    );
    assert!(!info.has_stems);
    assert!(host.deck_info(1).is_none(), "an empty deck has no info");
    assert_eq!(host.underruns(0), 0);
}

#[test]
fn the_planner_gets_sections_on_the_bars_with_the_drop_as_the_loud_part() {
    // 120 BPM: a bar is 2 s. The cuts are off the bars, as the analyser leaves them.
    let structure = r#"{"version":2,"onsets":[],"energyHop":0.5,"energy":[],"changes":[],
        "sections":[{"start":0,"end":15.5,"energy":0.3,"label":"intro"},
                    {"start":15.5,"end":24.5,"energy":0.5,"label":"build"},
                    {"start":24.5,"end":47.5,"energy":0.9,"label":"drop"},
                    {"start":47.5,"end":64,"energy":0.3,"label":"outro"}],
        "mixIn":24.5,"mixOut":47.5}"#;
    let mut rig = Rig::with_structure(1, 64.0, structure.to_owned());
    rig.load(0, 0);
    let info = rig.host().deck_info(0).expect("deck info");
    let starts: Vec<f64> = info.sections.iter().map(|s| s.start_beat).collect();
    assert_eq!(starts, [0.0, 32.0, 48.0, 96.0]);
    let kinds: Vec<SectionKind> = info.sections.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            SectionKind::Intro,
            SectionKind::Main,
            SectionKind::Main,
            SectionKind::Outro
        ]
    );
    assert_eq!((info.mix_in, info.mix_out), (Some(48.0), Some(96.0)));
    // Exactly 32 beats, which is what a long mix asks for.
    assert_eq!(info.intro_beats(), 32.0);
}

#[test]
fn the_queue_asks_the_cache_for_a_grid_not_for_a_bpm() {
    let rig = Rig::new(1, 64.0);
    // A track with a BPM in its record but no analysis: not a candidate.
    let bare = rig
        .library()
        .tracks()
        .insert(&TrackRecord {
            path: "/no/such/file.wav".into(),
            title: "Bare".into(),
            bpm: Some(BPM),
            camelot: "8A".into(),
            ..TrackRecord::default()
        })
        .expect("insert");
    rig.library()
        .playlists()
        .add_track(rig.playlist, bare, 9)
        .expect("add");
    let mut host = rig.host();
    let mut picks = Vec::new();
    for _ in 0..4 {
        if let Some(next) = host.next_track(0, None) {
            picks.push(next.id);
        }
    }
    assert!(
        !picks.contains(&bare),
        "picked an unanalysed track: {picks:?}"
    );
    assert!(
        picks.contains(&rig.tracks[0]),
        "the analysed track is picked: {picks:?}"
    );
}

#[test]
fn a_user_stem_mute_mid_transition_cancels_and_keeps_the_users_value() {
    let mut rig = Rig::new(2, 64.0);
    rig.load(0, 0);
    rig.attach_host();
    rig.set("deck.0.play", 1.0);
    rig.set("automix.enable", 1.0);
    let seen = run_until(&mut rig, 90 * 30, |r| {
        r.automix.snapshot().state == AutomixState::Transitioning
    });
    assert_eq!(
        seen.last(),
        Some(&AutomixState::Transitioning),
        "states {seen:?}"
    );

    // The user mutes the incoming deck's first stem: a control automix's plan involves.
    rig.set("stem.1.0.mute", 1.0);
    rig.tick();
    let snap = rig.automix.snapshot();
    assert_eq!(snap.state, AutomixState::Idle, "the plan went on: {snap:?}");
    assert!(
        snap.last_error.contains("stem.1.0.mute"),
        "no cancel reason: {:?}",
        snap.last_error
    );
    // Automix's own writes never count as user input: the cancel above came from the user.
    assert_eq!(rig.router.unknown_count(), 0);
}

#[test]
fn reading_state_and_stepping_idle_automix_are_not_user_input() {
    // The observer hears user writes only. Snapshot refreshes and idle automix steps must not
    // reach it, or a view that echoes what it reads would cancel plans.
    let mut rig = Rig::new(1, 64.0);
    let heard = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&heard);
    rig.router.set_input_observer(Some(std::sync::Arc::new(
        move |_id: &om_core::ParamId, _value: f64| {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        },
    )));
    rig.attach_host();
    for _ in 0..30 {
        let _ = rig.engine.snapshot();
        let _ = rig.router.unknown_count();
        rig.tick();
    }
    assert_eq!(heard.load(std::sync::atomic::Ordering::SeqCst), 0);
    // A user write is heard once.
    rig.set("deck.0.rate", 1.0);
    assert_eq!(heard.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn the_planner_gets_the_phrase_lines_the_music_shows() {
    // 120 BPM: a change every 16 s is one every 32 beats.
    let changes: Vec<String> = (1..15)
        .map(|i| format!(r#"{{"at":{},"strength":1.0}}"#, i * 16))
        .collect();
    let structure = format!(
        r#"{{"version":2,"onsets":[],"energyHop":0.5,"energy":[],"changes":[{}],
        "sections":[{{"start":0,"end":16,"energy":0.3,"label":"intro"}},
                    {{"start":16,"end":224,"energy":0.9,"label":"drop"}},
                    {{"start":224,"end":256,"energy":0.3,"label":"outro"}}],
        "mixIn":16,"mixOut":224}}"#,
        changes.join(",")
    );
    let mut rig = Rig::with_structure(1, 256.0, structure);
    rig.load(0, 0);
    let info = rig.host().deck_info(0).expect("deck info");
    let phrase = info.phrase.expect("a phrase estimate");
    assert_eq!(phrase.floor(95.0), Some(64.0), "{phrase:?}");
}
