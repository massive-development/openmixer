//! Real output device through cpal (the audio device backend). Opens an output device, runs
//! the callback from the cpal data callback and records callback timing and xruns.
//!
//! Output routing: the callback is wrapped in an [`OutputRouter`], so master and cue land on the
//! chosen stereo pairs (see [`CpalAudioDevice::output_pairs`]). A 1-channel device gets the
//! router's mono path.
//!
//! The device generates no sound itself. Nothing here writes audio other than what the callback
//! renders; tests open a device only with a callback that writes zeros.

use crate::device::{AudioDevice, AudioError, StartError, StreamHealth};
use crate::format::{best_range, rank, to_device};
use crate::identity::match_device;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ErrorKind, FromSample, OutputCallbackInfo, SampleFormat, SizedSample, Stream,
    StreamConfig, I24,
};
use om_engine::{AudioCallback, LatencyMonitor, OutputPairs, OutputRouter};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Instant;

/// Largest device channel count the callback can address without allocating.
pub const MAX_DEVICE_CHANNELS: usize = 16;
/// Block size used when the device leaves the buffer size to the backend.
pub const DEFAULT_BLOCK: usize = 512;
/// Device buffer size asked for when the user has not chosen one: about 6 ms at 44.1 kHz.
const PREFERRED_BUFFER: u32 = 256;

/// Sample rates offered when the device lists its ranges (checked against them).
pub const COMMON_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
/// Buffer sizes offered when the device reports a range (or none at all).
pub const COMMON_BUFFERS: [u32; 7] = [64, 128, 256, 512, 1024, 2048, 4096];

/// Summary of one output device, for the settings UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDeviceInfo {
    /// Unique among the host's devices, unlike the name; empty when the device cannot say.
    pub id: String,
    pub name: String,
    /// Channels the device is opened with: see [`open_channels`].
    pub channels: u16,
    pub default_sample_rate: u32,
    /// Rates the device accepts for its default channel count, ascending, default included.
    pub sample_rates: Vec<u32>,
    /// Buffer sizes the device accepts, ascending.
    pub buffer_sizes: Vec<u32>,
}

/// What to open. `None` fields take the device default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputRequest {
    /// Host (device type) name as listed by [`hosts`]. `None` uses the default host.
    pub host: Option<String>,
    /// Device name as listed by [`output_devices`]. `None` uses the default output.
    pub device: Option<String>,
    /// The listed id, to pick among devices of that name (see [`match_device`]).
    pub device_id: Option<String>,
    pub sample_rate: Option<u32>,
    pub buffer_size: Option<u32>,
    pub channels: Option<u16>,
}

/// Names of the hosts (device types) this platform offers, the default host first.
pub fn hosts() -> Vec<String> {
    let default = cpal::default_host().id().name().to_owned();
    let mut names: Vec<String> = cpal::available_hosts()
        .iter()
        .map(|id| id.name().to_owned())
        .collect();
    names.retain(|n| *n != default);
    names.insert(0, default);
    names
}

/// Lists the default host's output devices. Devices that cannot report a config are left out.
pub fn output_devices() -> Result<Vec<OutputDeviceInfo>, AudioError> {
    output_devices_on(None)
}

/// Lists the output devices of `host` (`None` for the default host). Lists only; opens nothing.
pub fn output_devices_on(host: Option<&str>) -> Result<Vec<OutputDeviceInfo>, AudioError> {
    let host = host_by_name(host)?;
    let devices = host
        .output_devices()
        .map_err(|e| AudioError::Stream(e.to_string()))?;
    let mut listed: Vec<(String, OutputDeviceInfo)> = devices
        .filter_map(|device| Some((device_id(&device), describe(&device)?)))
        .collect();
    // The default may be missing from the list (ALSA's is made up), yet it must be choosable.
    if let Some(default) = concrete_default(&host) {
        let id = device_id(&default);
        if !listed.iter().any(|(other, _)| *other == id) {
            listed.extend(describe(&default).map(|info| (id, info)));
        }
    }
    count_converting_devices(&mut listed);
    Ok(listed.into_iter().map(|(_, info)| info).collect())
}

/// cpal's id as `host:device`; empty when the device cannot say.
fn device_id(device: &cpal::Device) -> String {
    device.id().map(|id| id.to_string()).unwrap_or_default()
}

/// Channels to open a device with: all of them where the count is the card's own, else the
/// default count. A sound server or ALSA plugin takes layouts the card lacks and mixes them down,
/// which would put the headphone cue into the speakers.
pub fn open_channels(id: &str, default: u16, max: u16) -> u16 {
    match id.strip_prefix("alsa:") {
        Some(pcm) if !pcm.starts_with("hw:") => default,
        _ => max,
    }
}

/// A `plughw:` device converts to any layout, so it takes the count of the card behind it.
fn count_converting_devices(listed: &mut [(String, OutputDeviceInfo)]) {
    let cards: Vec<(String, u16)> = listed
        .iter()
        .filter_map(|(id, info)| Some((id.strip_prefix("alsa:hw:")?.to_owned(), info.channels)))
        .collect();
    for (id, info) in listed {
        let card = id.strip_prefix("alsa:plughw:");
        if let Some((_, channels)) = cards.iter().find(|(name, _)| Some(name.as_str()) == card) {
            info.channels = *channels;
        }
    }
}

fn describe(device: &cpal::Device) -> Option<OutputDeviceInfo> {
    let name = device.description().ok()?.name().to_owned();
    let default = device.default_output_config().ok()?;
    let ranges: Vec<cpal::SupportedStreamConfigRange> =
        device.supported_output_configs().ok()?.collect();
    let max_channels = ranges
        .iter()
        .map(|range| range.channels())
        .max()
        .unwrap_or(default.channels());
    let channels = open_channels(&device_id(device), default.channels(), max_channels);
    // Rates and buffers are offered for the ranges of the default channel count in a format the
    // callback fills, the ones `open` can use with the default request.
    let usable: Vec<&cpal::SupportedStreamConfigRange> = ranges
        .iter()
        .filter(|r| rank(r.sample_format()).is_some())
        .filter(|r| r.channels() == default.channels())
        .collect();
    let mut sample_rates: Vec<u32> = COMMON_RATES
        .iter()
        .copied()
        .filter(|rate| {
            usable
                .iter()
                .any(|r| (r.min_sample_rate()..=r.max_sample_rate()).contains(rate))
        })
        .collect();
    let default_rate = default.sample_rate();
    if !sample_rates.contains(&default_rate) {
        sample_rates.push(default_rate);
    }
    sample_rates.sort_unstable();
    let mut buffer_sizes: Vec<u32> = Vec::new();
    for range in &usable {
        match range.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => buffer_sizes.extend(
                COMMON_BUFFERS
                    .iter()
                    .copied()
                    .filter(|b| (*min..=*max).contains(b)),
            ),
            cpal::SupportedBufferSize::Unknown => buffer_sizes.extend(COMMON_BUFFERS),
        }
    }
    buffer_sizes.sort_unstable();
    buffer_sizes.dedup();
    Some(OutputDeviceInfo {
        id: device_id(device),
        name,
        channels,
        default_sample_rate: default_rate,
        sample_rates,
        buffer_sizes,
    })
}

/// What the stream's error callback saw. It only stores: on some hosts it runs on the audio thread.
#[derive(Default)]
struct Counters {
    xruns: AtomicU64,
    stream_errors: AtomicU64,
    lost: AtomicBool,
    realtime_refused: AtomicBool,
}

impl Counters {
    fn note(&self, kind: ErrorKind) {
        match kind {
            ErrorKind::Xrun => {
                self.xruns.fetch_add(1, Relaxed);
            }
            ErrorKind::RealtimeDenied => self.realtime_refused.store(true, Relaxed),
            // The stream renders nothing after these; every other error leaves it running.
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => {
                self.lost.store(true, Relaxed);
            }
            _ => {
                self.stream_errors.fetch_add(1, Relaxed);
            }
        }
    }

    fn health(&self) -> StreamHealth {
        StreamHealth {
            lost: self.lost.load(Relaxed),
            xruns: self.xruns.load(Relaxed),
            errors: self.stream_errors.load(Relaxed),
            realtime_refused: self.realtime_refused.load(Relaxed),
        }
    }
}

pub struct CpalAudioDevice {
    device: cpal::Device,
    id: String,
    name: String,
    config: StreamConfig,
    format: SampleFormat,
    block: usize,
    pairs: OutputPairs,
    monitor: Arc<LatencyMonitor>,
    counters: Arc<Counters>,
    stream: Option<Stream>,
    /// Receives the engine back from the stream's render state when the stream is dropped.
    handback: Option<rtrb::Consumer<Box<dyn AudioCallback>>>,
}

impl CpalAudioDevice {
    /// Opens the requested output on the default host. Fails when no device matches, when the
    /// device has no configuration in a supported format for the request, or when it asks for more than
    /// [`MAX_DEVICE_CHANNELS`] channels. Does not start the stream.
    pub fn open(request: &OutputRequest) -> Result<Self, AudioError> {
        Self::open_with_pairs(request, OutputRouter::new().1)
    }

    /// Like [`CpalAudioDevice::open`], but routes through `pairs`, so a pair selection made before
    /// the device was opened (or on an earlier device) carries over.
    pub fn open_with_pairs(
        request: &OutputRequest,
        pairs: OutputPairs,
    ) -> Result<Self, AudioError> {
        let host = host_by_name(request.host.as_deref())?;
        let wanted_id = request.device_id.as_deref();
        let device = pick_device(&host, wanted_id, request.device.as_deref())?;
        let name = device
            .description()
            .map_err(|e| AudioError::Stream(e.to_string()))?
            .name()
            .to_owned();
        let default = device
            .default_output_config()
            .map_err(|e| AudioError::Unsupported(e.to_string()))?;
        let channels = request.channels.unwrap_or(default.channels());
        if channels == 0 || channels as usize > MAX_DEVICE_CHANNELS {
            return Err(AudioError::Unsupported(format!("{channels} channels")));
        }
        let rate = request.sample_rate.unwrap_or(default.sample_rate());
        let ranges = device
            .supported_output_configs()
            .map_err(|e| AudioError::Unsupported(e.to_string()))?;
        let range = best_range(ranges, channels, rate).ok_or_else(|| {
            AudioError::Unsupported(format!("no usable config for {channels} ch at {rate} Hz"))
        })?;
        let supported = range.with_sample_rate(rate);
        let (buffer_size, block) = match (request.buffer_size, supported.buffer_size()) {
            (Some(frames), cpal::SupportedBufferSize::Range { min, max })
                if (*min..=*max).contains(&frames) =>
            {
                (BufferSize::Fixed(frames), frames as usize)
            }
            (requested, cpal::SupportedBufferSize::Range { min, max }) => {
                // No request, or one the device cannot honour: the nearest supported size to it, so
                // the host's large default period does not set the latency.
                let wanted = requested.unwrap_or(PREFERRED_BUFFER);
                if requested.is_some() {
                    tracing::warn!(wanted, "buffer size not supported, using the nearest");
                }
                let frames = wanted.clamp(*min, *max);
                (BufferSize::Fixed(frames), frames as usize)
            }
            (Some(frames), _) => {
                tracing::warn!(
                    frames,
                    "buffer size not supported, using the device default"
                );
                (BufferSize::Default, DEFAULT_BLOCK)
            }
            (None, _) => (BufferSize::Default, DEFAULT_BLOCK),
        };
        let config = StreamConfig {
            channels,
            sample_rate: rate,
            buffer_size,
        };
        Ok(Self {
            id: device_id(&device),
            device,
            name,
            config,
            format: supported.sample_format(),
            block,
            pairs,
            monitor: Arc::new(LatencyMonitor::default()),
            counters: Arc::new(Counters::default()),
            stream: None,
            handback: None,
        })
    }

    /// Control handle for the master and cue pairs. Settings survive a stop/start.
    pub fn output_pairs(&self) -> OutputPairs {
        self.pairs.clone()
    }

    /// What the data callback owns, and the ring that returns the engine when it is dropped.
    fn render_state(
        &self,
        engine: Box<dyn AudioCallback>,
    ) -> (Render, rtrb::Consumer<Box<dyn AudioCallback>>) {
        let sample_rate = f64::from(self.config.sample_rate);
        let channels = self.config.channels as usize;
        let mut router = OutputRouter::with_pairs(&self.pairs);
        router.prepare(self.block);
        self.monitor.reset();
        self.monitor.configure(sample_rate, self.block);
        let (handback, returned) = rtrb::RingBuffer::new(1);
        let render = Render {
            router,
            engine,
            scratch: vec![vec![0.0; self.block]; channels],
            block: self.block,
            channels,
            monitor: Arc::clone(&self.monitor),
            handback,
            sample_rate,
            configured_frames: self.block,
        };
        (render, returned)
    }

    /// Builds the stream and plays it. On failure `render` is dropped before this returns.
    fn play_stream(&self, render: Render) -> Result<Stream, AudioError> {
        let stream = match self.format {
            SampleFormat::I32 => self.build_stream::<i32>(render),
            SampleFormat::I24 => self.build_stream::<I24>(render),
            SampleFormat::I16 => self.build_stream::<i16>(render),
            SampleFormat::U16 => self.build_stream::<u16>(render),
            // `open` only takes a ranked format, so this is f32.
            _ => self.build_stream::<f32>(render),
        }?;
        stream
            .play()
            .map_err(|e| AudioError::Stream(e.to_string()))?;
        Ok(stream)
    }

    fn build_stream<T>(&self, mut render: Render) -> Result<Stream, AudioError>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = render.channels;
        let counters = Arc::clone(&self.counters);
        self.device
            .build_output_stream::<T, _, _>(
                self.config,
                move |data: &mut [T], info: &OutputCallbackInfo| {
                    render.note_device_latency(data.len() / channels, info);
                    render.run(data);
                },
                move |err: cpal::Error| counters.note(err.kind()),
                None,
            )
            .map_err(|e| AudioError::Stream(e.to_string()))
    }
}

/// The engine a dropped render state returned. The ALSA, WASAPI and CoreAudio backends drop the
/// data callback with a failed stream; one that kept it would leave only silence to hand on.
fn reclaim(handback: &mut rtrb::Consumer<Box<dyn AudioCallback>>) -> Box<dyn AudioCallback> {
    handback.pop().unwrap_or_else(|_| {
        tracing::error!("the audio backend kept the engine; restart OpenMixer to get sound");
        Box::new(Idle)
    })
}

fn host_by_name(name: Option<&str>) -> Result<cpal::Host, AudioError> {
    let Some(wanted) = name else {
        return Ok(cpal::default_host());
    };
    cpal::available_hosts()
        .into_iter()
        .find(|id| id.name() == wanted)
        .ok_or(AudioError::NoDevice)
        .and_then(|id| cpal::host_from_id(id).map_err(|e| AudioError::Stream(e.to_string())))
}

/// The default output without a name, else the device `id` and `name` mean.
fn pick_device(
    host: &cpal::Host,
    id: Option<&str>,
    name: Option<&str>,
) -> Result<cpal::Device, AudioError> {
    let Some(name) = name else {
        return concrete_default(host).ok_or(AudioError::NoDevice);
    };
    // The exact device is found without probing every other one.
    if let Some(device) = id.and_then(|id| by_id(host, id, name)) {
        return Ok(device);
    }
    let mut devices: Vec<cpal::Device> = host
        .output_devices()
        .map_err(|e| AudioError::Stream(e.to_string()))?
        .collect();
    devices.extend(concrete_default(host));
    let listed: Vec<(String, String)> = devices
        .iter()
        .map(|d| (device_id(d), device_name(d)))
        .collect();
    let listed: Vec<(&str, &str)> = listed.iter().map(|(i, n)| (&**i, &**n)).collect();
    let index = match_device(&listed, id, name).ok_or(AudioError::NoDevice)?;
    Ok(devices.swap_remove(index))
}

/// The device with exactly this id, if it still goes by `name`.
fn by_id(host: &cpal::Host, id: &str, name: &str) -> Option<cpal::Device> {
    let default = concrete_default(host).filter(|d| device_id(d) == id);
    let device = default.or_else(|| host.device_by_id(&id.parse().ok()?))?;
    (device_name(&device) == name).then_some(device)
}

fn device_name(device: &cpal::Device) -> String {
    let description = device.description();
    description.map_or_else(|_| String::new(), |d| d.name().to_owned())
}

/// The default output as the device it is now, where the host can name it: a stream on the
/// "follow the default" handle would move to another output by itself.
fn concrete_default(host: &cpal::Host) -> Option<cpal::Device> {
    let default = host.default_output_device()?;
    let listed = default.id().ok().and_then(|id| host.device_by_id(&id));
    Some(listed.unwrap_or(default))
}

/// Everything the cpal data callback needs. Owned by the stream closure. Dropping it (on stop)
/// hands the engine back through `handback` instead of releasing it, so `stop` can return it.
struct Render {
    router: OutputRouter,
    engine: Box<dyn AudioCallback>,
    scratch: Vec<Vec<f32>>,
    block: usize,
    channels: usize,
    monitor: Arc<LatencyMonitor>,
    handback: rtrb::Producer<Box<dyn AudioCallback>>,
    sample_rate: f64,
    /// Frame count the monitor's budget was last configured for.
    configured_frames: usize,
}

/// Stand-in left in a dropped `Render`. Zero-sized, so boxing it does not allocate.
struct Idle;

impl AudioCallback for Idle {
    fn process(&mut self, _: &[&[f32]], outputs: &mut [&mut [f32]]) {
        for out in outputs.iter_mut() {
            out.fill(0.0);
        }
    }
}

impl Render {
    /// Audio thread. Playback minus callback time is this block plus whatever the driver and
    /// hardware add; only the part beyond the block is device latency.
    fn note_device_latency(&self, frames: usize, info: &OutputCallbackInfo) {
        let stamp = info.timestamp();
        let ahead = stamp.playback.duration_since(stamp.callback).as_secs_f64();
        let device_frames = (ahead * self.sample_rate) as usize;
        self.monitor
            .set_device_latency(0, device_frames.saturating_sub(frames));
    }

    /// Audio thread. Renders `data` (interleaved) in blocks of at most `self.block` frames.
    fn run<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        let started = Instant::now();
        let channels = self.channels;
        let frames = data.len() / channels;
        if frames > 0 && frames != self.configured_frames {
            // With the backend's default buffer size the real callback size is only known here.
            self.monitor.configure(self.sample_rate, frames);
            self.configured_frames = frames;
        }
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(self.block);
            {
                let Render {
                    router,
                    engine,
                    scratch,
                    ..
                } = self;
                let mut outs: [&mut [f32]; MAX_DEVICE_CHANNELS] =
                    std::array::from_fn(|_| <&mut [f32]>::default());
                for (slot, buf) in outs.iter_mut().zip(scratch.iter_mut()) {
                    *slot = &mut buf[..n];
                }
                router.process(engine.as_mut(), &mut outs[..channels], n);
            }
            for (c, buf) in self.scratch.iter().enumerate() {
                for (i, sample) in buf[..n].iter().enumerate() {
                    data[(done + i) * channels + c] = to_device(*sample);
                }
            }
            done += n;
        }
        let elapsed_us = started.elapsed().as_secs_f64() * 1.0e6;
        self.monitor.record_callback(elapsed_us, frames);
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        // Hands the engine to the device; the push and the placeholder do not allocate.
        let engine = std::mem::replace(&mut self.engine, Box::new(Idle));
        let _ = self.handback.push(engine);
    }
}

impl AudioDevice for CpalAudioDevice {
    fn start(&mut self, mut callback: Box<dyn AudioCallback>) -> Result<(), StartError> {
        if self.stream.is_some() {
            let error = AudioError::AlreadyRunning;
            return Err(StartError { error, callback });
        }
        callback.prepare(f64::from(self.config.sample_rate), self.block);
        let (render, mut handback) = self.render_state(callback);
        match self.play_stream(render) {
            Ok(stream) => {
                self.stream = Some(stream);
                self.handback = Some(handback);
                Ok(())
            }
            // The failed stream is gone by now, so its render state has handed the engine back.
            Err(error) => Err(StartError {
                error,
                callback: reclaim(&mut handback),
            }),
        }
    }

    fn stop(&mut self) -> Option<Box<dyn AudioCallback>> {
        // Dropping the stream stops the backend and drops its render state, which hands the engine
        // back. `None` only if the backend kept the closure alive.
        let stream = self.stream.take()?;
        let _ = stream.pause();
        drop(stream);
        self.handback.take()?.pop().ok()
    }

    fn is_running(&self) -> bool {
        self.stream.is_some()
    }

    fn health(&self) -> StreamHealth {
        self.counters.health()
    }

    fn name(&self) -> String {
        self.name.clone()
    }

    fn id(&self) -> String {
        self.id.clone()
    }

    fn output_channels(&self) -> u16 {
        self.config.channels
    }

    fn sample_rate(&self) -> f64 {
        f64::from(self.config.sample_rate)
    }

    fn buffer_size(&self) -> usize {
        // The configured size, which becomes the backend's real callback size after the first callback.
        self.monitor.stats().buffer_size
    }

    fn latency_monitor(&self) -> &LatencyMonitor {
        &self.monitor
    }
}

impl Drop for CpalAudioDevice {
    fn drop(&mut self) {
        // The device is going away, so nothing will start the callback again: release it.
        if let Some(mut callback) = self.stop() {
            callback.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_no_alloc::{assert_no_alloc, AllocDisabler};

    #[global_allocator]
    static ALLOCATOR: AllocDisabler = AllocDisabler;

    /// Writes channel c as the constant c + 1, so routing is visible in the interleaved output.
    struct Constants;

    impl AudioCallback for Constants {
        fn process(&mut self, _: &[&[f32]], outputs: &mut [&mut [f32]]) {
            for (c, out) in outputs.iter_mut().enumerate() {
                out.fill((c + 1) as f32);
            }
        }
    }

    fn render(channels: usize, block: usize, pairs: &OutputPairs, frames: usize) -> Vec<f32> {
        let mut router = OutputRouter::with_pairs(pairs);
        router.prepare(block);
        let mut render = Render {
            router,
            engine: Box::new(Constants),
            scratch: vec![vec![0.0; block]; channels],
            block,
            channels,
            monitor: Arc::new(LatencyMonitor::default()),
            handback: rtrb::RingBuffer::new(1).0,
            sample_rate: 48_000.0,
            configured_frames: block,
        };
        let mut data = vec![-9.0_f32; frames * channels];
        render.run(&mut data);
        data
    }

    #[test]
    fn interleaves_master_and_cue_pairs_without_a_device() {
        let (_, pairs) = OutputRouter::new();
        // 4 channels, 100 frames in 32-frame blocks: the last block is short.
        let data = render(4, 32, &pairs, 100);
        for frame in data.chunks(4) {
            assert_eq!(frame, [1.0, 2.0, 3.0, 4.0]);
        }
    }

    #[test]
    fn integer_output_is_converted_without_allocating() {
        let (_, pairs) = OutputRouter::new();
        let mut router = OutputRouter::with_pairs(&pairs);
        router.prepare(32);
        let mut render = Render {
            router,
            engine: Box::new(Constants),
            scratch: vec![vec![0.0; 32]; 2],
            block: 32,
            channels: 2,
            monitor: Arc::new(LatencyMonitor::default()),
            handback: rtrb::RingBuffer::new(1).0,
            sample_rate: 48_000.0,
            configured_frames: 32,
        };
        let (mut short, mut packed) = ([7_i16; 200], [I24::new_unchecked(7); 200]);
        assert_no_alloc(|| {
            render.run(&mut short);
            render.run(&mut packed);
        });
        // The master is 1.0 and 2.0, both at or past full scale.
        assert!(short.iter().all(|&s| s == i16::MAX));
        assert!(packed.iter().all(|s| s.inner() == 8_388_607));
    }

    /// The whole engine behind the real callback wrapper, with a backend that delivers other
    /// frame counts than the prepared block: nothing may allocate. Allocations made by C
    /// libraries do not pass through the Rust allocator and are not seen here.
    #[test]
    fn the_engine_does_not_allocate_through_the_wrapper_at_any_callback_size() {
        let fixture = om_testing::fs::TempDir::new("om_audio");
        let wav = fixture.file("loud.wav");
        om_testing::wav::write_float_wav(&wav, 2, 48_000, &vec![0.9; 2 * 480_000]);
        let (engine, mut audio) = om_engine::DjEngine::new(2);
        audio.prepare(48_000.0, 256);
        for deck in 0..2 {
            engine.deck(deck).load(&wav).expect("loads");
        }
        engine.deck(0).set_keylock(true);
        engine.deck(0).set_rate(1.04);
        engine.mixer().set_eq(1, 0, -48.0);
        for deck in 0..2 {
            engine.deck(deck).play();
        }
        let (_, pairs) = OutputRouter::new();
        let mut router = OutputRouter::with_pairs(&pairs);
        router.prepare(256);
        let mut render = Render {
            router,
            engine: Box::new(audio),
            scratch: vec![vec![0.0; 256]; 4],
            block: 256,
            channels: 4,
            monitor: Arc::new(LatencyMonitor::default()),
            handback: rtrb::RingBuffer::new(1).0,
            sample_rate: 48_000.0,
            configured_frames: 256,
        };
        let mut data = vec![0.0_f32; 4 * 2048];
        let mut peak = 0.0_f32;
        for round in 0..20 {
            for frames in [64, 100, 256, 441, 1024, 2048] {
                // The decoders only run ahead while the callback answers their hand-overs.
                assert!(om_testing::wait::wait_until(
                    std::time::Duration::from_secs(10),
                    om_testing::wait::DEFAULT_POLL,
                    || {
                        let ready = |d| engine.deck(d).buffered_frames() >= 4096;
                        let both = ready(0) && ready(1);
                        if !both {
                            assert_no_alloc(|| render.run(&mut data[..4 * 64]));
                        }
                        both
                    },
                ));
                if round == 10 {
                    engine.mixer().set_master_gain(0.5);
                    engine.deck(1).pause();
                }
                assert_no_alloc(|| render.run(&mut data[..4 * frames]));
                peak = data[..4 * frames].iter().fold(peak, |p, s| p.max(s.abs()));
            }
        }
        assert!(peak > 0.4 && peak <= 1.0, "audible and limited: {peak}");
    }

    #[test]
    fn budget_follows_the_frames_the_backend_delivers() {
        let (_, pairs) = OutputRouter::new();
        let mut router = OutputRouter::with_pairs(&pairs);
        router.prepare(512);
        let monitor = Arc::new(LatencyMonitor::default());
        // `start` assumes the 512-frame default when the backend picks the buffer size.
        monitor.configure(48_000.0, 512);
        let (handback, _) = rtrb::RingBuffer::new(1);
        let mut render = Render {
            router,
            engine: Box::new(Constants),
            scratch: vec![vec![0.0; 512]; 2],
            block: 512,
            channels: 2,
            monitor: Arc::clone(&monitor),
            handback,
            sample_rate: 48_000.0,
            configured_frames: 512,
        };
        // The backend now delivers 256-frame callbacks.
        let mut data = vec![0.0_f32; 256 * 2];
        render.run(&mut data);
        let stats = monitor.stats();
        assert_eq!(stats.buffer_size, 256);
        assert!((stats.budget_us - 1.0e6 * 256.0 / 48_000.0).abs() < 1e-6);
    }

    #[test]
    fn only_a_gone_stream_counts_as_lost() {
        let counters = Counters::default();
        // Some hosts report errors on the audio thread.
        assert_no_alloc(|| {
            counters.note(ErrorKind::Xrun);
            counters.note(ErrorKind::RealtimeDenied);
            counters.note(ErrorKind::BackendError);
        });
        let expected = StreamHealth {
            lost: false,
            xruns: 1,
            errors: 1,
            realtime_refused: true,
        };
        assert_eq!(counters.health(), expected);
        for gone in [ErrorKind::DeviceNotAvailable, ErrorKind::StreamInvalidated] {
            let counters = Counters::default();
            counters.note(gone);
            assert!(counters.health().lost, "{gone:?}");
        }
    }

    #[test]
    fn two_channel_output_carries_master_only() {
        let (_, pairs) = OutputRouter::new();
        let data = render(2, 64, &pairs, 10);
        for frame in data.chunks(2) {
            assert_eq!(frame, [1.0, 2.0]);
        }
    }

    #[test]
    fn engine_is_handed_back_when_the_render_state_drops() {
        struct Flag(Arc<std::sync::atomic::AtomicBool>);
        impl AudioCallback for Flag {
            fn process(&mut self, _: &[&[f32]], outputs: &mut [&mut [f32]]) {
                for out in outputs.iter_mut() {
                    out.fill(0.0);
                }
            }
            fn release(&mut self) {
                self.0.store(true, Relaxed);
            }
        }
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (_, pairs) = OutputRouter::new();
        let mut router = OutputRouter::with_pairs(&pairs);
        router.prepare(16);
        let (handback_tx, mut handback_rx) = rtrb::RingBuffer::new(1);
        let render = Render {
            router,
            engine: Box::new(Flag(Arc::clone(&released))),
            scratch: vec![vec![0.0; 16]; 2],
            block: 16,
            channels: 2,
            monitor: Arc::new(LatencyMonitor::default()),
            handback: handback_tx,
            sample_rate: 48_000.0,
            configured_frames: 16,
        };
        drop(render);
        assert!(
            !released.load(Relaxed),
            "dropping the render state does not release"
        );
        let mut engine = reclaim(&mut handback_rx);
        engine.release();
        assert!(released.load(Relaxed));
    }
}
