//! MTC and LTC in the app: applies the settings to the engine's timecode tap and the LTC output
//! channel, and sends MTC from its own thread. LTC itself is generated on the audio thread.
//!
//! No MIDI port is opened until MTC is turned on. Timecode is not a safety system.

use crate::connector_service::TrackLookup;
use om_audio::OutputPairs;
use om_controllers::midi::{MidiBackend, MidiError, MidiOutputPort, MidiPortInfo};
use om_core::sync::LockExt;
use om_engine::output::ltc_target;
use om_engine::{TimecodeClock, TimecodeLink};
use om_timecode::{MtcSender, Timecode};
use om_ui::preferences::TimecodePrefs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often the sender samples the deck clock; a quarter frame is at least 8 ms.
const TICK: Duration = Duration::from_millis(1);
/// The clock is not extrapolated further than this past its last audio block.
const MAX_EXTRAPOLATION: f64 = 0.1;
/// No new block for this long means the audio device has stopped.
const STALE: Duration = Duration::from_millis(250);
const REOPEN: Duration = Duration::from_secs(1);

pub type MidiFactory = Arc<dyn Fn() -> Result<Box<dyn MidiBackend>, MidiError> + Send + Sync>;

/// What the settings page shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimecodeStatus {
    /// 1-based deck being followed.
    pub lead: Option<usize>,
    /// `hh:mm:ss:ff` of the lead deck; empty when nothing is followed.
    pub time: String,
    pub running: bool,
    pub mtc_error: Option<String>,
    /// Why no LTC is heard, when it is on.
    pub ltc_problem: Option<String>,
}

struct Shared {
    link: Arc<TimecodeLink>,
    tracks: TrackLookup,
    decks: usize,
    prefs: Mutex<TimecodePrefs>,
    mtc_error: Mutex<Option<String>>,
}

#[derive(Default)]
struct Attached {
    outputs: Option<OutputPairs>,
    midi: Option<MidiFactory>,
    worker: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

pub struct TimecodeService {
    shared: Arc<Shared>,
    attached: Mutex<Attached>,
}

impl TimecodeService {
    pub fn new(
        link: Arc<TimecodeLink>,
        tracks: TrackLookup,
        decks: usize,
        prefs: &TimecodePrefs,
    ) -> Arc<Self> {
        let shared = Shared {
            link,
            tracks,
            decks,
            prefs: Mutex::new(prefs.clone()),
            mtc_error: Mutex::default(),
        };
        Arc::new(Self {
            shared: Arc::new(shared),
            attached: Mutex::default(),
        })
    }

    /// Gives the service the output routing and MIDI access. Nothing starts yet.
    pub fn attach(&self, outputs: OutputPairs, midi: MidiFactory) {
        let mut attached = self.attached.lock_unpoisoned();
        attached.outputs = Some(outputs);
        attached.midi = Some(midi);
    }

    /// Starts what the settings ask for; also after every edit.
    pub fn set_prefs(&self, prefs: &TimecodePrefs) {
        *self.shared.prefs.lock_unpoisoned() = prefs.clone();
        self.apply();
    }

    pub fn apply(&self) {
        let prefs = self.shared.prefs.lock_unpoisoned().clone();
        let mut attached = self.attached.lock_unpoisoned();
        self.shared.configure();
        let ltc = prefs.ltc_enabled && prefs.ltc_channel > 0;
        self.shared.link.set_outputs(prefs.any_enabled(), ltc);
        if let Some(outputs) = &attached.outputs {
            outputs.set_ltc_channel(ltc.then(|| usize::from(prefs.ltc_channel).saturating_sub(1)));
        }
        if prefs.any_enabled() {
            self.start(&mut attached);
        } else {
            stop(&mut attached);
        }
    }

    fn start(&self, attached: &mut Attached) {
        if attached.worker.is_some() {
            return;
        }
        let Some(midi) = attached.midi.clone() else {
            return;
        };
        let quit = Arc::new(AtomicBool::new(false));
        let (shared, flag) = (Arc::clone(&self.shared), Arc::clone(&quit));
        let spawned = std::thread::Builder::new()
            .name("om-timecode".into())
            .spawn(move || shared.run(&midi, &flag));
        match spawned {
            Ok(thread) => attached.worker = Some((quit, thread)),
            Err(error) => *self.shared.mtc_error.lock_unpoisoned() = Some(error.to_string()),
        }
    }

    pub fn shutdown(&self) {
        let mut attached = self.attached.lock_unpoisoned();
        self.shared.link.set_outputs(false, false);
        stop(&mut attached);
    }

    pub fn midi_outputs(&self) -> Vec<MidiPortInfo> {
        let midi = self.attached.lock_unpoisoned().midi.clone();
        midi.and_then(|midi| midi().and_then(|mut backend| backend.outputs()).ok())
            .unwrap_or_default()
    }

    /// Channels of the running audio device; 0 when unknown.
    pub fn device_channels(&self) -> usize {
        let attached = self.attached.lock_unpoisoned();
        attached
            .outputs
            .as_ref()
            .map_or(0, OutputPairs::device_channels)
    }

    pub fn status(&self) -> TimecodeStatus {
        let prefs = self.shared.prefs.lock_unpoisoned().clone();
        if !prefs.any_enabled() {
            return TimecodeStatus::default();
        }
        let clock = self.shared.link.clock();
        let rate = self.shared.link.rate();
        TimecodeStatus {
            lead: clock.lead.map(|deck| deck + 1),
            time: clock
                .lead
                .map(|_| Timecode::at(clock.seconds, rate).to_string())
                .unwrap_or_default(),
            running: clock.running,
            mtc_error: self.shared.mtc_error.lock_unpoisoned().clone(),
            ltc_problem: prefs
                .ltc_enabled
                .then(|| self.ltc_problem(prefs.ltc_channel))
                .flatten(),
        }
    }

    fn ltc_problem(&self, channel: u16) -> Option<String> {
        let attached = self.attached.lock_unpoisoned();
        let outputs = attached.outputs.as_ref()?;
        let channels = outputs.device_channels();
        let Some(index) = usize::from(channel).checked_sub(1) else {
            return Some("Choose an output channel for LTC.".into());
        };
        if channels == 0 {
            return None;
        }
        if index >= channels {
            return Some(format!("The audio device has only {channels} channels."));
        }
        let ltc = i32::try_from(index).ok()?;
        ltc_target(ltc, channels, outputs.master_pair(), outputs.cue_pair())
            .is_none()
            .then(|| "That channel carries the master or headphone mix.".into())
    }
}

impl Drop for TimecodeService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn stop(attached: &mut Attached) {
    if let Some((quit, thread)) = attached.worker.take() {
        quit.store(true, Ordering::Release);
        if thread.join().is_err() {
            tracing::warn!("the timecode thread panicked");
        }
    }
}

/// The sender's open port.
#[derive(Default)]
struct Port {
    id: String,
    open: Option<Box<dyn MidiOutputPort>>,
    tried: Option<Instant>,
}

impl Port {
    /// Keeps the port matching `wanted` (empty = none), retrying a failed open once a second.
    fn follow(&mut self, wanted: &str, midi: &MidiFactory, error: &Mutex<Option<String>>) {
        if self.id != wanted {
            *self = Self {
                id: wanted.to_owned(),
                ..Self::default()
            };
            *error.lock_unpoisoned() = None;
        }
        let waiting = self.tried.is_some_and(|at| at.elapsed() < REOPEN);
        if wanted.is_empty() || self.open.is_some() || waiting {
            return;
        }
        self.tried = Some(Instant::now());
        match midi().and_then(|mut backend| backend.open_output(wanted)) {
            Ok(port) => {
                self.open = Some(port);
                *error.lock_unpoisoned() = None;
            }
            Err(failure) => *error.lock_unpoisoned() = Some(failure.to_string()),
        }
    }
}

/// The deck clock carried forward between audio blocks.
#[derive(Default)]
pub(crate) struct Extrapolation {
    block: u64,
    at: Option<Instant>,
}

impl Extrapolation {
    /// The clock's seconds right now, and whether it is still running.
    pub(crate) fn now(&mut self, clock: TimecodeClock) -> (f64, bool) {
        if self.at.is_none() || self.block != clock.block {
            self.block = clock.block;
            self.at = Some(Instant::now());
        }
        let age = self.at.map_or(Duration::ZERO, |at| at.elapsed());
        if !clock.running || age > STALE {
            return (clock.seconds, false);
        }
        let ahead = age.as_secs_f64().min(MAX_EXTRAPOLATION) * clock.speed;
        (clock.seconds + ahead, true)
    }
}

impl Shared {
    /// Pushes rate, level, lead and the loaded tracks' offsets into the tap.
    fn configure(&self) {
        let prefs = self.prefs.lock_unpoisoned();
        self.link.set_rate(prefs.rate);
        self.link.set_level(f32::from(prefs.ltc_level) / 100.0);
        self.link.set_pinned(usize::from(prefs.lead).checked_sub(1));
        for deck in 0..self.decks {
            let track = (self.tracks)(deck).and_then(|track| track.id);
            self.link
                .set_offset(deck, track.map_or(0.0, |id| prefs.offset(id)));
        }
    }

    fn run(&self, midi: &MidiFactory, quit: &AtomicBool) {
        let mut port = Port::default();
        let mut sender = MtcSender::default();
        let mut clock = Extrapolation::default();
        while !quit.load(Ordering::Acquire) {
            self.configure();
            let wanted = {
                let prefs = self.prefs.lock_unpoisoned();
                if prefs.mtc_enabled {
                    prefs.midi_port.clone()
                } else {
                    String::new()
                }
            };
            port.follow(&wanted, midi, &self.mtc_error);
            self.send(&mut port, &mut sender, &mut clock);
            std::thread::sleep(TICK);
        }
    }

    fn send(&self, port: &mut Port, sender: &mut MtcSender, clock: &mut Extrapolation) {
        let published = self.link.clock();
        let (seconds, running) = clock.now(published);
        let (Some(open), Some(_)) = (port.open.as_mut(), published.lead) else {
            sender.reset();
            return;
        };
        let mut failed = None;
        sender.update(seconds, running, self.link.rate(), |message| {
            if failed.is_none() {
                failed = open.send(message.bytes()).err();
            }
        });
        if let Some(error) = failed {
            *self.mtc_error.lock_unpoisoned() = Some(error.to_string());
            port.open = None;
            sender.reset();
        }
    }
}

#[cfg(test)]
mod tests;
