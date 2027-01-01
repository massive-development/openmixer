use om_dvs::{DvsReading, SignalState, TimecodeDecoder, TimecodeGenerator};

const LENGTH: f64 = 900.0;
const BLOCK: usize = 256;

fn rig(rate: f64) -> (TimecodeGenerator, TimecodeDecoder) {
    (
        TimecodeGenerator::new(rate, LENGTH).unwrap(),
        TimecodeDecoder::new(rate, LENGTH).unwrap(),
    )
}

fn play(
    g: &mut TimecodeGenerator,
    d: &mut TimecodeDecoder,
    speed: f64,
    blocks: usize,
) -> DvsReading {
    let mut block = [0.0; BLOCK * 2];
    let mut reading = DvsReading::default();
    for _ in 0..blocks {
        g.render(speed, &mut block);
        reading = d.process(&block);
    }
    reading
}

fn assert_tracks(reading: DvsReading, speed: f64, position: f64, what: &str) {
    assert!(reading.locked, "{what}: {reading:?}");
    let speed_error = (reading.speed - speed).abs() / speed.abs();
    assert!(speed_error < 0.01, "{what}: speed {}", reading.speed);
    let error = (reading.position_seconds - position).abs();
    assert!(error < 0.02, "{what}: position error {error} s");
    assert!((reading.remaining_seconds - (LENGTH - reading.position_seconds)).abs() < 1e-9);
}

#[test]
fn accuracy_across_rates_speeds_and_positions() {
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for speed in [1.0, 0.5, 1.08, -1.0, -0.5] {
            for start in [0.0, 123.45, 899.5] {
                let (mut g, mut d) = rig(rate);
                g.set_position(start);
                let reading = play(&mut g, &mut d, speed, (rate * 0.4) as usize / BLOCK);
                assert_tracks(
                    reading,
                    speed,
                    g.position(),
                    &format!("{rate} {speed} {start}"),
                );
            }
        }
    }
}

#[test]
fn result_does_not_depend_on_block_size() {
    let (mut g, mut a) = rig(48_000.0);
    let (_, mut b) = rig(48_000.0);
    g.set_position(300.0);
    let audio = g.render_vec(1.0, 9_600);
    let whole = a.process(&audio);
    let mut split = DvsReading::default();
    for chunk in audio.chunks(2 * 61) {
        split = b.process(chunk);
    }
    assert_eq!(whole, split);
    let frames: Vec<[f32; 2]> = audio.chunks_exact(2).map(|f| [f[0], f[1]]).collect();
    assert_eq!(rig(48_000.0).1.process_frames(&frames), whole);
}

#[test]
fn needle_drop_jumps_after_silence_and_without_it() {
    let (mut g, mut d) = rig(48_000.0);
    g.set_position(100.0);
    play(&mut g, &mut d, 1.0, 100);
    let lifted = d.process(&vec![0.0; 48_000]);
    assert!(!lifted.locked);
    assert_eq!(lifted.state, SignalState::NoSignal);
    assert!((lifted.position_seconds - 100.5).abs() < 0.1, "held");
    g.set_position(500.0);
    assert_tracks(
        play(&mut g, &mut d, 1.0, 60),
        1.0,
        g.position(),
        "after lift",
    );
    g.set_position(20.0);
    assert_tracks(play(&mut g, &mut d, 1.0, 60), 1.0, g.position(), "hop");
}

#[test]
fn scratch_ramp_reverses_direction_and_keeps_position() {
    let (mut g, mut d) = rig(48_000.0);
    g.set_position(200.0);
    play(&mut g, &mut d, 1.0, 80);
    let blocks = 188; // about one second from +1 to -1
    let mut block = [0.0; BLOCK * 2];
    let mut speeds = Vec::new();
    for i in 0..blocks {
        let speed = 1.0 - 2.0 * i as f64 / blocks as f64;
        g.render(speed, &mut block);
        let reading = d.process(&block);
        if speed.abs() > 0.3 {
            assert!(
                (reading.speed - speed).abs() < 0.06,
                "{speed} vs {reading:?}"
            );
            assert!((reading.position_seconds - g.position()).abs() < 0.05);
        }
        speeds.push(reading.speed);
    }
    assert!(speeds.iter().any(|&s| s > 0.5) && speeds.iter().any(|&s| s < -0.5));
    assert_tracks(play(&mut g, &mut d, -1.0, 40), -1.0, g.position(), "back");
}

#[test]
fn stopped_needle_holds_position() {
    let (mut g, mut d) = rig(48_000.0);
    g.set_position(50.0);
    play(&mut g, &mut d, 1.0, 80);
    let at = g.position();
    let reading = play(&mut g, &mut d, 0.0, 80);
    assert!(!reading.locked && !reading.is_playing());
    assert_eq!(reading.speed, 0.0);
    assert!((reading.position_seconds - at).abs() < 0.05, "{reading:?}");
    let crawl = play(&mut g, &mut d, 0.04, 80);
    assert!(!crawl.locked && crawl.speed == 0.0);
}

#[test]
fn swapped_channels_still_decode() {
    for speed in [1.0, -0.5] {
        let (mut g, mut d) = rig(48_000.0);
        g.set_position(321.0);
        let mut audio = g.render_vec(speed, 24_000);
        audio.chunks_exact_mut(2).for_each(|f| f.swap(0, 1));
        let reading = d.process(&audio);
        assert!(reading.swapped);
        assert_tracks(reading, speed, g.position(), "swapped");
    }
}

/// Seeded xorshift noise in -amplitude..amplitude.
fn noise(samples: usize, amplitude: f32) -> Vec<f32> {
    let mut x = 0x2545_f491_u32;
    (0..samples)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32 * 2.0 - 1.0) * amplitude
        })
        .collect()
}

#[test]
fn noise_silence_mono_and_dead_channel_do_not_lock() {
    let (mut g, _) = rig(48_000.0);
    g.set_position(400.0);
    let clean = g.render_vec(1.0, 24_000);
    let mut dead_left = clean.clone();
    dead_left.chunks_exact_mut(2).for_each(|f| f[0] = 0.0);
    let mut dead_right = clean.clone();
    dead_right.chunks_exact_mut(2).for_each(|f| f[1] = 0.0);
    let mut mono = clean.clone();
    mono.chunks_exact_mut(2).for_each(|f| f[1] = f[0]);
    let cases = [
        noise(48_000, 0.5),
        vec![0.0; 48_000],
        dead_left,
        dead_right,
        mono,
    ];
    for (i, audio) in cases.iter().enumerate() {
        let reading = rig(48_000.0).1.process(audio);
        assert!(!reading.locked, "case {i}: {reading:?}");
        assert_eq!(reading.speed, 0.0, "case {i}");
    }
}

#[test]
fn non_finite_input_is_survived() {
    let (mut g, mut d) = rig(48_000.0);
    let reading = d.process(&[f32::NAN, f32::INFINITY, 0.1]);
    assert!(!reading.locked);
    g.set_position(10.0);
    assert_tracks(play(&mut g, &mut d, 1.0, 80), 1.0, g.position(), "recovers");
}

#[test]
fn configuration_is_validated() {
    assert!(TimecodeDecoder::new(22_050.0, 900.0).is_err());
    assert!(TimecodeDecoder::new(192_000.0, 900.0).is_err());
    assert!(TimecodeDecoder::new(f64::NAN, 900.0).is_err());
    assert!(TimecodeDecoder::new(48_000.0, 0.0).is_err());
    assert!(TimecodeGenerator::new(48_000.0, f64::INFINITY).is_err());
}

#[test]
fn speed_limits_are_readable() {
    for rate in [44_100.0, 96_000.0] {
        for speed in [3.4, -3.4, 2.7, -2.4, 0.4, -0.15] {
            let (mut g, mut d) = rig(rate);
            g.set_position(450.0);
            let reading = play(&mut g, &mut d, speed, (rate * 0.4) as usize / BLOCK);
            assert_tracks(reading, speed, g.position(), &format!("{rate} {speed}"));
        }
    }
    let (mut g, mut d) = rig(48_000.0);
    let reading = play(&mut g, &mut d, 3.6, 80);
    assert_eq!(reading.state, SignalState::Unreadable);
}

#[test]
fn accuracy_survives_moderate_noise() {
    for speed in [1.0, -0.5] {
        let (mut g, mut d) = rig(48_000.0);
        g.set_position(600.0);
        let mut audio = g.render_vec(speed, 24_000);
        let hiss = noise(audio.len(), 0.01);
        audio.iter_mut().zip(hiss).for_each(|(s, n)| *s += n);
        assert_tracks(d.process(&audio), speed, g.position(), "noisy");
    }
}

/// Feeds `audio` in small blocks and returns the reading after each.
fn readings(d: &mut TimecodeDecoder, audio: &[f32]) -> Vec<DvsReading> {
    audio.chunks(2 * 48).map(|block| d.process(block)).collect()
}

#[test]
fn one_bad_hop_does_not_stop_the_record() {
    let (mut g, mut d) = rig(48_000.0);
    play(&mut g, &mut d, 1.0, 100);
    for bad in [vec![0.0; 2 * 240], noise(240, 0.5)] {
        for reading in readings(&mut d, &bad) {
            assert!(reading.speed > 0.99, "{reading:?}");
            assert!(reading.locked);
        }
        assert!(play(&mut g, &mut d, 1.0, 10).locked);
    }
}

#[test]
fn a_lifted_needle_still_stops_within_sixty_milliseconds() {
    let (mut g, mut d) = rig(48_000.0);
    play(&mut g, &mut d, 1.0, 100);
    let silence = vec![0.0; 2 * 2_880];
    let reading = *readings(&mut d, &silence).last().unwrap();
    assert_eq!((reading.speed, reading.state), (0.0, SignalState::NoSignal));
}

#[test]
fn a_braked_record_stops_without_holding_on() {
    let (mut g, mut d) = rig(48_000.0);
    play(&mut g, &mut d, 1.0, 100);
    // Down to a standstill over 150 ms, then nothing.
    for step in 0..30 {
        play(&mut g, &mut d, 1.0 - f64::from(step) / 30.0, 1);
    }
    let reading = play(&mut g, &mut d, 0.0, 3);
    assert_eq!(reading.speed, 0.0, "{reading:?}");
}

#[test]
fn a_throw_past_the_limit_keeps_the_last_speed() {
    let (mut g, mut d) = rig(48_000.0);
    g.set_position(450.0);
    play(&mut g, &mut d, -3.2, 80);
    for reading in readings(&mut d, &g.render_vec(-4.5, 9_600)) {
        assert!(reading.speed < -3.0, "{reading:?}");
    }
    assert!(play(&mut g, &mut d, 1.0, 20).speed > 0.99);
}
