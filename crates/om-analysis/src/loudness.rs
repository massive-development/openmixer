//! Track loudness: EBU R128 integrated loudness and true peak for auto gain, plus the pure
//! auto-gain trim with a true-peak ceiling. Offline analysis; allocates.

use crate::{AnalysisContext, Analyzer, AudioClip};
use ebur128::{EbuR128, Mode};
use serde_json::{Map, Value};

/// EBU R128 target for auto gain, LUFS.
pub const AUTO_GAIN_TARGET_LUFS: f64 = -14.0;
/// True-peak ceiling for auto gain, dBTP.
pub const AUTO_GAIN_TRUE_PEAK_LIMIT_DBTP: f64 = -1.0;
/// Largest automatic boost or cut, dB.
pub const AUTO_GAIN_MAX_DB: f64 = 12.0;

/// Stored per-track loudness measurements; missing values mean silence or unusable audio.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LoudnessResult {
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
}

impl LoudnessResult {
    pub fn to_json(&self) -> String {
        let mut v = Map::new();
        v.insert(
            "lufs".into(),
            self.integrated_lufs
                .filter(|x| x.is_finite())
                .map_or(Value::Null, Value::from),
        );
        v.insert(
            "truePeakDbtp".into(),
            self.true_peak_dbtp
                .filter(|x| x.is_finite())
                .map_or(Value::Null, Value::from),
        );
        Value::Object(v).to_string()
    }

    /// `None` when the JSON is invalid or not an object; null/missing fields read as `None`.
    pub fn from_json(json: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(json).ok()?;
        let obj = value.as_object()?;
        let number = |key: &str| match obj.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some),
        };
        Some(Self {
            integrated_lufs: number("lufs")?,
            true_peak_dbtp: number("truePeakDbtp")?,
        })
    }

    /// Linear trim for the deck channel when both measurements exist.
    pub fn gain_linear(&self) -> Option<f64> {
        auto_gain_linear(self.integrated_lufs?, self.true_peak_dbtp?)
    }
}

/// Auto-gain trim in dB: toward the target, limited by the true-peak ceiling and +/-12 dB.
pub fn auto_gain_db(integrated_lufs: f64, true_peak_dbtp: f64) -> Option<f64> {
    if !integrated_lufs.is_finite() || !true_peak_dbtp.is_finite() {
        return None;
    }
    let toward_target =
        (AUTO_GAIN_TARGET_LUFS - integrated_lufs).clamp(-AUTO_GAIN_MAX_DB, AUTO_GAIN_MAX_DB);
    let peak_ceiling = AUTO_GAIN_TRUE_PEAK_LIMIT_DBTP - true_peak_dbtp;
    Some(toward_target.min(peak_ceiling))
}

/// Linear mixer trim for [`auto_gain_db`].
pub fn auto_gain_linear(integrated_lufs: f64, true_peak_dbtp: f64) -> Option<f64> {
    Some(10.0_f64.powf(auto_gain_db(integrated_lufs, true_peak_dbtp)? / 20.0))
}

/// Offline loudness analyser (id "loudness").
#[derive(Debug, Clone, Copy, Default)]
pub struct LoudnessAnalyzer;

impl Analyzer for LoudnessAnalyzer {
    fn id(&self) -> &str {
        "loudness"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        if context.is_cancelled() {
            return None;
        }
        let rate = clip.sample_rate.round();
        if clip.samples.is_empty() || !(16.0..=2_800_000.0).contains(&rate) {
            return Some(LoudnessResult::default().to_json());
        }
        let mut meter =
            EbuR128::new(2, rate as u32, Mode::I | Mode::TRUE_PEAK | Mode::HISTOGRAM).ok()?;
        // The analysis clip is mono; metering it as two identical channels matches a stereo
        // output playing a mono track, so auto gain is not 3 dB too high.
        let mut stereo = Vec::with_capacity(4096 * 2);
        for chunk in clip.samples.chunks(4096) {
            if context.is_cancelled() {
                return None;
            }
            stereo.clear();
            for &sample in chunk {
                stereo.push(sample);
                stereo.push(sample);
            }
            if meter.add_frames_f32(&stereo).is_err() {
                return None;
            }
        }
        let integrated_lufs = meter
            .loudness_global()
            .ok()
            .filter(|v| v.is_finite() && *v > -70.0);
        let peak = [0, 1]
            .into_iter()
            .filter_map(|channel| meter.true_peak(channel).ok())
            .fold(0.0_f64, f64::max);
        let true_peak_dbtp = (peak > 0.0)
            .then(|| 20.0 * peak.log10())
            .filter(|v| v.is_finite());
        Some(
            LoudnessResult {
                integrated_lufs,
                true_peak_dbtp,
            }
            .to_json(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_signals::{silence, RATE};
    use crate::NullAnalysisContext;
    use std::f64::consts::PI;

    fn tone(amplitude: f64, seconds: f64) -> AudioClip {
        let frames = (seconds * RATE) as usize;
        let samples = (0..frames)
            .map(|i| (amplitude * (2.0 * PI * 1000.0 * i as f64 / RATE).sin()) as f32)
            .collect();
        AudioClip::new(samples, RATE)
    }

    fn measure(clip: &AudioClip) -> LoudnessResult {
        let json = LoudnessAnalyzer
            .analyze(clip, &NullAnalysisContext)
            .expect("valid result");
        LoudnessResult::from_json(&json).expect("parses")
    }

    #[test]
    fn measures_a_tone_and_reports_silence_as_unknown() {
        let result = measure(&tone(0.25, 3.0));
        let lufs = result.integrated_lufs.expect("integrated loudness");
        assert!(lufs > -16.0 && lufs < -9.0, "lufs {lufs}");
        let peak = result.true_peak_dbtp.expect("true peak");
        assert!(peak > -14.0 && peak < -10.0, "peak {peak}");
        assert!(result.gain_linear().is_some());
        assert_eq!(measure(&silence(2.0, RATE)), LoudnessResult::default());
    }

    #[test]
    fn auto_gain_targets_lufs_and_respects_true_peak() {
        assert_eq!(auto_gain_db(-20.0, -10.0), Some(6.0));
        assert_eq!(auto_gain_db(-20.0, 0.0), Some(-1.0));
        assert_eq!(auto_gain_db(-40.0, -15.0), Some(12.0));
        assert_eq!(auto_gain_db(-30.0, -3.0), Some(2.0));
        assert_eq!(auto_gain_db(-10.0, -1.0), Some(-4.0));
        assert_eq!(auto_gain_db(f64::NAN, -1.0), None);
        let ratio = auto_gain_linear(-20.0, -10.0).unwrap();
        assert!((ratio - 1.995_262).abs() < 1e-4);
    }
}
