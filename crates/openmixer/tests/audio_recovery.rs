//! Devices that refuse to open or to start: the engine must survive all of them. The backend is a
//! fake over `MockAudioDevice`, so nothing reaches a sound card.

use om_audio::{
    AudioCallback, AudioDevice, AudioError, LatencyMonitor, MockAudioDevice, OutputDeviceInfo,
    OutputPairs, OutputRequest, StartError,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_ui::settings::AudioSettingsModel;
use openmixer::audio_settings::{Current, OutputBackend, OutputSettings, SharedOutput};
use openmixer::composition::AppComposition;
use openmixer::startup::{start_or_stay_silent, OpenedOutput};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEVICES: [&str; 3] = ["First", "Second", "Third"];
/// What the fake devices open with when no count is asked for, below their maximum of 8.
const DEFAULT_CHANNELS: u16 = 2;

/// Which devices refuse, by name. Tests change these between device changes.
#[derive(Default)]
struct Faults {
    open: Vec<&'static str>,
    start: Vec<&'static str>,
}

#[derive(Clone, Default)]
struct FakeBackend(Arc<Mutex<Faults>>);

impl FakeBackend {
    fn refuse(&self, open: &[&'static str], start: &[&'static str]) {
        let mut faults = self.0.lock().expect("faults");
        faults.open = open.to_vec();
        faults.start = start.to_vec();
    }
}

impl OutputBackend for FakeBackend {
    fn hosts(&self) -> Vec<String> {
        vec!["Fake".to_owned()]
    }

    fn default_device(&self, _host: &str) -> Option<String> {
        Some(DEVICES[0].to_owned())
    }

    fn devices(&self, _host: &str) -> Result<Vec<OutputDeviceInfo>, AudioError> {
        Ok(DEVICES
            .iter()
            .map(|name| OutputDeviceInfo {
                name: (*name).to_owned(),
                max_channels: 8,
                default_sample_rate: 48_000,
                sample_rates: vec![44_100, 48_000],
                buffer_sizes: vec![256, 512],
            })
            .collect())
    }

    fn open(
        &self,
        request: &OutputRequest,
        _pairs: &OutputPairs,
    ) -> Result<Box<dyn AudioDevice>, AudioError> {
        let wanted = request.device.as_deref().ok_or(AudioError::NoDevice)?;
        let name = *DEVICES
            .iter()
            .find(|d| **d == wanted)
            .ok_or(AudioError::NoDevice)?;
        let faults = self.0.lock().expect("faults");
        if faults.open.contains(&name) {
            return Err(AudioError::Stream(format!("{name} will not open")));
        }
        let channels = request.channels.unwrap_or(DEFAULT_CHANNELS);
        if channels == 0 {
            return Err(AudioError::Unsupported("0 channels".to_owned()));
        }
        let rate = f64::from(request.sample_rate.unwrap_or(48_000));
        let block = request.buffer_size.unwrap_or(256) as usize;
        Ok(Box::new(FakeDevice {
            mock: MockAudioDevice::new(rate, block, 0, usize::from(channels)),
            name,
            refuses_start: faults.start.contains(&name),
        }))
    }
}

/// A mock that renders on its own thread once started, or refuses to start.
struct FakeDevice {
    mock: MockAudioDevice,
    name: &'static str,
    refuses_start: bool,
}

impl AudioDevice for FakeDevice {
    fn start(&mut self, callback: Box<dyn AudioCallback>) -> Result<(), StartError> {
        if self.refuses_start {
            let error = AudioError::Stream(format!("{} will not start", self.name));
            return Err(StartError { error, callback });
        }
        self.mock.start(callback)?;
        self.mock.start_realtime();
        Ok(())
    }

    fn stop(&mut self) -> Option<Box<dyn AudioCallback>> {
        self.mock.stop()
    }

    fn is_running(&self) -> bool {
        self.mock.is_running()
    }

    fn name(&self) -> String {
        self.name.to_owned()
    }

    fn output_channels(&self) -> u16 {
        self.mock.output_channels()
    }

    fn sample_rate(&self) -> f64 {
        self.mock.sample_rate()
    }

    fn buffer_size(&self) -> usize {
        self.mock.buffer_size()
    }

    fn latency_monitor(&self) -> &LatencyMonitor {
        self.mock.latency_monitor()
    }
}

/// The one engine of a test: its blocks and releases are counted.
#[derive(Clone, Default)]
struct Engine {
    blocks: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
}

impl AudioCallback for Engine {
    fn process(&mut self, _inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        for out in outputs.iter_mut() {
            out.fill(0.0);
        }
        self.blocks.fetch_add(1, SeqCst);
    }

    fn release(&mut self) {
        self.released.fetch_add(1, SeqCst);
    }
}

impl Engine {
    /// True once further blocks arrive, so the engine is on a running device.
    fn is_rendering(&self) -> bool {
        let seen = self.blocks.load(SeqCst);
        wait_until(Duration::from_secs(5), DEFAULT_POLL, || {
            self.blocks.load(SeqCst) > seen
        })
    }

    fn releases(&self) -> usize {
        self.released.load(SeqCst)
    }
}

fn output(backend: &FakeBackend) -> SharedOutput {
    SharedOutput::new(OutputSettings::new(Box::new(backend.clone())))
}

/// The default device running a fresh engine.
fn running() -> (FakeBackend, SharedOutput, Engine) {
    let backend = FakeBackend::default();
    let output = output(&backend);
    let engine = Engine::default();
    output.lock().start_up("").expect("opens");
    output
        .lock()
        .start(Box::new(engine.clone()))
        .expect("starts");
    assert!(engine.is_rendering());
    (backend, output, engine)
}

#[test]
fn a_device_that_will_not_start_gives_the_engine_back_to_the_previous_one() {
    let (backend, mut output, engine) = running();
    backend.refuse(&[], &["Second"]);

    let error = output.set_output_device("Second").expect_err("refused");

    assert!(error.to_string().contains("Second will not start"));
    assert_eq!(output.output_device(), "First");
    assert!(engine.is_rendering(), "the same engine runs again");
    assert_eq!(engine.releases(), 0);
}

#[test]
fn the_engine_waits_out_two_failures_and_runs_on_a_third_choice() {
    let (backend, mut output, engine) = running();
    backend.refuse(&["First"], &["Second"]);

    let error = output.set_output_device("Second").expect_err("refused");
    assert!(error.to_string().contains("restoring the previous setup"));
    assert_eq!(output.output_device(), "", "nothing is open");
    assert_eq!(output.lock().stats().sample_rate, 0.0);
    assert_eq!(engine.releases(), 0, "the engine is kept");

    output.set_output_device("Third").expect("opens");
    assert!(engine.is_rendering());
    assert_eq!(engine.releases(), 0);
}

#[test]
fn the_engine_is_released_once_when_the_output_ends() {
    let (_backend, output, engine) = running();
    output.lock().shutdown();
    assert_eq!(engine.releases(), 1);
    drop(output);
    assert_eq!(engine.releases(), 1);
}

#[test]
fn a_kept_engine_is_released_when_the_output_is_dropped() {
    let (backend, mut output, engine) = running();
    backend.refuse(&["First", "Second"], &[]);
    output.set_output_device("Second").expect_err("refused");
    drop(output);
    assert_eq!(engine.releases(), 1);
}

#[test]
fn a_second_start_is_refused_and_leaves_the_running_engine() {
    let (_backend, output, engine) = running();
    let error = output
        .lock()
        .start(Box::new(Engine::default()))
        .expect_err("already running");
    assert!(error.to_string().contains("already running"));
    assert!(engine.is_rendering());
}

#[test]
fn a_first_start_stores_the_channels_the_device_opened_with() {
    let (_backend, output, _engine) = running();
    let stored = Current::decode(&output.state_string()).expect("state");
    assert_eq!(stored.channels, DEFAULT_CHANNELS);
    assert_eq!(output.output_channels(), usize::from(DEFAULT_CHANNELS));
}

#[test]
fn a_stored_count_of_zero_channels_recovers_on_the_same_device() {
    let backend = FakeBackend::default();
    let output = output(&backend);
    let stored = Current {
        host: "Fake".to_owned(),
        device: "Second".to_owned(),
        sample_rate: 44_100,
        buffer_size: 512,
        channels: 0,
    };

    output.lock().start_up(&stored.encode()).expect("opens");

    let now = output.lock().current().cloned().expect("open");
    let expected = Current {
        channels: DEFAULT_CHANNELS,
        ..stored
    };
    assert_eq!(now, expected);
}

/// The window's launch: the app's own engine on an output whose default device will not start.
fn launch(
    backend: &FakeBackend,
    must_sound: bool,
) -> Result<(SharedOutput, Option<String>), String> {
    backend.refuse(&[], &["First"]);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut composition = AppComposition::new(&dir.path().join("preferences.json"), None);
    let audio = composition.take_audio().expect("audio side");
    let output = output(backend);
    output.lock().start_up("").expect("the device opens");
    let opened = OpenedOutput {
        output,
        banner: None,
        started_with: None,
    };
    start_or_stay_silent(&mut composition, opened, audio, must_sound).map_err(|e| e.to_string())
}

#[test]
fn a_failed_start_at_launch_keeps_the_app_up_and_says_why() {
    let backend = FakeBackend::default();

    let (mut output, banner) = launch(&backend, false).expect("the window opens");

    let banner = banner.expect("a banner");
    assert!(banner.contains("First will not start"), "{banner}");
    assert!(output.lock().device().is_none());
    assert_eq!(output.output_devices().len(), DEVICES.len());
    output.set_output_device("Second").expect("opens");
    assert!(output.lock().device().is_some_and(|d| d.is_running()));
}

#[test]
fn a_check_fails_when_its_device_will_not_start() {
    let error = launch(&FakeBackend::default(), true)
        .err()
        .expect("a check needs sound");
    assert!(error.contains("First will not start"), "{error}");
}
