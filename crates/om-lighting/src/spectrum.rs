//! The 16-band analysis behind both lighting modes. Control side; time is counted in samples.

use crate::{LightingError, BAND_COUNT, BAND_EDGES_HZ};
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::f32::consts::{PI, SQRT_2};
use std::sync::Arc;

const FFT_SIZE: usize = 2048;
/// Faster streams are averaged down to about this, so bins stay narrow enough for the bass bands.
const ANALYSIS_RATE: u32 = 44_100;
/// Amplitudes this far below full scale read as zero.
const RANGE_DB: f32 = 54.0;
/// Below this RMS (-80 dBFS) the input is silence.
const GATE_RMS: f32 = 1.0e-4;
const RISE_SECONDS: f32 = 0.010;
const FALL_SECONDS: f32 = 0.200;
/// The shortest stretch that the instant level is measured over.
const LEVEL_SECONDS: f32 = 0.020;
const PEAK_HOLD_SECONDS: f32 = 0.060;
const PEAK_REARM_SECONDS: f32 = 0.120;
const PEAK_RATIO: f32 = 1.5;
/// A steady tone is not a peak, however new it still is to the running average.
const PEAK_STEP: f32 = 1.2;
const AVERAGE_SECONDS: f32 = 0.250;
const AGC_TARGET: f32 = 0.7;
/// The level has its own, lower target: broadband RMS runs far above any one band, and the top
/// of the scale must stay free.
const LEVEL_AGC_TARGET: f32 = 0.25;
/// Under 1.0 the level gain only compresses, so louder material still reads higher.
const LEVEL_AGC_STRENGTH: f32 = 0.75;
const AGC_GAIN: std::ops::RangeInclusive<f32> = 0.5..=16.0;
const AGC_RELEASE_SECONDS: f32 = 2.0;
const SENSITIVITY: std::ops::RangeInclusive<f32> = 0.25..=2.0;
/// This many analyses with no new audio mean the output has stopped.
const STALL_CALLS: u32 = 10;
const MAX_DOMINANT_HZ: f32 = 11_025.0;
const MAX_MAGNITUDE: f32 = 4096.0;

/// What WLED and the renderer are told about one moment of audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpectrumFrame {
    /// WLED `fftResult`, `0..=254`.
    pub bands: [u8; BAND_COUNT],
    /// WLED `sampleRaw`.
    pub level: u8,
    /// WLED `sampleSmth`.
    pub smoothed_level: u8,
    /// WLED `samplePeak`, held for at least 50 ms.
    pub peak: bool,
    /// `1.0..=11025.0`; 1.0 in silence.
    pub dominant_hz: f32,
    /// `0.0..=4096.0`.
    pub magnitude: f32,
}

impl SpectrumFrame {
    pub fn silent() -> Self {
        Self {
            bands: [0; BAND_COUNT],
            level: 0,
            smoothed_level: 0,
            peak: false,
            dominant_hz: 1.0,
            magnitude: 0.0,
        }
    }
}

/// A frame drawn by hand instead of heard. WLED's frequency effects follow the centre of the
/// strongest band (the lowest of equals); there is never a peak.
pub fn manual_frame(levels: &[u8; BAND_COUNT]) -> SpectrumFrame {
    let bands = levels.map(|level| level.min(254));
    let level = bands.iter().copied().max().unwrap_or(0);
    let dominant_hz = bands
        .iter()
        .position(|&band| level > 0 && band == level)
        .map_or(1.0, |index| {
            let (low, high) = BAND_EDGES_HZ[index];
            ((low + high) * 0.5).clamp(1.0, MAX_DOMINANT_HZ)
        });
    SpectrumFrame {
        bands,
        level,
        smoothed_level: level,
        dominant_hz,
        magnitude: f32::from(level) * 16.0,
        ..SpectrumFrame::silent()
    }
}

/// The frequency range of a band, such as "43-86 Hz"; empty for an index past the last band.
pub fn band_label(index: usize) -> String {
    BAND_EDGES_HZ
        .get(index)
        .map(|(low, high)| format!("{low}-{high} Hz"))
        .unwrap_or_default()
}

/// Turns a stream of samples into [`SpectrumFrame`]s.
pub struct SpectrumAnalyzer {
    /// The rate after decimation.
    rate: f32,
    /// Input samples averaged into one analysed sample.
    decimation: u32,
    pending: f32,
    pending_count: u32,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// Makes a full-scale sine read 1.0.
    scale: f32,
    /// The latest `FFT_SIZE` mono samples, as a ring.
    history: Vec<f32>,
    write: usize,
    /// Samples pushed since the last analysis.
    fresh: usize,
    idle: u32,
    input: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    amplitudes: Vec<f32>,
    bands: [f32; BAND_COUNT],
    level: f32,
    average_rms: f32,
    previous_rms: f32,
    agc_peak: f32,
    /// The held broadband amplitude behind the level gain.
    level_peak: f32,
    since_peak: f32,
}

impl SpectrumAnalyzer {
    /// `sample_rate` must be within 8 000..=384 000 Hz.
    pub fn new(sample_rate: u32) -> Result<Self, LightingError> {
        if !(8_000..=384_000).contains(&sample_rate) {
            return Err(LightingError::InvalidSampleRate(sample_rate));
        }
        let window: Vec<f32> = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FFT_SIZE as f32).cos())
            .collect();
        let scale = 2.0 / window.iter().sum::<f32>();
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let decimation = (sample_rate / ANALYSIS_RATE).max(1);
        Ok(Self {
            rate: sample_rate as f32 / decimation as f32,
            decimation,
            pending: 0.0,
            pending_count: 0,
            input: fft.make_input_vec(),
            spectrum: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            scale,
            history: vec![0.0; FFT_SIZE],
            write: 0,
            fresh: 0,
            idle: 0,
            amplitudes: vec![0.0; FFT_SIZE / 2 + 1],
            bands: [0.0; BAND_COUNT],
            level: 0.0,
            average_rms: 0.0,
            previous_rms: 0.0,
            agc_peak: 0.0,
            level_peak: 0.0,
            since_peak: f32::INFINITY,
        })
    }

    pub fn push_mono(&mut self, sample: f32) {
        // One NaN would poison every bin and the smoothing after it.
        let sample = if sample.is_finite() {
            sample.clamp(-8.0, 8.0)
        } else {
            0.0
        };
        self.pending += sample;
        self.pending_count += 1;
        if self.pending_count < self.decimation {
            return;
        }
        self.history[self.write] = self.pending / self.decimation as f32;
        (self.pending, self.pending_count) = (0.0, 0);
        self.write = (self.write + 1) % FFT_SIZE;
        self.fresh = self.fresh.saturating_add(1);
    }

    /// Even-length interleaved stereo (L, R, ...); a trailing odd sample is ignored.
    pub fn push_interleaved(&mut self, interleaved: &[f32]) {
        for frame in interleaved.chunks_exact(2) {
            self.push_mono((frame[0] + frame[1]) * 0.5);
        }
    }

    /// The picture of the latest audio. `sensitivity` is a gain of 0.25..=2.0.
    pub fn analyze(&mut self, sensitivity: f32, auto_gain: bool) -> SpectrumFrame {
        let sensitivity = if sensitivity.is_finite() {
            sensitivity.clamp(*SENSITIVITY.start(), *SENSITIVITY.end())
        } else {
            1.0
        };
        let recent = self.recent_length();
        let (seconds, stalled) = self.take_elapsed();
        let recent_rms = if stalled { 0.0 } else { self.rms(recent) };
        let audible = !stalled && self.rms(FFT_SIZE) >= GATE_RMS;

        let targets = if audible {
            self.transform();
            self.band_amplitudes()
        } else {
            [0.0; BAND_COUNT]
        };
        let gain = sensitivity * self.auto_gain(&targets, seconds, auto_gain);
        let peak = self.detect_peak(recent_rms, seconds);
        // The amplitude of a sine with this RMS; zero below the gate.
        let loudness = if recent_rms >= GATE_RMS {
            recent_rms * SQRT_2
        } else {
            0.0
        };
        let level_gain = sensitivity * self.level_gain(loudness, seconds, auto_gain);
        let level = scaled(loudness * level_gain) * 255.0;
        self.level = smooth(self.level, level, seconds);
        for (band, target) in self.bands.iter_mut().zip(targets) {
            *band = smooth(*band, scaled(target * gain) * 254.0, seconds);
        }
        let (dominant_hz, amplitude) = if audible { self.dominant() } else { (1.0, 0.0) };
        SpectrumFrame {
            bands: self.bands.map(|band| band.round() as u8),
            level: level.round() as u8,
            smoothed_level: self.level.round() as u8,
            peak,
            dominant_hz,
            magnitude: (amplitude * gain * MAX_MAGNITUDE).clamp(0.0, MAX_MAGNITUDE),
        }
    }

    /// Forgets all audio and smoothing.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write = 0;
        self.fresh = 0;
        self.idle = 0;
        (self.pending, self.pending_count) = (0.0, 0);
        self.bands = [0.0; BAND_COUNT];
        self.level = 0.0;
        self.average_rms = 0.0;
        self.previous_rms = 0.0;
        self.agc_peak = 0.0;
        self.level_peak = 0.0;
        self.since_peak = f32::INFINITY;
    }

    fn recent_length(&self) -> usize {
        let shortest = (self.rate * LEVEL_SECONDS) as usize;
        self.fresh.max(shortest).min(FFT_SIZE)
    }

    // Seconds of audio since the last analysis, and whether the audio has stopped.
    fn take_elapsed(&mut self) -> (f32, bool) {
        let fresh = std::mem::take(&mut self.fresh);
        self.idle = if fresh == 0 {
            self.idle.saturating_add(1)
        } else {
            0
        };
        if self.idle >= STALL_CALLS {
            (LEVEL_SECONDS, true)
        } else {
            (fresh as f32 / self.rate, false)
        }
    }

    // RMS of the latest `length` samples.
    fn rms(&self, length: usize) -> f32 {
        let sum: f32 = (1..=length)
            .map(|back| self.history[(self.write + FFT_SIZE - back) % FFT_SIZE])
            .map(|sample| sample * sample)
            .sum();
        (sum / length as f32).sqrt()
    }

    fn transform(&mut self) {
        let (newer, older) = self.history.split_at(self.write);
        let ordered = older.iter().chain(newer);
        for ((out, &sample), &weight) in self.input.iter_mut().zip(ordered).zip(&self.window) {
            *out = sample * weight;
        }
        let done =
            self.fft
                .process_with_scratch(&mut self.input, &mut self.spectrum, &mut self.scratch);
        if let Err(error) = done {
            // Unreachable with planner-sized buffers; a dark strip beats a dead worker.
            tracing::warn!(%error, "spectrum transform failed");
            self.spectrum.fill(Complex::default());
        }
        for (amplitude, bin) in self.amplitudes.iter_mut().zip(&self.spectrum) {
            *amplitude = bin.norm() * self.scale;
        }
    }

    fn bin_hz(&self) -> f32 {
        self.rate / FFT_SIZE as f32
    }

    // Root of each band's summed power, tilted up towards the treble.
    fn band_amplitudes(&self) -> [f32; BAND_COUNT] {
        let bin_hz = self.bin_hz();
        let nyquist = FFT_SIZE / 2;
        std::array::from_fn(|band| {
            let (low, high) = BAND_EDGES_HZ[band];
            let centre = (low * high).sqrt();
            let mut first = (low / bin_hz).ceil() as usize;
            let mut end = (high / bin_hz).ceil() as usize;
            if end <= first {
                // The band is narrower than a bin: take the nearest one.
                first = ((centre / bin_hz).round() as usize).max(1);
                end = first + 1;
            }
            if first > nyquist {
                return 0.0;
            }
            let bins = &self.amplitudes[first..end.min(nyquist + 1)];
            let power: f32 = bins.iter().map(|a| a * a).sum();
            // Music loses energy towards the treble much as pink noise does.
            power.sqrt() * (centre / 1000.0).powf(0.25)
        })
    }

    // The gain that brings the recent loudest band near the top; 1.0 when off.
    fn auto_gain(&mut self, targets: &[f32; BAND_COUNT], seconds: f32, on: bool) -> f32 {
        let loudest = targets.iter().copied().fold(0.0, f32::max);
        self.agc_peak = hold(self.agc_peak, loudest, seconds);
        if on && self.agc_peak > 0.0 {
            (AGC_TARGET / self.agc_peak).clamp(*AGC_GAIN.start(), *AGC_GAIN.end())
        } else {
            1.0
        }
    }

    // The same for the broadband level, against its own held RMS.
    fn level_gain(&mut self, loudness: f32, seconds: f32, on: bool) -> f32 {
        self.level_peak = hold(self.level_peak, loudness, seconds);
        if on && self.level_peak > 0.0 {
            (LEVEL_AGC_TARGET / self.level_peak)
                .powf(LEVEL_AGC_STRENGTH)
                .clamp(*AGC_GAIN.start(), *AGC_GAIN.end())
        } else {
            1.0
        }
    }

    // A jump above the running average starts a latched peak.
    fn detect_peak(&mut self, rms: f32, seconds: f32) -> bool {
        self.since_peak += seconds;
        let onset = rms >= GATE_RMS
            && rms > self.average_rms * PEAK_RATIO
            && rms > self.previous_rms * PEAK_STEP;
        self.previous_rms = rms;
        if onset && self.since_peak >= PEAK_REARM_SECONDS {
            self.since_peak = 0.0;
        }
        self.average_rms += (rms - self.average_rms) * approach(seconds, AVERAGE_SECONDS);
        self.since_peak <= PEAK_HOLD_SECONDS
    }

    // The strongest frequency and its amplitude, refined between bins.
    fn dominant(&self) -> (f32, f32) {
        let bin_hz = self.bin_hz();
        let last = ((MAX_DOMINANT_HZ / bin_hz) as usize).min(FFT_SIZE / 2 - 1);
        let (bin, amplitude) =
            (1..=last)
                .map(|bin| (bin, self.amplitudes[bin]))
                .fold(
                    (1, 0.0),
                    |best, next| if next.1 > best.1 { next } else { best },
                );
        let [below, at, above] =
            [bin - 1, bin, bin + 1].map(|i| self.amplitudes[i].max(f32::MIN_POSITIVE).ln());
        let curve = below - 2.0 * at + above;
        let offset = if curve < 0.0 {
            (0.5 * (below - above) / curve).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let hz = (bin as f32 + offset) * bin_hz;
        (hz.clamp(1.0, MAX_DOMINANT_HZ), amplitude)
    }
}

// An amplitude on a decibel scale, 0.0..=1.0.
fn scaled(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return 0.0;
    }
    ((20.0 * amplitude.log10() + RANGE_DB) / RANGE_DB).clamp(0.0, 1.0)
}

// A maximum that lets go slowly.
fn hold(held: f32, now: f32, seconds: f32) -> f32 {
    now.max(held * (-seconds / AGC_RELEASE_SECONDS).exp())
}

// The share of the way to a target covered in `seconds`.
fn approach(seconds: f32, time_constant: f32) -> f32 {
    1.0 - (-seconds / time_constant).exp()
}

// Fast up, slow down.
fn smooth(current: f32, target: f32, seconds: f32) -> f32 {
    let time = if target > current {
        RISE_SECONDS
    } else {
        FALL_SECONDS
    };
    current + (target - current) * approach(seconds, time)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    /// 20 ms of audio, the service's pacing.
    const BLOCK: usize = 960;

    fn analyzer(rate: u32) -> SpectrumAnalyzer {
        SpectrumAnalyzer::new(rate).unwrap()
    }

    fn sine(rate: u32, hz: f32, amplitude: f32, count: usize) -> Vec<f32> {
        (0..count)
            .flat_map(|i| {
                let x = amplitude * (2.0 * PI * hz * i as f32 / rate as f32).sin();
                [x, x]
            })
            .collect()
    }

    fn silence(analyzer: &mut SpectrumAnalyzer, samples: usize) {
        analyzer.push_interleaved(&vec![0.0; samples * 2]);
    }

    fn loudest(frame: &SpectrumFrame) -> usize {
        (0..BAND_COUNT).max_by_key(|&i| frame.bands[i]).unwrap()
    }

    #[test]
    fn a_440_hz_sine_lands_in_band_five() {
        for rate in [44_100, 48_000, 88_200, 96_000, 192_000, 384_000] {
            let mut analyzer = analyzer(rate);
            // 200 ms, longer than the window at every rate.
            analyzer.push_interleaved(&sine(rate, 440.0, 0.5, rate as usize / 5));
            let frame = analyzer.analyze(1.0, false);
            assert_eq!(loudest(&frame), 5, "{rate}: {:?}", frame.bands);
            assert!(frame.bands[5] > frame.bands[4], "{rate}");
            assert!((frame.dominant_hz - 440.0).abs() < 8.0, "{frame:?}");
            assert!((180..=254).contains(&frame.bands[5]), "{frame:?}");
            assert!(frame.bands[15] < 40, "{frame:?}");
            assert!(frame.level > 180 && frame.smoothed_level > 180, "{frame:?}");
            assert!(frame.magnitude > 1000.0 && frame.magnitude <= 4096.0);
            assert!(frame.peak);
        }
    }

    #[test]
    fn silence_is_all_zeros() {
        for auto_gain in [false, true] {
            let mut analyzer = analyzer(RATE);
            silence(&mut analyzer, 4096);
            assert_eq!(analyzer.analyze(2.0, auto_gain), SpectrumFrame::silent());
        }
        let nothing_pushed = analyzer(RATE).analyze(1.0, true);
        assert_eq!(nothing_pushed, SpectrumFrame::silent());
    }

    #[test]
    fn bands_rise_at_once_and_fall_slowly_to_zero() {
        let mut analyzer = analyzer(RATE);
        analyzer.push_interleaved(&sine(RATE, 440.0, 0.5, BLOCK));
        let first = analyzer.analyze(1.0, false);
        analyzer.push_interleaved(&sine(RATE, 440.0, 0.5, 4096));
        let settled = analyzer.analyze(1.0, false);
        assert!(
            first.bands[5] > settled.bands[5] / 2,
            "{first:?} {settled:?}"
        );

        // Push out the window, then watch the tail.
        silence(&mut analyzer, BLOCK * 3);
        let falling = analyzer.analyze(1.0, false);
        assert_eq!(falling.level, 0);
        assert!(falling.bands[5] > settled.bands[5] / 2, "{falling:?}");
        assert!(falling.bands[5] < settled.bands[5]);
        assert!(falling.smoothed_level > 0);
        for _ in 0..150 {
            silence(&mut analyzer, BLOCK);
            analyzer.analyze(1.0, false);
        }
        silence(&mut analyzer, BLOCK);
        assert_eq!(analyzer.analyze(1.0, false), SpectrumFrame::silent());
    }

    #[test]
    fn a_peak_is_held_for_fifty_milliseconds_and_then_released() {
        let mut analyzer = analyzer(RATE);
        let step = BLOCK / 2; // 10 ms
        let tone = sine(RATE, 100.0, 0.5, step);
        let peaks: Vec<bool> = (0..30)
            .map(|_| {
                analyzer.push_interleaved(&tone);
                analyzer.analyze(1.0, false).peak
            })
            .collect();
        assert!(peaks[..6].iter().all(|&p| p), "{peaks:?}");
        assert!(peaks[10..].iter().all(|&p| !p), "a steady tone: {peaks:?}");
    }

    #[test]
    fn sensitivity_is_clamped_and_scales_the_bands() {
        let read = |sensitivity: f32| {
            let mut analyzer = analyzer(RATE);
            analyzer.push_interleaved(&sine(RATE, 440.0, 0.1, 4096));
            analyzer.analyze(sensitivity, false)
        };
        assert!(read(0.25).bands[5] < read(1.0).bands[5]);
        assert!(read(1.0).bands[5] < read(2.0).bands[5]);
        assert_eq!(read(0.0), read(0.25));
        assert_eq!(read(100.0), read(2.0));
        assert_eq!(read(f32::NAN), read(1.0));
    }

    #[test]
    fn auto_gain_lifts_quiet_music() {
        let read = |auto_gain| {
            let mut analyzer = analyzer(RATE);
            analyzer.push_interleaved(&sine(RATE, 440.0, 0.02, 4096));
            analyzer.analyze(1.0, auto_gain)
        };
        let (plain, lifted) = (read(false), read(true));
        assert!(
            lifted.bands[5] > plain.bands[5] + 50,
            "{plain:?} {lifted:?}"
        );
        assert!(lifted.level > plain.level);
    }

    #[test]
    fn stopped_audio_fades_out() {
        let mut analyzer = analyzer(RATE);
        analyzer.push_interleaved(&sine(RATE, 440.0, 0.5, 4096));
        analyzer.analyze(1.0, false);
        let mut frame = SpectrumFrame::silent();
        for _ in 0..200 {
            frame = analyzer.analyze(1.0, false);
        }
        assert_eq!(frame, SpectrumFrame::silent());
    }

    #[test]
    fn reset_forgets_the_audio() {
        let mut analyzer = analyzer(RATE);
        analyzer.push_interleaved(&sine(RATE, 440.0, 0.5, 4096));
        analyzer.analyze(1.0, true);
        analyzer.reset();
        assert_eq!(analyzer.analyze(1.0, true), SpectrumFrame::silent());
    }

    #[test]
    fn hostile_samples_and_edge_rates_stay_in_range() {
        for rate in [8_000, 384_000] {
            let mut analyzer = analyzer(rate);
            for i in 0..4096 {
                analyzer.push_mono([f32::NAN, f32::INFINITY, -1e30, 1.0][i % 4]);
            }
            let frame = analyzer.analyze(2.0, true);
            assert!(frame.bands.iter().all(|&b| b <= 254));
            assert!((1.0..=11_025.0).contains(&frame.dominant_hz), "{frame:?}");
            assert!((0.0..=4096.0).contains(&frame.magnitude), "{frame:?}");
        }
        for bad in [0, 7_999, 384_001] {
            assert!(matches!(
                SpectrumAnalyzer::new(bad),
                Err(LightingError::InvalidSampleRate(rate)) if rate == bad
            ));
        }
    }

    #[test]
    fn a_manual_frame_is_the_levels_themselves() {
        let mut levels = [0; BAND_COUNT];
        (levels[2], levels[9]) = (40, 255);
        let frame = manual_frame(&levels);
        assert_eq!((frame.bands[2], frame.bands[9]), (40, 254));
        assert_eq!((frame.level, frame.smoothed_level), (254, 254));
        // Band 9 is 1421..1895 Hz.
        assert_eq!((frame.peak, frame.dominant_hz), (false, 1658.0));
        assert_eq!(frame.magnitude, 254.0 * 16.0);
        assert_eq!(manual_frame(&[0; 16]), SpectrumFrame::silent());
    }

    #[test]
    fn a_manual_frames_frequency_follows_its_strongest_band() {
        let only = |band: usize| {
            let mut levels = [0; BAND_COUNT];
            levels[band] = 100;
            manual_frame(&levels).dominant_hz
        };
        assert_eq!((only(0), only(5), only(15)), (64.5, 495.0, 8182.5));
        assert_eq!(
            manual_frame(&[80; 16]).dominant_hz,
            64.5,
            "lowest of equals"
        );
    }

    /// Deterministic pink-ish noise (Kellet's filter over xorshift), peaking at `peak`.
    fn pink(peak: f32, count: usize) -> Vec<f32> {
        let mut seed = 0x9E37_79B9_u32;
        let mut poles = [0.0f32; 3];
        let raw: Vec<f32> = (0..count)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                poles[0] = 0.997_65 * poles[0] + white * 0.099_046;
                poles[1] = 0.963 * poles[1] + white * 0.296_516_4;
                poles[2] = 0.57 * poles[2] + white * 1.052_691_3;
                poles.iter().sum::<f32>() + white * 0.1848
            })
            .collect();
        let top = raw.iter().fold(0.0f32, |top, x| top.max(x.abs()));
        raw.iter()
            .flat_map(|x| [x / top * peak, x / top * peak])
            .collect()
    }

    // The levels of each 20 ms block, after half a second to settle.
    fn levels(analyzer: &mut SpectrumAnalyzer, audio: &[f32], sensitivity: f32) -> Vec<u8> {
        audio
            .chunks_exact(BLOCK * 2)
            .map(|block| {
                analyzer.push_interleaved(block);
                let frame = analyzer.analyze(sensitivity, true);
                [frame.level, frame.smoothed_level]
            })
            .skip(25)
            .flatten()
            .collect()
    }

    fn mean(levels: &[u8]) -> f32 {
        levels.iter().map(|&l| f32::from(l)).sum::<f32>() / levels.len() as f32
    }

    #[test]
    fn auto_gain_never_pegs_the_level_and_louder_still_reads_higher() {
        const SECONDS: usize = 3;
        let count = RATE as usize * SECONDS;
        let noise: fn(f32, usize) -> Vec<f32> = pink;
        let bass: fn(f32, usize) -> Vec<f32> = |peak, count| sine(RATE, 60.0, peak, count);
        for (name, material) in [("pink noise", noise), ("60 Hz", bass)] {
            for sensitivity in [1.0, 2.0] {
                let means = [0.05, 0.2, 0.8].map(|amplitude| {
                    let audio = material(amplitude, count);
                    let read = levels(&mut analyzer(RATE), &audio, sensitivity);
                    assert!(
                        read.iter().all(|&l| l > 0 && l < 255),
                        "{name} {amplitude} x{sensitivity}: {read:?}"
                    );
                    mean(&read)
                });
                assert!(
                    means[0] + 5.0 < means[1] && means[1] + 5.0 < means[2],
                    "{name} x{sensitivity}: {means:?}"
                );
            }
        }
    }

    #[test]
    fn the_level_gain_holds_so_a_quieter_passage_reads_lower() {
        let mut analyzer = analyzer(RATE);
        let loud = levels(&mut analyzer, &pink(0.8, RATE as usize * 2), 1.0);
        let quiet = levels(&mut analyzer, &pink(0.05, RATE as usize), 1.0);
        assert!(mean(&quiet) + 40.0 < mean(&loud), "{loud:?} {quiet:?}");
        assert!(mean(&quiet) > 0.0);
    }

    #[test]
    fn sensitivity_still_moves_the_level_with_auto_gain_on() {
        let audio = pink(0.2, RATE as usize * 2);
        let read = |sensitivity| mean(&levels(&mut analyzer(RATE), &audio, sensitivity));
        assert!(read(0.25) + 20.0 < read(1.0));
        assert!(read(1.0) + 10.0 < read(2.0));
    }

    #[test]
    fn bands_are_labelled_with_their_range() {
        assert_eq!(band_label(0), "43-86 Hz");
        assert_eq!(band_label(5), "430-560 Hz");
        assert_eq!(band_label(15), "7106-9259 Hz");
        assert_eq!(band_label(16), "");
    }
}
