use om_dvs::DvsAction::{SeekSeconds, SetPlaying, SetRate, SetReverse, Thru};
use om_dvs::{DvsAction, DvsController, DvsMode, DvsReading, SignalState};

const DT: f64 = 0.01;

fn reading(speed: f64, position: f64) -> DvsReading {
    DvsReading {
        speed,
        position_seconds: position,
        remaining_seconds: 900.0 - position,
        locked: true,
        ..DvsReading::default()
    }
}

fn controller(mode: DvsMode) -> DvsController {
    DvsController::new(1, mode, 900.0).unwrap()
}

/// A single rate change, to the precision of the arithmetic.
fn assert_rate(actions: Vec<DvsAction>, rate: f64) {
    assert!(
        matches!(actions[..], [SetRate(r)] if (r - rate).abs() < 1e-9),
        "{actions:?}"
    );
}

fn actions(c: &mut DvsController, r: DvsReading, deck: f64) -> Vec<DvsAction> {
    let update = c.update(&r, deck, DT);
    assert_eq!(update.deck, 1);
    update.actions.as_slice().to_vec()
}

#[test]
fn absolute_seeks_needle_drops_and_nudges_drift() {
    let mut c = controller(DvsMode::Absolute);
    assert_eq!(
        actions(&mut c, reading(1.0, 100.0), 0.0),
        [SetRate(1.0), SeekSeconds(100.0), SetPlaying(true)]
    );
    assert_eq!(c.remaining_seconds(), 800.0);
    // Jitter and small drift are ignored.
    assert_eq!(actions(&mut c, reading(1.001, 100.01), 100.0), []);
    // A deck behind the needle speeds up, without seeking.
    assert_rate(actions(&mut c, reading(1.0, 100.1), 100.0), 1.2);
    assert_eq!(actions(&mut c, reading(1.0, 100.1), 100.1), [SetRate(1.0)]);
    // The nudge is bounded.
    assert_eq!(actions(&mut c, reading(1.0, 100.4), 100.0), [SetRate(1.25)]);
    // A needle drop seeks at once.
    assert_eq!(
        actions(&mut c, reading(1.0, 400.0), 100.0),
        [SetRate(1.0), SeekSeconds(400.0)]
    );
}

#[test]
fn backwards_plays_in_reverse_and_nudges_the_right_way() {
    let mut c = controller(DvsMode::Absolute);
    actions(&mut c, reading(1.0, 100.0), 100.0);
    assert_eq!(
        actions(&mut c, reading(-2.0, 99.99), 100.0),
        [SetReverse(true), SetRate(2.0),]
    );
    // Behind in the direction of travel (needle further back): faster.
    assert_rate(actions(&mut c, reading(-2.0, 99.9), 100.0), 2.2);
    assert_eq!(
        actions(&mut c, reading(1.0, 99.9), 99.9),
        [SetReverse(false), SetRate(1.0)]
    );
}

#[test]
fn absolute_aims_ahead_of_the_needle_by_the_latency() {
    let mut c = controller(DvsMode::Absolute);
    c.set_latency(0.6);
    // Clamped to 0.5 s of lead, ten times that at 2x backwards would be 1 s of travel.
    assert_eq!(
        actions(&mut c, reading(1.0, 100.0), 0.0),
        [SetRate(1.0), SeekSeconds(100.5), SetPlaying(true)]
    );
    c.set_latency(f64::NAN);
    assert_eq!(
        actions(&mut c, reading(-2.0, 200.0), 0.0),
        [SetReverse(true), SetRate(2.0), SeekSeconds(199.0)]
    );
}

#[test]
fn lost_signal_pauses_and_clears_reverse() {
    let mut c = controller(DvsMode::Absolute);
    actions(&mut c, reading(1.0, 100.0), 100.0);
    actions(&mut c, reading(-1.0, 100.0), 100.0);
    let lost = DvsReading::default();
    assert_eq!(
        actions(&mut c, lost, 99.8),
        [SetPlaying(false), SetReverse(false)]
    );
    assert_eq!(actions(&mut c, lost, 99.8), []);
}

#[test]
fn no_signal_never_read_leaves_the_deck_alone() {
    for mode in [DvsMode::Absolute, DvsMode::Relative] {
        let mut c = controller(mode);
        assert_eq!(actions(&mut c, DvsReading::default(), 5.0), []);
    }
}

#[test]
fn relative_accumulates_from_the_deck_position() {
    let mut c = controller(DvsMode::Relative);
    assert_eq!(
        actions(&mut c, reading(1.0, 700.0), 30.0),
        [SetRate(1.0), SetPlaying(true)]
    );
    assert_eq!(c.relative_position(), Some(30.0));
    // Needle drops do not move the track.
    assert_eq!(actions(&mut c, reading(1.0, 5.0), 30.01), []);
    assert!((c.relative_position().unwrap() - 30.01).abs() < 1e-9);
    // A hotcue re-anchors.
    assert_eq!(actions(&mut c, reading(1.0, 5.0), 90.0), []);
    assert_eq!(c.relative_position(), Some(90.0));
    // Backwards the deck plays in reverse from the same accumulator.
    assert_eq!(
        actions(&mut c, reading(-1.0, 5.0), 90.0),
        [SetReverse(true)]
    );
    assert!((c.relative_position().unwrap() - 89.99).abs() < 1e-9);
}

#[test]
fn internal_is_silent_and_thru_only_passes_through() {
    let mut c = controller(DvsMode::Internal);
    assert_eq!(actions(&mut c, reading(1.0, 1.0), 0.0), []);
    c.set_mode(DvsMode::Thru);
    assert_eq!(actions(&mut c, reading(1.0, 1.0), 0.0), [Thru(true)]);
    assert_eq!(actions(&mut c, reading(1.0, 1.0), 0.0), []);
    c.set_mode(DvsMode::Internal);
    assert_eq!(actions(&mut c, reading(1.0, 1.0), 0.0), [Thru(false)]);
    assert_eq!(c.mode(), DvsMode::Internal);
}

#[test]
fn mode_numbers_and_names_round_trip() {
    for index in 0..4 {
        let mode = DvsMode::from_index(index).unwrap();
        assert_eq!(mode.index(), index);
        assert_eq!(mode.to_string().parse(), Ok(mode));
        assert_eq!(DvsMode::from_value(f64::from(index)), Some(mode));
    }
    assert_eq!(DvsMode::from_index(4), None);
    assert_eq!(DvsMode::from_value(-1.0), None);
    assert_eq!(DvsMode::from_value(f64::NAN), None);
    assert!("vinyl".parse::<DvsMode>().is_err());
}

/// Speed is readable but the position is not confirmed yet.
fn acquiring(speed: f64) -> DvsReading {
    DvsReading {
        speed,
        state: SignalState::Acquiring,
        ..DvsReading::default()
    }
}

#[test]
fn relative_plays_as_soon_as_the_speed_is_readable() {
    let mut c = controller(DvsMode::Relative);
    assert_eq!(
        actions(&mut c, acquiring(1.0), 30.0),
        [SetRate(1.0), SetPlaying(true)]
    );
    let mut absolute = controller(DvsMode::Absolute);
    assert_eq!(actions(&mut absolute, acquiring(1.0), 30.0), []);
}

#[test]
fn relative_does_not_bend_the_pitch_inside_a_loop() {
    let mut c = controller(DvsMode::Relative);
    actions(&mut c, reading(1.0, 1.0), 30.0);
    c.set_looping(true);
    // The loop wraps the deck back again and again, by less than a re-anchor.
    for deck in [30.05, 29.9, 30.1, 29.9] {
        assert_eq!(actions(&mut c, reading(1.0, 1.0), deck), []);
        assert_eq!(c.relative_position(), Some(deck));
    }
    c.set_looping(false);
    assert_eq!(actions(&mut c, reading(1.0, 1.0), 29.91), []);
}

fn settle(c: &mut DvsController, speed: f64, seconds: f64) {
    for _ in 0..(seconds / DT).round() as usize {
        c.update(&reading(speed, 10.0), 10.0, DT);
    }
}

#[test]
fn only_a_held_forward_speed_is_remembered_as_the_tempo() {
    let mut c = controller(DvsMode::Absolute);
    settle(&mut c, 1.03, 0.3);
    assert_eq!(c.steady_rate(), None, "not held long enough");
    settle(&mut c, 1.03, 0.4);
    assert_eq!(c.steady_rate(), Some(1.03));
    // Braking to a stop, a scratch and a backspin leave it alone.
    for step in 0..50 {
        settle(&mut c, 1.03 - f64::from(step) * 0.02, DT);
    }
    settle(&mut c, 0.2, 1.0);
    settle(&mut c, -1.0, 1.0);
    c.update(&DvsReading::default(), 10.0, DT);
    assert_eq!(c.steady_rate(), Some(1.03));
}

#[test]
fn the_controller_drives_once_it_has_read_the_record_in_a_following_mode() {
    let mut c = controller(DvsMode::Relative);
    assert!(!c.is_driving());
    actions(&mut c, reading(1.0, 1.0), 0.0);
    actions(&mut c, DvsReading::default(), 0.0);
    assert!(c.is_driving(), "a stopped record still holds the deck");
    c.set_mode(DvsMode::Internal);
    actions(&mut c, reading(1.0, 1.0), 0.0);
    assert!(!c.is_driving());
}
