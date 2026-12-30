//! Device sample formats: which one to open, and the conversion the callback does into it.

use cpal::{FromSample, Sample, SampleFormat, SizedSample, SupportedStreamConfigRange};

/// The formats the callback can fill, best first.
const PREFERENCE: [SampleFormat; 5] = [
    SampleFormat::F32,
    SampleFormat::I32,
    SampleFormat::I24,
    SampleFormat::I16,
    SampleFormat::U16,
];

/// Position of `format` in the preference; `None` for one the callback cannot fill.
pub(crate) fn rank(format: SampleFormat) -> Option<usize> {
    PREFERENCE.iter().position(|f| *f == format)
}

/// The range with the best format for `channels` at `rate`.
pub(crate) fn best_range(
    ranges: impl Iterator<Item = SupportedStreamConfigRange>,
    channels: u16,
    rate: u32,
) -> Option<SupportedStreamConfigRange> {
    ranges
        .filter(|r| r.channels() == channels)
        .filter(|r| (r.min_sample_rate()..=r.max_sample_rate()).contains(&rate))
        .filter_map(|r| Some((rank(r.sample_format())?, r)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, range)| range)
}

/// Audio thread. An integer format is clipped first: at +1.0 the 24-bit conversion turns into
/// negative full scale.
pub(crate) fn to_device<T: SizedSample + FromSample<f32>>(sample: f32) -> T {
    if T::FORMAT.is_float() {
        return <T as Sample>::from_sample(sample);
    }
    <T as Sample>::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{SupportedBufferSize, I24};

    fn extremes<T: SizedSample + FromSample<f32>>() -> [T; 6] {
        [-1.0, 0.0, 1.0, -7.5, 7.5, f32::NAN].map(to_device::<T>)
    }

    #[test]
    fn integer_formats_clip_at_full_scale() {
        assert_eq!(
            extremes::<i16>(),
            [i16::MIN, 0, i16::MAX, i16::MIN, i16::MAX, 0]
        );
        assert_eq!(
            extremes::<u16>(),
            [0, 32_768, u16::MAX, 0, u16::MAX, 32_768]
        );
        let top = i32::MAX - 255; // the f32 just below 1.0
        assert_eq!(extremes::<i32>(), [i32::MIN, 0, top, i32::MIN, top, 0]);
        let (min, max) = (-8_388_608, 8_388_607);
        assert_eq!(
            extremes::<I24>().map(I24::inner),
            [min, 0, max, min, max, 0]
        );
    }

    #[test]
    fn float_samples_pass_through_unchanged() {
        assert_eq!(extremes::<f32>()[..5], [-1.0, 0.0, 1.0, -7.5, 7.5]);
    }

    fn range(channels: u16, format: SampleFormat) -> SupportedStreamConfigRange {
        let buffer = SupportedBufferSize::Unknown;
        SupportedStreamConfigRange::new(channels, 44_100, 48_000, buffer, format)
    }

    fn chosen(formats: &[SampleFormat]) -> Option<SampleFormat> {
        let ranges = formats.iter().map(|&f| range(2, f));
        best_range(ranges, 2, 48_000).map(|r| r.sample_format())
    }

    #[test]
    fn a_card_without_f32_gets_its_best_integer_format() {
        use SampleFormat::{F32, F64, I16, I24, I32};
        assert_eq!(chosen(&[I16, F32, I32]), Some(F32));
        assert_eq!(chosen(&[I16, I24, I32]), Some(I32));
        assert_eq!(chosen(&[F64, I16]), Some(I16));
        assert_eq!(chosen(&[F64]), None);
        assert_eq!(best_range([range(4, I16)].into_iter(), 2, 48_000), None);
        assert_eq!(best_range([range(2, I16)].into_iter(), 2, 96_000), None);
    }
}
