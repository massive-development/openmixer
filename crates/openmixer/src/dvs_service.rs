//! The digital vinyl system in the app: the `dvs.*` target, the input stream and the deck it
//! drives.
//!
//! `om-dvs` holds the codec and the mode logic; this service owns their lifetime. A worker thread
//! (`om-dvs`) opens the input while DVS is enabled, decodes it, and turns the controller's actions
//! into ordinary `deck.<d>.*` ids on the router; it never writes engine state. The input callback
//! only pushes into two lock-free rings (decoder and thru).
//!
//! While DVS drives a deck it *claims* it: sync leaves its tempo alone (it may still lead), and
//! when DVS lets go the deck gets back the platter's last steady rate, or the rate it had before.
//!
//! Threads: `set_param` and `set_prefs` only store what is wanted (they never touch the device),
//! so they are safe from the window and MIDI threads. [`DvsService::step`] does the work; tests call
//! it directly with a fake input.

use om_core::param_id::{DeckParam, DvsParam};
use om_core::sync::LockExt;
use om_core::{DvsSnapshot, ParamId, ParamTarget, ParameterRouter};
use om_dvs::{
    CalibrationIssue, CalibrationReport, Channel, DvsAction, DvsController, DvsInput,
    DvsInputConsumer, DvsMode, DvsReading, SignalState, TimecodeDecoder, MAX_SAMPLE_RATE,
    MIN_SAMPLE_RATE,
};
use om_engine::{DjEngine, DvsLink, DvsThruTap};
use om_ui::preferences::DvsPrefs;
use om_ui::settings::DvsHost;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Receives interleaved stereo on the input device's thread.
pub type InputHandler = Box<dyn FnMut(&[f32]) + Send>;

/// A running input. Dropping `lost` must stop the stream and drop the handler.
pub struct OpenedInput {
    pub name: String,
    pub sample_rate: u32,
    /// True once the device has gone away. Owns the stream.
    pub lost: Box<dyn Fn() -> bool + Send>,
}

/// Opens a pair of a named input (`None` for the system default), preferably at a rate.
pub type InputOpener =
    Box<dyn Fn(Option<&str>, u8, Option<u32>, InputHandler) -> Result<OpenedInput, String> + Send>;

/// The sound card's inputs through `om-audio`.
pub fn system_input() -> InputOpener {
    Box::new(|device, pair, rate, handler| {
        let stream =
            om_audio::open_input(device, rate, pair, handler).map_err(|e| e.to_string())?;
        Ok(OpenedInput {
            name: stream.name().to_owned(),
            sample_rate: stream.sample_rate(),
            lost: Box::new(move || stream.is_lost()),
        })
    })
}

/// For runs that must stay off the sound card: every open fails with `reason`.
pub fn no_input(reason: &'static str) -> InputOpener {
    Box::new(move |_, _, _, _| Err(reason.to_owned()))
}

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DvsStatus {
    pub enabled: bool,
    pub mode: DvsMode,
    /// Deck index, 0 to 3.
    pub deck: u8,
    pub state: SignalState,
    pub locked: bool,
    pub speed: f64,
    pub position_s: f64,
    pub remaining_s: f64,
    /// Name of the open input device; empty while none is open.
    pub input: String,
    /// Why there is no input; empty when fine.
    pub error: String,
    pub issues: Vec<CalibrationIssue>,
}

/// Controller updates per second.
const CONTROL_INTERVAL: f64 = 1.0 / 60.0;
/// Seconds between attempts to open an input that failed or vanished.
const RETRY_SECONDS: f64 = 2.0;
/// With no audio for this long the record counts as gone.
const SILENCE_SECONDS: f64 = 0.25;
/// Audio analysed per calibration report.
const CALIBRATION_SECONDS: f64 = 0.5;
/// Speeds within this range are close enough to normal for calibration.
const CALIBRATION_SPEEDS: std::ops::RangeInclusive<f64> = 0.8..=1.25;
/// A seek is assumed to have landed after this long.
const SEEK_SETTLE_SECONDS: f64 = 0.15;
/// A deck this close to a position is there.
const SEEK_TOLERANCE: f64 = 0.25;
/// A deck this close to the end of its track is finished and is not restarted.
const END_SECONDS: f64 = 0.5;
/// Samples drained from the ring per pass.
const DRAIN_SAMPLES: usize = 4_096;
/// Why thru is silent with no input device chosen.
const THRU_NEEDS_DEVICE: &str =
    "thru is off: choose the input device, as the system default may be a microphone";

/// `stored` is the last preferences applied; `live` also carries `dvs.*` changes, so editing one
/// setting does not undo what a controller switched.
struct Settings {
    stored: DvsPrefs,
    live: DvsPrefs,
}

/// Sends the thru producer home when the input callback is dropped, for the next stream.
struct LentTap {
    tap: Option<DvsThruTap>,
    home: SyncSender<DvsThruTap>,
}

impl LentTap {
    fn push(&mut self, frames: &[f32]) {
        if let Some(tap) = &mut self.tap {
            tap.push(frames);
        }
    }
}

impl Drop for LentTap {
    fn drop(&mut self) {
        if let Some(tap) = self.tap.take() {
            // The channel has room for the only tap there is.
            let _ = self.home.try_send(tap);
        }
    }
}

/// The deck being driven, as the controller last saw it.
struct DeckDriver {
    index: u8,
    controller: DvsController,
    /// Loaded length in frames; a change means another track, which needs a fresh controller.
    track: i64,
    /// Where the last seek went and how long ago, until the deck reports it.
    seeking: Option<(f64, f64)>,
    /// The record is playing forward, so the deck should be.
    wants_play: bool,
}

impl DeckDriver {
    fn new(index: u8, mode: DvsMode, vinyl: f64) -> Option<Self> {
        Some(Self {
            index,
            controller: DvsController::new(usize::from(index), mode, vinyl).ok()?,
            track: 0,
            seeking: None,
            wants_play: false,
        })
    }

    fn set_mode(&mut self, mode: DvsMode) {
        if mode != self.controller.mode() {
            self.controller.set_mode(mode);
            self.wants_play = false;
            self.seeking = None;
        }
    }

    /// The deck's track time, or where a seek in flight will put it.
    fn position(&mut self, actual: f64, speed: f64, dt: f64) -> f64 {
        let Some((target, age)) = self.seeking else {
            return actual;
        };
        let age = age + dt;
        if (actual - target).abs() < SEEK_TOLERANCE || age > SEEK_SETTLE_SECONDS {
            self.seeking = None;
            return actual;
        }
        self.seeking = Some((target, age));
        target + speed * age
    }

    /// One controller step, appending the deck ids to send.
    fn drive(
        &mut self,
        engine: &DjEngine,
        reading: &DvsReading,
        dt: f64,
        vinyl: f64,
        ops: &mut Vec<(ParamId, f64)>,
    ) {
        if usize::from(self.index) >= engine.num_decks() {
            return;
        }
        let deck = engine.deck(usize::from(self.index));
        let (length, rate) = (deck.length_frames(), deck.file_sample_rate());
        let track = if deck.is_loaded() { length } else { 0 };
        if track != self.track {
            let mode = self.controller.mode();
            if let Some(fresh) = Self::new(self.index, mode, vinyl) {
                *self = Self { track, ..fresh };
            }
        }
        if track <= 0 || rate <= 0.0 {
            return;
        }
        self.controller.set_looping(deck.is_looping());
        let end = length as f64 / rate;
        let actual = deck.position_frames() as f64 / rate;
        let position = self.position(actual, reading.speed, dt);
        let id = |p| ParamId::Deck {
            deck: self.index,
            p,
        };
        let update = self.controller.update(reading, position, dt);
        let mut sent_play = false;
        for action in update.actions.as_slice() {
            match *action {
                DvsAction::SetRate(speed) => ops.push((id(DeckParam::Rate), speed)),
                DvsAction::SetReverse(on) => {
                    ops.push((id(DeckParam::Reverse), f64::from(u8::from(on))));
                }
                DvsAction::SeekSeconds(seconds) => {
                    // A record longer than the track would otherwise seek to the end forever.
                    if seconds < end || position < end - END_SECONDS {
                        let target = seconds.min(end);
                        ops.push((id(DeckParam::Seek), target / end));
                        self.seeking = Some((target, 0.0));
                    }
                }
                DvsAction::SetPlaying(playing) => {
                    ops.push((id(DeckParam::Play), f64::from(u8::from(playing))));
                    self.wants_play = playing;
                    sent_play = true;
                }
                // Thru follows the mode directly, not the deck.
                DvsAction::Thru(_) => {}
            }
        }
        // The record is the transport: a deck stopped behind its back (end of track, then a needle
        // drop) is started again.
        let room = position < end - END_SECONDS || reading.speed < 0.0;
        if self.wants_play && !sent_play && !deck.is_playing() && room {
            ops.push((id(DeckParam::Play), 1.0));
        }
    }
}

/// A deck DVS has taken over, and the rate to give back when it lets go.
#[derive(Debug, Clone, Copy)]
struct Claim {
    deck: u8,
    restore: f64,
}

/// One open input and everything fed from it.
struct Session {
    /// The device and pair asked for.
    requested: (String, u8),
    input: OpenedInput,
    consumer: DvsInputConsumer,
    decoder: TimecodeDecoder,
    driver: DeckDriver,
    vinyl_seconds: u32,
    reading: DvsReading,
    issues: Vec<CalibrationIssue>,
    /// Interleaved audio collected for the next calibration report.
    window: Vec<f32>,
    window_samples: usize,
    chunk: Vec<f32>,
    silent_for: f64,
    since_update: f64,
    /// Frames in the last input callback: how much audio the input buffers.
    input_frames: Arc<AtomicUsize>,
}

impl Session {
    fn new(
        input: OpenedInput,
        consumer: DvsInputConsumer,
        input_frames: Arc<AtomicUsize>,
        prefs: &DvsPrefs,
    ) -> Result<Self, String> {
        let rate = f64::from(input.sample_rate);
        let vinyl = f64::from(prefs.vinyl_length_seconds);
        let decoder = TimecodeDecoder::new(rate, vinyl).map_err(|e| e.to_string())?;
        let driver = DeckDriver::new(prefs.deck, prefs.mode(), vinyl)
            .ok_or_else(|| format!("invalid vinyl length: {vinyl} s"))?;
        let window_samples = (rate * CALIBRATION_SECONDS) as usize * 2;
        Ok(Self {
            requested: (prefs.input_device.clone(), prefs.input_pair),
            input,
            consumer,
            decoder,
            driver,
            vinyl_seconds: prefs.vinyl_length_seconds,
            reading: DvsReading {
                remaining_seconds: vinyl,
                ..DvsReading::default()
            },
            issues: Vec::new(),
            window: Vec::with_capacity(window_samples),
            window_samples,
            chunk: vec![0.0; DRAIN_SAMPLES],
            silent_for: 0.0,
            since_update: 0.0,
            input_frames,
        })
    }

    /// Follows live setting changes that do not need another stream.
    fn follow(&mut self, prefs: &DvsPrefs) {
        let vinyl = f64::from(prefs.vinyl_length_seconds);
        if prefs.vinyl_length_seconds != self.vinyl_seconds {
            let rate = f64::from(self.input.sample_rate);
            if let (Ok(decoder), Some(driver)) = (
                TimecodeDecoder::new(rate, vinyl),
                DeckDriver::new(prefs.deck, prefs.mode(), vinyl),
            ) {
                self.decoder = decoder;
                self.driver = driver;
                self.vinyl_seconds = prefs.vinyl_length_seconds;
            }
        }
        if prefs.deck != self.driver.index {
            if let Some(driver) = DeckDriver::new(prefs.deck, prefs.mode(), vinyl) {
                self.driver = driver;
            }
        }
        self.driver.set_mode(prefs.mode());
    }

    fn decode(&mut self, dt: f64) {
        let mut heard = false;
        loop {
            let n = self.consumer.drain_into(&mut self.chunk);
            if n == 0 {
                break;
            }
            heard = true;
            self.reading = self.decoder.process(&self.chunk[..n]);
            self.calibrate(n);
        }
        if heard {
            self.silent_for = 0.0;
            return;
        }
        self.silent_for += dt;
        if self.silent_for > SILENCE_SECONDS {
            self.lose_signal();
        }
    }

    /// The device stopped delivering audio: nothing is known about the record any more.
    fn lose_signal(&mut self) {
        self.reading = DvsReading {
            position_seconds: self.reading.position_seconds,
            remaining_seconds: self.reading.remaining_seconds,
            state: SignalState::NoSignal,
            ..DvsReading::default()
        };
        self.window.clear();
        if self.driver.controller.mode() != DvsMode::Thru {
            self.issues = vec![
                CalibrationIssue::NoSignal(Channel::Left),
                CalibrationIssue::NoSignal(Channel::Right),
            ];
        }
    }

    fn calibrate(&mut self, samples: usize) {
        // An ordinary record on thru is not timecode; a slow or fast one misreads the channels.
        let off_speed =
            self.reading.locked && !CALIBRATION_SPEEDS.contains(&self.reading.speed.abs());
        if self.driver.controller.mode() == DvsMode::Thru {
            self.issues.clear();
            self.window.clear();
            return;
        }
        if off_speed || self.reading.state == SignalState::Stopped {
            self.window.clear();
            return;
        }
        let room = self.window_samples - self.window.len();
        self.window
            .extend_from_slice(&self.chunk[..samples.min(room)]);
        if self.window.len() < self.window_samples {
            return;
        }
        let rate = f64::from(self.input.sample_rate);
        if let Ok(report) = CalibrationReport::analyse(&self.window, rate) {
            self.issues = report.issues();
        }
        self.window.clear();
    }

    /// Seconds from the needle to the speakers as far as they can be measured: one input block,
    /// one output block, plus the user's correction for what the devices do not report.
    fn latency(&self, output_seconds: f64, offset_ms: i32) -> f64 {
        let block = self.input_frames.load(Ordering::Relaxed) as f64;
        block / f64::from(self.input.sample_rate.max(1))
            + output_seconds
            + f64::from(offset_ms) / 1_000.0
    }

    fn run(&mut self, engine: &DjEngine, dt: f64, latency: f64, ops: &mut Vec<(ParamId, f64)>) {
        self.decode(dt);
        self.since_update += dt;
        if self.since_update + 1e-6 < CONTROL_INTERVAL {
            return;
        }
        let vinyl = f64::from(self.vinyl_seconds);
        self.driver.controller.set_latency(latency);
        self.driver
            .drive(engine, &self.reading, self.since_update, vinyl, ops);
        self.since_update = 0.0;
    }
}

/// Worker-owned state.
struct Runtime {
    opener: Option<InputOpener>,
    thru_tap: Option<DvsThruTap>,
    tap_home: SyncSender<DvsThruTap>,
    tap_returned: Receiver<DvsThruTap>,
    session: Option<Session>,
    /// The deck DVS has set to play backwards, so it can be set forwards again.
    reversed: Option<u8>,
    claim: Option<Claim>,
    /// The device and pair of the last failed or lost open; another choice retries at once.
    failed_input: Option<(String, u8)>,
    retry_in: f64,
    error: String,
}

impl Runtime {
    fn close(&mut self) {
        self.session = None;
        while let Ok(tap) = self.tap_returned.try_recv() {
            self.thru_tap = Some(tap);
        }
    }

    /// A deck no controller is reversing any more (DVS off, input lost, another deck) must not
    /// stay backwards.
    fn release_reverse(&mut self, ops: &mut Vec<(ParamId, f64)>) {
        let now = self
            .session
            .as_ref()
            .filter(|s| s.driver.controller.is_reversing())
            .map(|s| s.driver.index);
        if let Some(deck) = self.reversed.filter(|&deck| now != Some(deck)) {
            ops.push((
                ParamId::Deck {
                    deck,
                    p: DeckParam::Reverse,
                },
                0.0,
            ));
        }
        self.reversed = now;
    }

    /// Claims the deck the controller drives and lets go of any other. Returns the deck that
    /// stays claimed until the rate ids for it have been sent; see [`Self::claim`].
    fn update_claim(&mut self, engine: &DjEngine, ops: &mut Vec<(ParamId, f64)>) -> Option<u8> {
        let driven = self.session.as_ref().map(|s| &s.driver).filter(|d| {
            let held = self.claim.is_some_and(|c| c.deck == d.index);
            d.controller.follows_record()
                && (held || d.controller.is_driving())
                && usize::from(d.index) < engine.num_decks()
        });
        let now = driven.map(|d| {
            let before = self.claim.filter(|c| c.deck == d.index);
            let restore =
                before.map_or_else(|| engine.deck(usize::from(d.index)).rate(), |c| c.restore);
            Claim {
                deck: d.index,
                restore: d.controller.steady_rate().unwrap_or(restore),
            }
        });
        let released = self.claim.filter(|c| now.is_none_or(|n| n.deck != c.deck));
        if let Some(c) = released {
            let id = ParamId::Deck {
                deck: c.deck,
                p: DeckParam::Rate,
            };
            ops.push((id, c.restore));
        }
        self.claim = now;
        released.map(|c| c.deck)
    }

    fn fail(&mut self, input: (String, u8), error: String) {
        if error != self.error {
            tracing::warn!(%error, "dvs input");
        }
        self.error = error;
        self.failed_input = Some(input);
        self.retry_in = RETRY_SECONDS;
    }

    /// Opens, closes or replaces the stream to match `prefs`.
    fn reconcile(&mut self, prefs: &DvsPrefs, output_rate: u32, dt: f64) {
        if !prefs.enabled {
            self.close();
            self.error.clear();
            self.failed_input = None;
            return;
        }
        let wanted = (prefs.input_device.clone(), prefs.input_pair);
        if self.session.as_ref().is_some_and(|s| (s.input.lost)()) {
            self.close();
            self.fail(wanted.clone(), "the input device was lost".to_owned());
        }
        if self.session.as_ref().is_some_and(|s| s.requested != wanted) {
            self.close();
        }
        if self.session.is_some() {
            return;
        }
        let same_failure = self.failed_input.as_ref() == Some(&wanted);
        if same_failure && self.retry_in > 0.0 {
            self.retry_in -= dt;
            return;
        }
        match self.open(prefs, output_rate) {
            Ok(session) => {
                self.session = Some(session);
                self.failed_input = None;
                self.error.clear();
            }
            Err(error) => {
                self.close();
                self.fail(wanted, error);
            }
        }
    }

    fn open(&mut self, prefs: &DvsPrefs, output_rate: u32) -> Result<Session, String> {
        self.close();
        let opener = self
            .opener
            .as_ref()
            .ok_or("audio input is not started yet")?;
        let (mut decode_tap, consumer) = DvsInput::create();
        let mut thru = LentTap {
            tap: self.thru_tap.take(),
            home: self.tap_home.clone(),
        };
        let input_frames = Arc::new(AtomicUsize::new(0));
        let block = Arc::clone(&input_frames);
        let handler: InputHandler = Box::new(move |frames| {
            block.store(frames.len() / 2, Ordering::Relaxed);
            decode_tap.push(frames);
            thru.push(frames);
        });
        let device = Some(prefs.input_device.as_str()).filter(|d| !d.is_empty());
        // Matching the output saves thru a resample, but only at a rate the decoder reads.
        let readable = MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE;
        let rate = Some(output_rate).filter(|r| readable.contains(&f64::from(*r)));
        let input = opener(device, prefs.input_pair, rate, handler)?;
        Session::new(input, consumer, input_frames, prefs)
    }
}

/// The `dvs.*` target, the live settings and the worker's state.
pub struct DvsService {
    engine: Arc<DjEngine>,
    link: Arc<DvsLink>,
    /// Weak: the router holds this service as a target.
    router: Weak<ParameterRouter>,
    settings: Mutex<Settings>,
    runtime: Mutex<Runtime>,
    status: Mutex<DvsStatus>,
    worker: AtomicBool,
}

impl DvsService {
    pub fn new(
        engine: Arc<DjEngine>,
        router: &Arc<ParameterRouter>,
        prefs: &DvsPrefs,
    ) -> Arc<Self> {
        let (tap_home, tap_returned) = sync_channel(1);
        let runtime = Runtime {
            opener: None,
            thru_tap: engine.take_dvs_thru_tap(),
            tap_home,
            tap_returned,
            session: None,
            reversed: None,
            claim: None,
            failed_input: None,
            retry_in: 0.0,
            error: String::new(),
        };
        let status = DvsStatus {
            mode: prefs.mode(),
            deck: prefs.deck,
            ..DvsStatus::default()
        };
        Arc::new(Self {
            link: engine.dvs_link(),
            engine,
            router: Arc::downgrade(router),
            settings: Mutex::new(Settings {
                stored: prefs.clone(),
                live: prefs.clone(),
            }),
            runtime: Mutex::new(runtime),
            status: Mutex::new(status),
            worker: AtomicBool::new(false),
        })
    }

    /// Chooses where input comes from. Nothing opens before this.
    pub fn attach_input(&self, opener: InputOpener) {
        let mut runtime = self.runtime.lock_unpoisoned();
        runtime.close();
        runtime.failed_input = None;
        runtime.opener = Some(opener);
    }

    /// Starts the worker thread; a second call does nothing. It ends when the service is dropped.
    pub fn start(self: &Arc<Self>) {
        if self.worker.swap(true, Ordering::AcqRel) {
            return;
        }
        let service = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("om-dvs".into())
            .spawn(move || run_worker(&service));
        if let Err(error) = spawned {
            self.worker.store(false, Ordering::Release);
            tracing::warn!(%error, "dvs worker");
        }
    }

    /// New settings from the page. Only the fields that changed override the live ones.
    pub fn set_prefs(&self, prefs: &DvsPrefs) {
        let mut s = self.settings.lock_unpoisoned();
        let Settings { stored, live } = &mut *s;
        if prefs.enabled != stored.enabled {
            live.enabled = prefs.enabled;
        }
        if prefs.mode != stored.mode {
            live.mode.clone_from(&prefs.mode);
        }
        if prefs.deck != stored.deck {
            live.deck = prefs.deck;
        }
        if prefs.input_device != stored.input_device {
            live.input_device.clone_from(&prefs.input_device);
        }
        if prefs.input_pair != stored.input_pair {
            live.input_pair = prefs.input_pair;
        }
        if prefs.latency_offset_ms != stored.latency_offset_ms {
            live.latency_offset_ms = prefs.latency_offset_ms;
        }
        if prefs.vinyl_length_seconds != stored.vinyl_length_seconds {
            live.vinyl_length_seconds = prefs.vinyl_length_seconds;
        }
        stored.clone_from(prefs);
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.settings.lock_unpoisoned().live.enabled = enabled;
    }

    pub fn set_mode(&self, mode: DvsMode) {
        mode.as_str()
            .clone_into(&mut self.settings.lock_unpoisoned().live.mode);
    }

    /// The settings in force, `dvs.*` changes included.
    pub fn live_prefs(&self) -> DvsPrefs {
        self.settings.lock_unpoisoned().live.clone()
    }

    pub fn status(&self) -> DvsStatus {
        self.status.lock_unpoisoned().clone()
    }

    /// One worker pass, `dt` seconds after the previous one. Returns whether DVS is enabled.
    pub fn step(&self, dt: f64) -> bool {
        let prefs = self.live_prefs();
        let mut ops = Vec::new();
        let released;
        {
            let mut runtime = self.runtime.lock_unpoisoned();
            runtime.reconcile(&prefs, self.link.output_rate(), dt);
            // The default input is often a microphone, so thru waits for a chosen device.
            let thru = prefs.mode() == DvsMode::Thru
                && !prefs.input_device.is_empty()
                && runtime.session.is_some();
            if let Some(session) = &mut runtime.session {
                self.link.set_input_rate(session.input.sample_rate);
                session.follow(&prefs);
                let output = self.link.output_block_seconds();
                let latency = session.latency(output, prefs.latency_offset_ms);
                session.run(&self.engine, dt, latency, &mut ops);
            }
            released = runtime.update_claim(&self.engine, &mut ops);
            // Claimed before the ids are sent, so the rate is not taken for the DJ's.
            if let Some(claim) = runtime.claim {
                self.set_externally_clocked(claim.deck, true);
            }
            runtime.release_reverse(&mut ops);
            self.link.set_thru(thru);
            self.publish(&prefs, &runtime);
        }
        // Sent without the lock: a deck id may reach code that asks for our status.
        if let Some(router) = self.router.upgrade() {
            for (id, value) in ops {
                router.dispatch(&id, value);
            }
        }
        // Still claimed while the rate was restored, so that move is not handling either.
        if let Some(deck) = released {
            self.set_externally_clocked(deck, false);
        }
        prefs.enabled
    }

    fn set_externally_clocked(&self, deck: u8, on: bool) {
        if usize::from(deck) < self.engine.num_decks() {
            self.engine
                .deck(usize::from(deck))
                .set_externally_clocked(on);
        }
    }

    fn publish(&self, prefs: &DvsPrefs, runtime: &Runtime) {
        let mut status = DvsStatus {
            enabled: prefs.enabled,
            mode: prefs.mode(),
            deck: prefs.deck,
            error: runtime.error.clone(),
            ..DvsStatus::default()
        };
        let default_input = prefs.input_device.is_empty();
        if status.enabled
            && status.mode == DvsMode::Thru
            && default_input
            && status.error.is_empty()
        {
            THRU_NEEDS_DEVICE.clone_into(&mut status.error);
        }
        if let Some(session) = &runtime.session {
            let reading = &session.reading;
            status.state = reading.state;
            status.locked = reading.locked;
            status.speed = reading.speed;
            status.position_s = reading.position_seconds;
            status.remaining_s = reading.remaining_seconds;
            status.input.clone_from(&session.input.name);
            status.issues.clone_from(&session.issues);
        }
        self.link.publish(DvsSnapshot {
            enabled: status.enabled,
            locked: status.locked,
            position_s: status.position_s,
            speed: status.speed,
            remaining_s: status.remaining_s,
        });
        *self.status.lock_unpoisoned() = status;
    }
}

fn run_worker(service: &Weak<DvsService>) {
    let mut last = Instant::now();
    let mut pause = Duration::from_millis(3);
    loop {
        std::thread::sleep(pause);
        let Some(service) = service.upgrade() else {
            return;
        };
        let now = Instant::now();
        let enabled = service.step(now.duration_since(last).as_secs_f64());
        last = now;
        pause = Duration::from_millis(if enabled { 3 } else { 50 });
    }
}

impl ParamTarget for DvsService {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Dvs(p) = id else {
            return false;
        };
        if value.is_finite() {
            match p {
                DvsParam::Enable => self.set_enabled(value >= 0.5),
                DvsParam::Mode => {
                    if let Some(mode) = DvsMode::from_value(value.clamp(0.0, 3.0)) {
                        self.set_mode(mode);
                    }
                }
            }
        }
        true
    }
}

/// Lets the DVS page push edits into the service.
pub struct AppDvsHost(pub Arc<DvsService>);

impl DvsHost for AppDvsHost {
    fn apply(&mut self, prefs: &DvsPrefs) {
        self.0.set_prefs(prefs);
    }
}

#[cfg(test)]
mod tests;
