use om_dvs::CalibrationIssue as Issue;
use om_dvs::{CalibrationReport, Channel, DvsError, TimecodeGenerator};
use std::f64::consts::TAU;

const RATE: f64 = 48_000.0;
const FRAMES: usize = 48_000;

fn timecode(amplitude: f32, position: f64) -> Vec<f32> {
    let mut g = TimecodeGenerator::new(RATE, 900.0).unwrap();
    g.set_amplitude(amplitude);
    g.set_position(position);
    g.render_vec(1.0, FRAMES)
}

fn issues(audio: &[f32]) -> Vec<Issue> {
    CalibrationReport::analyse(audio, RATE).unwrap().issues()
}

fn per_frame(mut audio: Vec<f32>, f: impl Fn(usize, &mut [f32])) -> Vec<f32> {
    audio
        .chunks_exact_mut(2)
        .enumerate()
        .for_each(|(n, frame)| f(n, frame));
    audio
}

/// Seeded xorshift noise in -1..1.
fn noise(seed: u32) -> impl FnMut() -> f32 {
    let mut x = seed;
    move || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

fn with_noise(mut audio: Vec<f32>, amplitude: f32) -> Vec<f32> {
    let mut next = noise(0x1234_5678);
    audio.iter_mut().for_each(|s| *s += next() * amplitude);
    audio
}

#[test]
fn clean_timecode_has_no_issues_anywhere_on_the_side() {
    for position in [0.0, 450.0, 899.0] {
        let report = CalibrationReport::analyse(&timecode(0.5, position), RATE).unwrap();
        assert!(report.tonal_lock && !report.swapped);
        assert!((report.left.peak_dbfs + 6.0).abs() < 0.1);
        assert_eq!(report.issues(), [], "{position}: {report:?}");
    }
}

#[test]
fn silence_per_channel() {
    let left = Issue::NoSignal(Channel::Left);
    let right = Issue::NoSignal(Channel::Right);
    let no_left = per_frame(timecode(0.5, 100.0), |_, f| f[0] = 0.0);
    let no_right = per_frame(timecode(0.5, 100.0), |_, f| f[1] = 0.0);
    assert_eq!(issues(&no_left), [left]);
    assert_eq!(issues(&no_right), [right]);
    assert_eq!(issues(&vec![0.0; FRAMES * 2]), [left, right]);
}

#[test]
fn low_signal() {
    assert_eq!(
        issues(&timecode(0.02, 100.0)),
        [
            Issue::LowSignal(Channel::Left),
            Issue::LowSignal(Channel::Right)
        ]
    );
}

#[test]
fn clipping_and_headroom() {
    let clipped = per_frame(timecode(0.9, 100.0), |_, f| {
        f.iter_mut().for_each(|s| *s = (*s * 1.4).clamp(-1.0, 1.0));
    });
    assert_eq!(issues(&clipped), [Issue::Clipping]);
    assert_eq!(
        issues(&timecode(0.95, 100.0)),
        [Issue::InsufficientHeadroom]
    );
}

#[test]
fn mono_and_swapped() {
    let mono = per_frame(timecode(0.5, 100.0), |_, f| f[1] = f[0]);
    assert_eq!(issues(&mono), [Issue::MonoSignal]);
    let swapped = per_frame(timecode(0.5, 100.0), |_, f| f.swap(0, 1));
    assert_eq!(issues(&swapped), [Issue::LeftRightSwapped]);
}

#[test]
fn hum_and_rumble() {
    for hz in [20.0, 50.0, 60.0] {
        let hum = per_frame(timecode(0.5, 100.0), |n, f| {
            let h = (0.08 * (TAU * hz * n as f64 / RATE).sin()) as f32;
            f.iter_mut().for_each(|s| *s += h);
        });
        assert_eq!(issues(&hum), [Issue::LowFrequencyInterference], "{hz}");
    }
}

#[test]
fn white_noise_on_timecode() {
    assert_eq!(
        issues(&with_noise(timecode(0.5, 100.0), 0.1)),
        [Issue::ExcessiveNoise]
    );
    assert_eq!(issues(&with_noise(timecode(0.5, 100.0), 0.01)), []);
}

#[test]
fn foreign_signals_are_invalid() {
    let mut next = noise(99);
    let random: Vec<f32> = (0..FRAMES * 2).map(|_| next() * 0.3).collect();
    assert_eq!(issues(&random), [Issue::InvalidSignal]);
    let music = per_frame(vec![0.0; FRAMES * 2], |n, f| {
        let t = n as f64 / RATE;
        f[0] = (0.4 * (TAU * 1000.0 * t).sin()) as f32;
        f[1] = (0.4 * (TAU * 1370.0 * t).sin()) as f32;
    });
    assert_eq!(issues(&music), [Issue::InvalidSignal]);
}

#[test]
fn every_issue_has_a_hint() {
    let all = [
        Issue::NoSignal(Channel::Left),
        Issue::NoSignal(Channel::Right),
        Issue::LowSignal(Channel::Left),
        Issue::LowSignal(Channel::Right),
        Issue::Clipping,
        Issue::InsufficientHeadroom,
        Issue::MonoSignal,
        Issue::LeftRightSwapped,
        Issue::InvertedChannel,
        Issue::LowFrequencyInterference,
        Issue::ExcessiveNoise,
        Issue::InvalidSignal,
    ];
    assert!(all.iter().all(|i| i.hint().ends_with('.')));
    assert_eq!(Channel::Left.to_string(), "left");
}

#[test]
fn bad_input_is_an_error() {
    assert!(matches!(
        CalibrationReport::analyse(&[0.0; 100], RATE),
        Err(DvsError::TooShort { .. })
    ));
    assert!(CalibrationReport::analyse(&[0.0; 9_000], 8_000.0).is_err());
}

/// Half a second (what the app analyses) of a side `length` seconds long, one channel flipped.
fn half_second(length: f64, speed: f64, flip: Option<usize>, noise: f32) -> Vec<Issue> {
    let mut g = TimecodeGenerator::new(RATE, length).unwrap();
    g.set_position(length / 3.0);
    let audio = per_frame(g.render_vec(speed, FRAMES / 2), |_, f| {
        if let Some(channel) = flip {
            f[channel] = -f[channel];
        }
    });
    issues(&with_noise(audio, noise))
}

#[test]
fn an_inverted_channel_is_reported() {
    for length in [60.0, 900.0, 3_600.0] {
        for speed in [1.0, -1.0, 0.85, 1.2] {
            for channel in [0, 1] {
                assert_eq!(
                    half_second(length, speed, Some(channel), 0.0),
                    [Issue::InvertedChannel],
                    "{length} s, {speed}x, channel {channel}"
                );
            }
        }
    }
    assert_eq!(
        half_second(900.0, 1.0, Some(1), 0.01),
        [Issue::InvertedChannel]
    );
}

#[test]
fn correct_wiring_is_not_reported_as_inverted_either_way() {
    for length in [60.0, 900.0, 3_600.0] {
        for speed in [1.0, -1.0] {
            for noise in [0.0, 0.01, 0.05] {
                assert!(
                    !half_second(length, speed, None, noise).contains(&Issue::InvertedChannel),
                    "{length} s, {speed}x, noise {noise}"
                );
            }
        }
    }
}
