//! A fake output backend over `MockAudioDevice`, so nothing reaches a sound card, and the one
//! engine a test moves between its devices.

#![allow(dead_code)] // why: each test binary uses its own part

use om_audio::{
    match_device, open_channels, AudioCallback, AudioDevice, AudioError, LatencyMonitor,
    MockAudioDevice, OutputDeviceInfo, OutputPairs, OutputRequest, StartError, StreamHealth,
};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use openmixer::audio_settings::{OutputBackend, OutputSettings, SharedOutput};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// One card or server device as the fake host reports it.
#[derive(Clone)]
pub struct Card {
    pub id: String,
    pub name: String,
    /// The count it opens with when none is asked for.
    pub default_channels: u16,
    /// The most it accepts.
    pub max_channels: u16,
}

pub fn card(id: &str, name: &str, max_channels: u16) -> Card {
    Card {
        id: id.to_owned(),
        name: name.to_owned(),
        default_channels: 2,
        max_channels,
    }
}

#[derive(Default)]
pub struct Host {
    pub cards: Vec<Card>,
    /// The default output; it need not be listed.
    pub default: Option<Card>,
    /// Names that refuse to open, and names that open but do not start.
    pub refuse_open: Vec<String>,
    pub refuse_start: Vec<String>,
    /// Every open asked of the backend.
    pub requests: Vec<OutputRequest>,
    /// The health of the device opened last; tests write it as a stream would.
    pub health: Arc<Mutex<StreamHealth>>,
}

#[derive(Clone)]
pub struct FakeBackend(pub Arc<Mutex<Host>>);

impl Default for FakeBackend {
    /// Three eight-channel cards, the first also the default.
    fn default() -> Self {
        let cards: Vec<Card> = ["First", "Second", "Third"]
            .iter()
            .map(|name| card(name, name, 8))
            .collect();
        Self::with(cards.clone(), cards.first().cloned())
    }
}

impl FakeBackend {
    pub fn with(cards: Vec<Card>, default: Option<Card>) -> Self {
        Self(Arc::new(Mutex::new(Host {
            cards,
            default,
            ..Host::default()
        })))
    }

    pub fn host(&self) -> MutexGuard<'_, Host> {
        self.0.lock().expect("fake host")
    }

    /// What the open device's stream reports.
    pub fn report(&self, health: StreamHealth) {
        *self.host().health.lock().expect("health") = health;
    }

    /// The open device goes away: its stream says so and its card is gone.
    pub fn unplug(&self, id: &str) -> Card {
        self.report(StreamHealth {
            lost: true,
            ..StreamHealth::default()
        });
        let mut host = self.host();
        let index = host.cards.iter().position(|c| c.id == id).expect("card");
        host.cards.remove(index)
    }

    pub fn refuse(&self, open: &[&str], start: &[&str]) {
        let mut host = self.host();
        host.refuse_open = open.iter().map(|&n| n.to_owned()).collect();
        host.refuse_start = start.iter().map(|&n| n.to_owned()).collect();
    }

    pub fn output(&self) -> SharedOutput {
        SharedOutput::new(OutputSettings::new(Box::new(self.clone())))
    }
}

impl Host {
    fn pick(&self, request: &OutputRequest) -> Option<&Card> {
        match request.device.as_deref() {
            None => self.default.as_ref(),
            Some(name) => {
                let listed: Vec<(&str, &str)> =
                    self.cards.iter().map(|c| (&*c.id, &*c.name)).collect();
                let index = match_device(&listed, request.device_id.as_deref(), name)?;
                self.cards.get(index)
            }
        }
    }
}

impl OutputBackend for FakeBackend {
    fn hosts(&self) -> Vec<String> {
        vec!["Fake".to_owned()]
    }

    fn devices(&self, _host: &str) -> Result<Vec<OutputDeviceInfo>, AudioError> {
        Ok(self
            .host()
            .cards
            .iter()
            .map(|card| OutputDeviceInfo {
                id: card.id.clone(),
                name: card.name.clone(),
                channels: open_channels(&card.id, card.default_channels, card.max_channels),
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
        let mut host = self.host();
        host.requests.push(request.clone());
        let card = host.pick(request).cloned().ok_or(AudioError::NoDevice)?;
        if host.refuse_open.contains(&card.name) {
            return Err(AudioError::Stream(format!("{} will not open", card.name)));
        }
        let channels = request.channels.unwrap_or(card.default_channels);
        if channels == 0 || channels > card.max_channels {
            return Err(AudioError::Unsupported(format!("{channels} channels")));
        }
        host.health = Arc::default();
        let rate = f64::from(request.sample_rate.unwrap_or(48_000));
        let block = request.buffer_size.unwrap_or(256) as usize;
        Ok(Box::new(FakeDevice {
            health: Arc::clone(&host.health),
            mock: MockAudioDevice::new(rate, block, 0, usize::from(channels)),
            refuses_start: host.refuse_start.contains(&card.name),
            id: card.id,
            name: card.name,
        }))
    }
}

/// A mock that renders on its own thread once started, or refuses to start.
struct FakeDevice {
    health: Arc<Mutex<StreamHealth>>,
    mock: MockAudioDevice,
    id: String,
    name: String,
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
        self.name.clone()
    }

    fn id(&self) -> String {
        self.id.clone()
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

    fn health(&self) -> StreamHealth {
        *self.health.lock().expect("health")
    }

    fn latency_monitor(&self) -> &LatencyMonitor {
        self.mock.latency_monitor()
    }
}

/// The one engine of a test: its blocks and releases are counted. Master is 1/2, cue is 3/4.
#[derive(Clone, Default)]
pub struct Engine {
    blocks: Arc<AtomicUsize>,
    released: Arc<AtomicUsize>,
}

impl AudioCallback for Engine {
    fn process(&mut self, _inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        for (channel, out) in outputs.iter_mut().enumerate() {
            out.fill((channel + 1) as f32);
        }
        self.blocks.fetch_add(1, SeqCst);
    }

    fn release(&mut self) {
        self.released.fetch_add(1, SeqCst);
    }
}

impl Engine {
    /// True once further blocks arrive, so the engine is on a running device.
    pub fn is_rendering(&self) -> bool {
        let seen = self.blocks.load(SeqCst);
        wait_until(Duration::from_secs(5), DEFAULT_POLL, || {
            self.blocks.load(SeqCst) > seen
        })
    }

    pub fn releases(&self) -> usize {
        self.released.load(SeqCst)
    }
}
