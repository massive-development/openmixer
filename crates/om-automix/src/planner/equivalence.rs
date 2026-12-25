//! The built-in recipes against the plans the styles made before there were recipes: one
//! fingerprint per style over a matrix of inputs, captured from the fixed `match`.

use super::*;
use crate::fixtures::info;
use crate::plan::{PlanOptions, Style};

/// FNV-1a: stable across toolchains, unlike the standard hasher.
fn fnv(hash: u64, text: &str) -> u64 {
    text.bytes().fold(hash, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn fingerprint(style: Style) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for (out_stems, inc_stems) in [(false, false), (true, false), (true, true)] {
        for (bpm, key) in [
            (126.0, "8A"),
            (128.0, "8A"),
            (126.0, "2B"),
            (140.0, "8A"),
            (126.0, ""),
        ] {
            for length_beats in [None, Some(8.0), Some(32.0)] {
                for position in [0.0, 405.0] {
                    let out = info(0, 124.0, "8A", out_stems);
                    let inc = info(1, bpm, key, inc_stems);
                    let opts = PlanOptions {
                        length_beats,
                        out_position_beat: position,
                        ..PlanOptions::default()
                    };
                    let made = DefaultPlanner.plan(&out, &inc, style, &opts).map(|p| {
                        (
                            p.style,
                            p.start_beat,
                            p.length_beats,
                            p.in_cue_beat,
                            p.steps,
                            p.stem_plan,
                            p.cleanup,
                            p.restore_on_cancel,
                            p.tempo_plan,
                        )
                    });
                    hash = fnv(hash, &format!("{made:?}"));
                }
            }
        }
    }
    hash
}

#[test]
fn every_style_still_makes_the_same_plans() {
    let got: Vec<u64> = Style::ALL.into_iter().map(fingerprint).collect();
    assert_eq!(
        got,
        [
            6_516_815_476_360_025_263,
            17_371_131_157_492_261_229,
            10_694_530_879_472_200_277,
            14_051_863_680_793_967_593,
            7_067_697_983_850_250_083,
            5_075_195_073_556_749_785,
        ]
    );
}
