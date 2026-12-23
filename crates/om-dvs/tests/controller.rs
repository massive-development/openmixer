use om_dvs::DvsAction::{SeekSeconds, SetPlaying, SetRate, Thru};
use om_dvs::{DvsAction, DvsController, DvsMode, DvsReading};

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

fn actions(c: &mut DvsController, r: DvsReading, deck: f64) -> Vec<DvsAction> {
    let update = c.update(&r, deck, DT);
    assert_eq!(update.deck, 1);
    update.actions.as_slice().to_vec()
}

#[test]
fn absolute_follows_with_throttled_seeks() {
    let mut c = controller(DvsMode::Absolute);
    assert_eq!(
        actions(&mut c, reading(1.0, 100.0), 0.0),
        [SetRate(1.0), SeekSeconds(100.0), SetPlaying(true)]
    );
    assert_eq!(c.remaining_seconds(), 800.0);
    // Jitter and small drift are ignored.
    assert_eq!(actions(&mut c, reading(1.001, 100.02), 100.01), []);
    // Drift waits for the seek interval.
    assert_eq!(actions(&mut c, reading(1.0, 100.1), 100.0), []);
    let seeks = (0..20)
        .flat_map(|_| actions(&mut c, reading(1.0, 100.1), 100.0))
        .count();
    assert_eq!(seeks, 2);
    // A needle drop seeks at once.
    assert_eq!(
        actions(&mut c, reading(1.0, 400.0), 100.0),
        [SeekSeconds(400.0)]
    );
    assert_eq!(
        actions(&mut c, reading(1.05, 400.0), 400.0),
        [SetRate(1.05)]
    );
}

#[test]
fn absolute_walks_backwards_and_pauses_on_loss() {
    let mut c = controller(DvsMode::Absolute);
    actions(&mut c, reading(1.0, 100.0), 100.0);
    assert_eq!(
        actions(&mut c, reading(-1.0, 99.9), 100.0),
        [SetPlaying(false), SeekSeconds(99.9)]
    );
    assert_eq!(actions(&mut c, reading(-1.0, 99.8), 99.9), []);
    assert_eq!(
        actions(&mut c, reading(1.0, 99.8), 99.8),
        [SetPlaying(true)]
    );
    let lost = DvsReading::default();
    assert_eq!(actions(&mut c, lost, 99.8), [SetPlaying(false)]);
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
    let back = (0..10)
        .flat_map(|_| actions(&mut c, reading(-1.0, 5.0), 90.0))
        .collect::<Vec<_>>();
    assert_eq!(back[0], SetPlaying(false));
    assert!(back.len() > 2 && back.len() < 8);
    assert!((c.relative_position().unwrap() - 89.9).abs() < 1e-9);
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
