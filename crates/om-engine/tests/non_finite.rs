//! A float file holding NaN or infinity must not poison the channel's filters.

use om_dsp::{SweepFilter, ThreeBandEq};
use om_engine::deck::SourceReader;
use om_testing::fs::TempDir;
use om_testing::signals::sine_amp;
use om_testing::wav::write_float_wav;

#[test]
fn non_finite_samples_play_as_silence_and_leave_the_filters_working() {
    let dir = TempDir::new("om-non-finite");
    let path = dir.path().join("bad.wav");
    let mut samples: Vec<f32> = sine_amp(200.0, 0.5, 48_000.0, 4_800)
        .iter()
        .flat_map(|&v| [v, v])
        .collect();
    samples[100] = f32::NAN;
    samples[201] = f32::INFINITY;
    samples[302] = f32::NEG_INFINITY;
    write_float_wav(&path, 2, 48_000, &samples);

    let mut frames = vec![[0.0; 2]; 4_800];
    let mut reader = SourceReader::open(&path).expect("open");
    assert_eq!(reader.read_stereo(0, &mut frames), 4_800);
    assert_eq!(frames[50][0], 0.0);
    assert_eq!(frames[100][1], 0.0);
    assert_eq!(frames[151][0], 0.0);
    assert_eq!(
        frames[60],
        [samples[120], samples[121]],
        "the rest is untouched"
    );

    let mut eq = ThreeBandEq::new();
    let mut sweep = SweepFilter::new();
    eq.prepare(48_000.0);
    sweep.prepare(48_000.0);
    eq.set_gain_db(0, 3.0);
    sweep.set_position(-0.3);
    let mut left: Vec<f32> = frames.iter().map(|f| f[0]).collect();
    let mut right: Vec<f32> = frames.iter().map(|f| f[1]).collect();
    eq.process(&mut left, &mut right);
    sweep.process(&mut left, &mut right);
    for channel in [&left, &right] {
        assert!(channel.iter().all(|v| v.is_finite()));
        assert!(
            channel[4_000..].iter().any(|v| v.abs() > 0.1),
            "still sounds"
        );
    }
}
