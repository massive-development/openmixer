//! Audio input capture through cpal, for the DVS turntable input. The handler gets interleaved
//! stereo on the device's callback thread: it must not allocate, lock or block, and neither does
//! the channel adaptation in front of it. A wider interface gives one pair of its inputs.

use crate::device::AudioError;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, InputCallbackInfo, SampleFormat, Stream, StreamConfig};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

/// Frames converted per chunk when the device is not stereo.
const SCRATCH_FRAMES: usize = 1_024;
/// Rates above this are only taken when the device offers nothing else.
const MAX_PREFERRED_RATE: u32 = 96_000;

/// A running capture stream; dropping it stops the device.
pub struct InputStream {
    _stream: Stream,
    name: String,
    sample_rate: u32,
    channels: u16,
    lost: Arc<AtomicBool>,
}

impl InputStream {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The rate the device actually runs at.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// The device's channel count; the handler always gets stereo.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// The device went away; reopen to recover.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Relaxed)
    }
}

/// Names of the default host's input devices. Lists only; opens nothing.
pub fn input_device_names() -> Result<Vec<String>, AudioError> {
    let devices = cpal::default_host()
        .input_devices()
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    Ok(devices
        .filter_map(|d| d.description().ok().map(|desc| desc.name().to_owned()))
        .collect())
}

/// Opens and starts the named input (`None` for the system default), at `preferred_rate` when
/// the device can, and hands `handler` interleaved stereo from input pair `pair` (0 is inputs 1
/// and 2, 1 is 3 and 4). Mono is doubled; a device too narrow for the pair is refused.
pub fn open_input(
    name: Option<&str>,
    preferred_rate: Option<u32>,
    pair: u8,
    mut handler: impl FnMut(&[f32]) + Send + 'static,
) -> Result<InputStream, AudioError> {
    let host = cpal::default_host();
    let device = pick_input(&host, name)?;
    let name = device
        .description()
        .map_err(|e| AudioError::Stream(e.to_string()))?
        .name()
        .to_owned();
    let first = usize::from(pair) * 2;
    let (channels, rate) = input_config(&device, preferred_rate, pair)?;
    let config = StreamConfig {
        channels,
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let lost = Arc::new(AtomicBool::new(false));
    let gone = Arc::clone(&lost);
    let mut scratch = vec![0.0_f32; SCRATCH_FRAMES * 2];
    let stream = device
        .build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _: &InputCallbackInfo| {
                to_stereo(
                    data,
                    usize::from(channels),
                    first,
                    &mut scratch,
                    &mut handler,
                );
            },
            move |err: cpal::Error| match err.kind() {
                ErrorKind::Xrun => {}
                kind => {
                    if stops_the_stream(kind) {
                        gone.store(true, Relaxed);
                    }
                    tracing::warn!(error = %err, "audio input stream error");
                }
            },
            None,
        )
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    stream
        .play()
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    Ok(InputStream {
        _stream: stream,
        name,
        sample_rate: rate,
        channels,
        lost,
    })
}

/// After these the stream delivers nothing again, so it has to be reopened.
fn stops_the_stream(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated
    )
}

fn pick_input(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, AudioError> {
    match name {
        None => host.default_input_device().ok_or(AudioError::NoInputDevice),
        Some(wanted) => host
            .input_devices()
            .map_err(|e| AudioError::Stream(e.to_string()))?
            .find(|d| d.description().is_ok_and(|desc| desc.name() == wanted))
            .ok_or(AudioError::NoInputDevice),
    }
}

/// One f32 configuration range a device offers.
#[derive(Debug, Clone, Copy)]
struct Offer {
    channels: u16,
    min: u32,
    max: u32,
}

fn input_config(
    device: &cpal::Device,
    preferred: Option<u32>,
    pair: u8,
) -> Result<(u16, u32), AudioError> {
    let default = device
        .default_input_config()
        .map_err(|e| AudioError::Unsupported(e.to_string()))?;
    let offers: Vec<Offer> = device
        .supported_input_configs()
        .map_err(|e| AudioError::Unsupported(e.to_string()))?
        .filter(|r| r.sample_format() == SampleFormat::F32)
        .map(|r| Offer {
            channels: r.channels(),
            min: r.min_sample_rate(),
            max: r.max_sample_rate(),
        })
        .collect();
    choose(
        &offers,
        preferred,
        default.sample_rate(),
        default.channels(),
        pair,
    )
    .ok_or_else(|| {
        let reason = if pair == 0 {
            "no f32 input configuration".to_owned()
        } else {
            let last = (u16::from(pair) + 1) * 2;
            format!("no f32 input configuration with {last} inputs")
        };
        AudioError::Unsupported(reason)
    })
}

/// The channel count and rate to open: the first wanted rate any offer covers, on the offer whose
/// channel count is closest to the one needed for the pair (the device default winning a tie).
fn choose(
    offers: &[Offer],
    preferred: Option<u32>,
    default_rate: u32,
    default_channels: u16,
    pair: u8,
) -> Option<(u16, u32)> {
    // The first pair takes what there is, mono included; a later one needs its own inputs.
    let needed = if pair == 0 {
        1
    } else {
        (u16::from(pair) + 1) * 2
    };
    let target = needed.max(2);
    let modest_default = Some(default_rate).filter(|r| *r <= MAX_PREFERRED_RATE);
    let wanted = [
        preferred,
        modest_default,
        Some(48_000),
        Some(44_100),
        Some(MAX_PREFERRED_RATE),
        Some(default_rate),
    ];
    wanted.into_iter().flatten().find_map(|rate| {
        offers
            .iter()
            .filter(|o| o.channels >= needed && (o.min..=o.max).contains(&rate))
            .min_by_key(|o| (o.channels.abs_diff(target), o.channels != default_channels))
            .map(|o| (o.channels, rate))
    })
}

/// Real-time: hands channels `first` and `first + 1` of `data` (`channels` interleaved) to `emit`
/// as interleaved stereo, in chunks that fit `scratch`. Stereo input is passed through without
/// copying.
fn to_stereo(
    data: &[f32],
    channels: usize,
    first: usize,
    scratch: &mut [f32],
    emit: &mut impl FnMut(&[f32]),
) {
    let frames = scratch.len() / 2;
    if channels == 0 || frames == 0 || first >= channels {
        return;
    }
    if channels == 2 && first == 0 {
        return emit(&data[..data.len() & !1]);
    }
    for block in data.chunks(frames * channels) {
        let mut len = 0;
        for frame in block.chunks_exact(channels) {
            scratch[len] = frame[first];
            scratch[len + 1] = frame[(first + 1).min(channels - 1)];
            len += 2;
        }
        emit(&scratch[..len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapted(data: &[f32], channels: usize, scratch_frames: usize) -> (Vec<f32>, usize) {
        let mut scratch = vec![0.0; scratch_frames * 2];
        let (mut out, mut calls) = (Vec::new(), 0);
        to_stereo(data, channels, 0, &mut scratch, &mut |s| {
            out.extend_from_slice(s);
            calls += 1;
        });
        (out, calls)
    }

    #[test]
    fn stereo_passes_through_and_drops_a_trailing_half_frame() {
        assert_eq!(adapted(&[1.0, 2.0, 3.0], 2, 8), (vec![1.0, 2.0], 1));
    }

    #[test]
    fn mono_is_doubled() {
        assert_eq!(adapted(&[1.0, 2.0], 1, 8).0, [1.0, 1.0, 2.0, 2.0]);
    }

    #[test]
    fn a_wide_device_uses_its_first_two_channels() {
        let data = [1.0, 2.0, 9.0, 9.0, 3.0, 4.0, 9.0, 9.0];
        assert_eq!(adapted(&data, 4, 8).0, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn a_block_larger_than_the_scratch_arrives_in_order_in_chunks() {
        let data: Vec<f32> = (0..5).map(|n| n as f32).collect();
        let (out, calls) = adapted(&data, 1, 2);
        assert_eq!(out, [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0]);
        assert_eq!(calls, 3);
    }

    #[test]
    fn zero_channels_emit_nothing() {
        assert_eq!(adapted(&[1.0], 0, 8), (Vec::new(), 0));
    }

    fn offer(channels: u16, min: u32, max: u32) -> Offer {
        Offer { channels, min, max }
    }

    #[test]
    fn the_preferred_rate_wins_and_stereo_is_chosen() {
        let offers = [offer(8, 44_100, 192_000), offer(2, 44_100, 96_000)];
        assert_eq!(
            choose(&offers, Some(44_100), 192_000, 8, 0),
            Some((2, 44_100))
        );
        assert_eq!(choose(&offers, None, 192_000, 8, 0), Some((2, 48_000)));
        assert_eq!(
            choose(&offers, Some(22_050), 96_000, 8, 0),
            Some((2, 96_000))
        );
    }

    #[test]
    fn a_device_with_only_a_high_rate_still_opens_and_none_means_none() {
        let offers = [offer(1, 192_000, 192_000)];
        assert_eq!(choose(&offers, None, 192_000, 1, 0), Some((1, 192_000)));
        assert_eq!(choose(&[], None, 48_000, 2, 0), None);
    }

    #[test]
    fn a_later_pair_is_taken_from_the_right_inputs_of_a_wide_device() {
        let data = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let mut scratch = vec![0.0; 16];
        let mut out = Vec::new();
        to_stereo(&data, 4, 2, &mut scratch, &mut |s| out.extend_from_slice(s));
        assert_eq!(out, [3.0, 4.0, 7.0, 8.0]);
        // A pair the device does not have gives nothing rather than another input.
        to_stereo(&data, 2, 2, &mut scratch, &mut |_| panic!("no such input"));
    }

    #[test]
    fn a_later_pair_needs_a_device_with_that_many_inputs() {
        let offers = [offer(2, 44_100, 96_000), offer(8, 44_100, 96_000)];
        assert_eq!(
            choose(&offers, Some(48_000), 48_000, 2, 1),
            Some((8, 48_000))
        );
        assert_eq!(choose(&offers, Some(48_000), 48_000, 2, 4), None);
    }

    #[test]
    fn an_invalidated_stream_counts_as_lost() {
        assert!(stops_the_stream(ErrorKind::DeviceNotAvailable));
        assert!(stops_the_stream(ErrorKind::StreamInvalidated));
        assert!(!stops_the_stream(ErrorKind::Xrun));
    }
}
