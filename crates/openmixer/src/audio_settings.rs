//! The audio settings model over the om-audio output
//! backends, plus the device restore that `AppPreferencesTargets` asks for at start-up.
//!
//! [`OutputSettings`] owns the open device and its callback. A change (device type, output device,
//! rate, buffer) stops the device, takes the callback back, opens the new setup and starts the
//! callback again. If the new setup fails to open or start, the previous one is reopened. If that
//! fails too, the callback is kept and the next device that opens is started with it. Every output
//! channel the card really has is opened (up to [`MAX_OUTPUTS`]; a sound server's default count),
//! so the master and cue pair choice happens in the routing, not in the device.
//!
//! Tests use [`MockBackend`] only. [`CpalBackend`] is the real one, used by the binary. A device
//! that goes away is reopened by [`OutputWatch`] (see `recovery`); no other device is chosen.

mod recovery;
pub use recovery::{OutputWatch, RETRY_INTERVAL};

use crate::app_targets::AudioDeviceControl;
use crate::device_choices;
use crate::error::AppError;
use om_audio::StreamHealth;
use om_audio::{
    hosts, output_devices_on, AudioCallback, AudioDevice, AudioError, CpalAudioDevice,
    LatencyStats, MockAudioDevice, OutputDeviceInfo, OutputPairs, OutputRequest, OutputRouter,
    StartError,
};
use om_core::sync::LockExt;
use om_ui::settings::{
    AudioSettingsModel, AudioStats, DeviceChoice, SettingsError, SettingsResult,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// The most outputs a device is opened with; pairs past the chosen ones stay silent.
pub const MAX_OUTPUTS: u16 = om_audio::MAX_DEVICE_CHANNELS as u16;

/// The host name of the silent mock. Its setups never replace a stored real one.
const MOCK_HOST: &str = "Mock";

/// Enumerates and opens output devices. Listing must not open anything.
pub trait OutputBackend: Send {
    /// Device types (hosts), the default first.
    fn hosts(&self) -> Vec<String>;
    fn devices(&self, host: &str) -> Result<Vec<OutputDeviceInfo>, AudioError>;
    /// Opens the device described by `request`, routing through `pairs`. Does not start it.
    fn open(
        &self,
        request: &OutputRequest,
        pairs: &OutputPairs,
    ) -> Result<Box<dyn AudioDevice>, AudioError>;
}

/// The cpal backend the binary uses.
pub struct CpalBackend;

impl OutputBackend for CpalBackend {
    fn hosts(&self) -> Vec<String> {
        hosts()
    }

    fn devices(&self, host: &str) -> Result<Vec<OutputDeviceInfo>, AudioError> {
        output_devices_on(Some(host))
    }

    fn open(
        &self,
        request: &OutputRequest,
        pairs: &OutputPairs,
    ) -> Result<Box<dyn AudioDevice>, AudioError> {
        let device = CpalAudioDevice::open_with_pairs(request, pairs.clone())?;
        Ok(Box::new(device))
    }
}

/// A fixed set of devices with no hardware. Tests drive [`OutputSettings`] over it.
pub struct MockBackend {
    pub host: String,
    pub devices: Vec<OutputDeviceInfo>,
}

impl Default for MockBackend {
    fn default() -> Self {
        Self {
            host: MOCK_HOST.to_owned(),
            devices: vec![
                OutputDeviceInfo {
                    id: "Mock Output".to_owned(),
                    name: "Mock Output".to_owned(),
                    channels: 4,
                    default_sample_rate: 48_000,
                    sample_rates: vec![44_100, 48_000, 96_000],
                    buffer_sizes: vec![128, 256, 512, 1024],
                },
                OutputDeviceInfo {
                    id: "Mock Stereo".to_owned(),
                    name: "Mock Stereo".to_owned(),
                    channels: 2,
                    default_sample_rate: 44_100,
                    sample_rates: vec![44_100, 48_000],
                    buffer_sizes: vec![256, 512],
                },
            ],
        }
    }
}

impl OutputBackend for MockBackend {
    fn hosts(&self) -> Vec<String> {
        vec![self.host.clone()]
    }

    fn devices(&self, host: &str) -> Result<Vec<OutputDeviceInfo>, AudioError> {
        if host == self.host {
            Ok(self.devices.clone())
        } else {
            Err(AudioError::NoDevice)
        }
    }

    fn open(
        &self,
        request: &OutputRequest,
        _pairs: &OutputPairs,
    ) -> Result<Box<dyn AudioDevice>, AudioError> {
        if request.host.as_deref().is_some_and(|h| h != self.host) {
            return Err(AudioError::NoDevice);
        }
        let info = match request.device.as_deref() {
            None => self.devices.first(),
            Some(name) => device_choices::find(&self.devices, request.device_id.as_deref(), name),
        }
        .ok_or(AudioError::NoDevice)?;
        let rate = request.sample_rate.unwrap_or(info.default_sample_rate);
        if !info.sample_rates.contains(&rate) {
            return Err(AudioError::Unsupported(format!("{rate} Hz")));
        }
        let buffer = request.buffer_size.unwrap_or(512);
        if !info.buffer_sizes.contains(&buffer) {
            return Err(AudioError::Unsupported(format!("{buffer} samples")));
        }
        let channels = request.channels.unwrap_or(info.channels);
        if channels == 0 || channels > info.channels {
            return Err(AudioError::Unsupported(format!("{channels} channels")));
        }
        Ok(Box::new(Paced {
            inner: MockAudioDevice::new(f64::from(rate), buffer as usize, 0, usize::from(channels)),
            id: info.id.clone(),
            name: info.name.clone(),
        }))
    }
}

/// The mock, paced in real time into memory when started. Nothing reaches a sound card.
struct Paced {
    inner: MockAudioDevice,
    id: String,
    name: String,
}

impl AudioDevice for Paced {
    fn start(&mut self, callback: Box<dyn AudioCallback>) -> Result<(), StartError> {
        self.inner.start(callback)?;
        self.inner.start_realtime();
        Ok(())
    }

    fn stop(&mut self) -> Option<Box<dyn AudioCallback>> {
        self.inner.stop_realtime();
        self.inner.stop()
    }

    fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    fn name(&self) -> String {
        self.name.clone()
    }

    fn id(&self) -> String {
        self.id.clone()
    }

    fn output_channels(&self) -> u16 {
        self.inner.output_channels()
    }

    fn sample_rate(&self) -> f64 {
        self.inner.sample_rate()
    }

    fn buffer_size(&self) -> usize {
        self.inner.buffer_size()
    }

    fn latency_monitor(&self) -> &om_audio::LatencyMonitor {
        self.inner.latency_monitor()
    }
}

/// The setup the open device was made with, fully resolved (no defaults left).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub host: String,
    pub device: String,
    /// Which of the devices of that name; empty in states stored by earlier versions.
    pub device_id: String,
    pub sample_rate: u32,
    pub buffer_size: u32,
    pub channels: u16,
}

impl Current {
    /// The stored form (`AudioPrefs::device_state`).
    pub fn encode(&self) -> String {
        json!({
            "host": self.host,
            "device": self.device,
            "deviceId": self.device_id,
            "sampleRate": self.sample_rate,
            "bufferSize": self.buffer_size,
            "channels": self.channels,
        })
        .to_string()
    }

    /// Parses the stored form. `None` for anything else, including an empty string.
    pub fn decode(state: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(state).ok()?;
        let num = |key: &str| v.get(key).and_then(Value::as_u64);
        let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            host: text("host")?,
            device: text("device")?,
            device_id: text("deviceId").unwrap_or_default(),
            sample_rate: u32::try_from(num("sampleRate")?).ok()?,
            buffer_size: u32::try_from(num("bufferSize")?).ok()?,
            channels: u16::try_from(num("channels")?).ok()?,
        })
    }

    /// The channel count is left to the device list: a stored one may be a wrong one.
    fn request(&self) -> OutputRequest {
        OutputRequest {
            host: Some(self.host.clone()),
            device: Some(self.device.clone()),
            device_id: (!self.device_id.is_empty()).then(|| self.device_id.clone()),
            sample_rate: Some(self.sample_rate),
            buffer_size: Some(self.buffer_size),
            channels: None,
        }
    }
}

/// The open output and everything the settings page reads from it.
pub struct OutputSettings {
    backend: Box<dyn OutputBackend>,
    pairs: OutputPairs,
    device: Option<Box<dyn AudioDevice>>,
    current: Option<Current>,
    /// The callback while no device runs it, kept for the next one that opens.
    parked: Option<Box<dyn AudioCallback>>,
    /// Devices of `listed_host`, refreshed when the host changes and by [`Self::refresh`].
    listing: Vec<OutputDeviceInfo>,
    listed_host: String,
    /// What the DJ should know about the output, until they choose one.
    notice: Option<String>,
    /// False for the mock: what is chosen there is not stored.
    remember: bool,
    /// The device being waited for after it went away.
    lost: Option<recovery::Lost>,
    /// The open device's health as last logged.
    seen: StreamHealth,
}

impl OutputSettings {
    /// Creates the model with no device open. `pairs` is the routing handle the device owner
    /// reads; it survives device changes because each device is opened through it.
    pub fn new(backend: Box<dyn OutputBackend>) -> Self {
        Self {
            backend,
            pairs: OutputRouter::new().1,
            device: None,
            current: None,
            parked: None,
            listing: Vec::new(),
            listed_host: String::new(),
            notice: None,
            remember: true,
            lost: None,
            seen: StreamHealth::default(),
        }
    }

    /// Keeps choices made here out of the stored state (the `--mock-device` output).
    pub fn without_memory(mut self) -> Self {
        self.remember = false;
        self
    }

    /// What is wrong with the output, in words for the window.
    pub fn notice(&self) -> Option<String> {
        match &self.lost {
            Some(lost) => Some(format!("{} disconnected. Reconnecting…", lost.setup.device)),
            None => self.notice.clone(),
        }
    }

    /// The routing handle shared by every device this model opens.
    pub fn pairs(&self) -> OutputPairs {
        self.pairs.clone()
    }

    pub fn device(&self) -> Option<&dyn AudioDevice> {
        self.device.as_deref()
    }

    pub fn current(&self) -> Option<&Current> {
        self.current.as_ref()
    }

    /// Re-reads the device list of the selected host (called when the Audio page opens).
    pub fn refresh(&mut self) {
        self.list(self.selected_host());
    }

    fn list(&mut self, host: String) {
        let mut listing = self.backend.devices(&host).unwrap_or_default();
        // A busy card cannot be asked about itself, so keep the open one in a fresh list.
        let open = self.current.as_ref().filter(|c| c.host == host);
        if let Some(open) = open.and_then(|c| self.info_for(c)) {
            if !listing
                .iter()
                .any(|d| device_choices::key(d) == device_choices::key(open))
            {
                listing.push(open.clone());
            }
        }
        self.listing = listing;
        self.listed_host = host;
    }

    /// Opens the stored setup when `saved` decodes and opens, else the default output, saying
    /// which device is missing. Returns the error of the default open when both fail.
    pub fn start_up(&mut self, saved: &str) -> Result<(), AppError> {
        let stored = Current::decode(saved).filter(|s| self.could_exist(s));
        if let Some(stored) = &stored {
            if self.change(stored.request()).is_ok() {
                return Ok(());
            }
        }
        self.change(Self::default_of(self.default_host()))?;
        self.notice = stored.and_then(|s| self.fallback_notice(&s.device));
        Ok(())
    }

    /// A mock setup stored by an earlier version means nothing to real hardware.
    fn could_exist(&self, stored: &Current) -> bool {
        stored.host != MOCK_HOST || self.backend.hosts().iter().any(|h| h == MOCK_HOST)
    }

    fn fallback_notice(&self, wanted: &str) -> Option<String> {
        let used = &self.current.as_ref()?.device;
        Some(if used == wanted {
            format!("{wanted} did not open as saved. Using its own settings.")
        } else {
            format!("{wanted} is not available. Using {used}.")
        })
    }

    /// Starts the callback on the open device. When none is open or it cannot start, the device is
    /// closed and the callback kept for the next one.
    pub fn start(&mut self, callback: Box<dyn AudioCallback>) -> Result<(), AppError> {
        if self.device.as_ref().is_some_and(|d| d.is_running()) {
            return Err(AudioError::AlreadyRunning.into());
        }
        self.parked = Some(callback);
        let mut device = self.device.take().ok_or(AppError::NoAudioDevice)?;
        if let Err(error) = self.start_parked(device.as_mut()) {
            self.current = None;
            return Err(error.into());
        }
        self.device = Some(device);
        Ok(())
    }

    /// Stops the device and hands the callback back, for the owner to release or restart.
    pub fn stop(&mut self) -> Option<Box<dyn AudioCallback>> {
        let running = self.device.as_mut().and_then(|d| d.stop());
        running.or_else(|| self.parked.take())
    }

    /// Ends the output for good. Only this releases the callback; no device is open or waited
    /// for afterwards.
    pub fn shutdown(&mut self) {
        let engine = self.stop();
        self.device = None;
        self.current = None;
        self.lost = None;
        if let Some(mut callback) = engine {
            callback.release();
        }
    }

    /// The latency and load readout for the header and settings page. Zero sample rate when
    /// nothing plays: no device, or a lost one.
    pub fn stats(&self) -> AudioStats {
        let health = self.health();
        match self.device.as_deref() {
            Some(device) if !health.lost => {
                let mut stats = to_stats(&device.latency_stats());
                // Late callbacks and the underruns only the backend sees.
                stats.xrun_count += health.xruns;
                stats
            }
            _ => AudioStats::default(),
        }
    }

    /// Output channels of the open device; 0 when none is open.
    pub fn output_channels(&self) -> usize {
        self.current.as_ref().map_or(0, |c| usize::from(c.channels))
    }

    /// The host the settings name: the open one, else the last one listed.
    fn selected_host(&self) -> String {
        match &self.current {
            Some(c) => c.host.clone(),
            None if !self.listed_host.is_empty() => self.listed_host.clone(),
            None => self.default_host(),
        }
    }

    fn default_host(&self) -> String {
        self.backend.hosts().into_iter().next().unwrap_or_default()
    }

    fn info_for(&self, current: &Current) -> Option<&OutputDeviceInfo> {
        let id = Some(&*current.device_id).filter(|id| !id.is_empty());
        device_choices::find(&self.listing, id, &current.device)
    }

    /// The request for `host`'s default output.
    fn default_of(host: String) -> OutputRequest {
        OutputRequest {
            host: Some(host),
            ..OutputRequest::default()
        }
    }

    /// The count to open a listed device with; the default device keeps its own.
    fn channels_for(&self, request: &OutputRequest) -> Option<u16> {
        let name = request.device.as_deref()?;
        device_choices::find(&self.listing, request.device_id.as_deref(), name)
            .map(|info| info.channels.min(MAX_OUTPUTS))
    }

    /// Stops the open device, opens `request` and restarts the callback there. On failure the
    /// previous setup is reopened and the error is returned.
    fn change(&mut self, request: OutputRequest) -> Result<(), AppError> {
        let host = request.host.clone().unwrap_or_default();
        if self.current.as_ref().map(|c| c.host.as_str()) != Some(host.as_str()) {
            self.list(host);
        }
        // A device that just went away is waited for, not restored.
        self.note_loss(Instant::now());
        let previous = self.current.clone();
        self.close();
        let Err(error) = self.open(&request) else {
            self.notice = None;
            self.lost = None;
            return Ok(());
        };
        let Some(previous) = previous else {
            return Err(error.into());
        };
        match self.open(&previous.request()) {
            Ok(()) => Err(error.into()),
            Err(restore) => {
                self.wait_for(previous, Instant::now());
                Err(AppError::AudioRestore { error, restore })
            }
        }
    }

    /// Reopens the open device with one thing `edit`ed.
    fn reopen(&mut self, edit: impl FnOnce(&mut OutputRequest)) -> SettingsResult<()> {
        let current = self
            .current
            .as_ref()
            .ok_or_else(|| audio_refused(AppError::NoAudioDevice))?;
        let mut request = current.request();
        edit(&mut request);
        self.change(request).map_err(audio_refused)
    }

    /// Stops and closes the open device, keeping its callback.
    fn close(&mut self) {
        self.parked = self.stop();
        self.device = None;
        self.current = None;
    }

    /// Opens `request` and starts the kept callback on it, if there is one.
    fn open(&mut self, request: &OutputRequest) -> Result<(), AudioError> {
        let host = request.host.clone().unwrap_or_default();
        if host != self.listed_host {
            self.list(host.clone());
        }
        let request = OutputRequest {
            // An unlisted device keeps the count asked for.
            channels: self.channels_for(request).or(request.channels),
            ..request.clone()
        };
        let mut device = self.backend.open(&request, &self.pairs)?;
        self.start_parked(device.as_mut())?;
        self.current = Some(Current {
            host,
            device: device.name(),
            device_id: device.id(),
            sample_rate: device.sample_rate().round() as u32,
            buffer_size: u32::try_from(device.buffer_size()).unwrap_or(u32::MAX),
            channels: device.output_channels(),
        });
        self.device = Some(device);
        self.seen = StreamHealth::default();
        Ok(())
    }

    /// Starts the kept callback on `device`; on failure it stays kept.
    fn start_parked(&mut self, device: &mut dyn AudioDevice) -> Result<(), AudioError> {
        let Some(callback) = self.parked.take() else {
            return Ok(());
        };
        device.start(callback).map_err(|failed| {
            self.parked = Some(failed.callback);
            failed.error
        })
    }
}

impl Drop for OutputSettings {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The settings page sees an audio failure as the audio layer's error, shown as its text.
fn audio_refused(error: AppError) -> SettingsError {
    SettingsError::Audio(Box::new(error))
}

fn to_stats(s: &LatencyStats) -> AudioStats {
    AudioStats {
        sample_rate: s.sample_rate,
        buffer_size: s.buffer_size,
        output_latency_ms: s.output_latency_ms,
        round_trip_latency_ms: s.round_trip_latency_ms,
        cpu_load: s.cpu_load,
        max_callback_us: s.max_callback_us,
        budget_us: s.budget_us,
        xrun_count: s.xrun_count,
    }
}

impl AudioDeviceControl for OutputSettings {
    fn current_state(&self) -> String {
        self.current
            .as_ref()
            .map(Current::encode)
            .unwrap_or_default()
    }

    fn initialise(&mut self, state: &str) -> Result<(), AppError> {
        let stored = Current::decode(state).ok_or(AppError::UnreadableAudioState)?;
        self.change(stored.request())
    }
}

/// The settings page's view of an [`OutputSettings`] shared with the window and the readout.
#[derive(Clone)]
pub struct SharedOutput(pub Arc<Mutex<OutputSettings>>);

impl SharedOutput {
    pub fn new(settings: OutputSettings) -> Self {
        Self(Arc::new(Mutex::new(settings)))
    }

    pub fn lock(&self) -> MutexGuard<'_, OutputSettings> {
        self.0.lock_unpoisoned()
    }
}

impl AudioSettingsModel for SharedOutput {
    fn device_types(&self) -> Vec<String> {
        let settings = self.lock();
        settings.backend.hosts()
    }

    fn device_type(&self) -> String {
        self.lock().selected_host()
    }

    fn set_device_type(&mut self, device_type: &str) -> SettingsResult<()> {
        let mut settings = self.lock();
        if !settings.backend.hosts().iter().any(|h| h == device_type) {
            return Err(audio_refused(AppError::UnknownDeviceType(
                device_type.to_owned(),
            )));
        }
        let request = OutputSettings::default_of(device_type.to_owned());
        settings.change(request).map_err(audio_refused)
    }

    fn output_devices(&self) -> Vec<DeviceChoice> {
        device_choices::choices(&self.lock().listing)
    }

    fn output_device(&self) -> String {
        let settings = self.lock();
        let Some(current) = &settings.current else {
            return String::new();
        };
        match settings.info_for(current) {
            Some(listed) => device_choices::key(listed).to_owned(),
            None => current.device.clone(),
        }
    }

    fn set_output_device(&mut self, key: &str) -> SettingsResult<()> {
        let mut settings = self.lock();
        let listed = settings
            .listing
            .iter()
            .find(|d| device_choices::key(d) == key);
        let (device, device_id) = match listed {
            Some(d) => (
                d.name.clone(),
                Some(d.id.clone()).filter(|id| !id.is_empty()),
            ),
            None => (key.to_owned(), None),
        };
        let request = OutputRequest {
            device: Some(device),
            device_id,
            ..OutputSettings::default_of(settings.selected_host())
        };
        settings.change(request).map_err(audio_refused)
    }

    fn sample_rates(&self) -> Vec<u32> {
        let settings = self.lock();
        let current = settings.current.as_ref();
        let info = current.and_then(|c| settings.info_for(c));
        info.map(|i| i.sample_rates.clone()).unwrap_or_default()
    }

    fn sample_rate(&self) -> u32 {
        self.lock().current.as_ref().map_or(0, |c| c.sample_rate)
    }

    fn set_sample_rate(&mut self, rate: u32) -> SettingsResult<()> {
        self.lock()
            .reopen(|request| request.sample_rate = Some(rate))
    }

    fn buffer_sizes(&self) -> Vec<u32> {
        let settings = self.lock();
        let current = settings.current.as_ref();
        let info = current.and_then(|c| settings.info_for(c));
        info.map(|i| i.buffer_sizes.clone()).unwrap_or_default()
    }

    fn buffer_size(&self) -> u32 {
        self.lock().current.as_ref().map_or(0, |c| c.buffer_size)
    }

    fn set_buffer_size(&mut self, samples: u32) -> SettingsResult<()> {
        self.lock()
            .reopen(|request| request.buffer_size = Some(samples))
    }

    fn output_channels(&self) -> usize {
        self.lock().output_channels()
    }

    fn state_string(&self) -> String {
        let settings = self.lock();
        if !settings.remember {
            return String::new();
        }
        settings.current_state()
    }
}
