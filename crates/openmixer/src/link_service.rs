//! Ableton Link in the app: the heard deck's tempo and beat, shared with the local network's Link
//! session. OpenMixer leads and never follows. Nothing is joined until the output is turned on, and
//! every Link call runs on the output's own thread.

use crate::audio_settings::SharedOutput;
use crate::net_output::{NetOutput, Pump};
use crate::timecode_service::Extrapolation;
use om_core::sync::LockExt;
use om_engine::DjEngine;
use om_link::{Beat, LinkOutput};
use om_ui::preferences::LinkPrefs;
use om_ui::settings::{AudioStats, LinkHost};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// How often the deck clock is read; short, because a new block is only noticed on a round.
const ROUND: Duration = Duration::from_millis(2);
/// Rounds between looks at the peers, the session tempo and the audio latency.
const SLOW_ROUNDS: u32 = 50;
/// How far a loop may be from whole bars and still count as whole, in beats.
const LOOP_SLACK_BEATS: f64 = 0.05;

/// What the settings page shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkStatus {
    pub running: bool,
    /// Other apps in the session.
    pub peers: u64,
    /// The session's tempo.
    pub bpm: f64,
    /// 1-based deck leading the session; `None` while no playing deck has a beat grid.
    pub deck: Option<usize>,
    pub error: Option<String>,
}

type Join = fn() -> LinkOutput;

pub struct LinkService {
    output: NetOutput<LinkPrefs>,
    reading: Arc<Mutex<LinkStatus>>,
    device: Arc<OnceLock<SharedOutput>>,
}

impl LinkService {
    pub fn new(engine: Arc<DjEngine>, prefs: &LinkPrefs) -> Arc<Self> {
        Self::with_session(engine, prefs, LinkOutput::join)
    }

    /// `join` opens the session; tests pass [`LinkOutput::offline`].
    pub fn with_session(engine: Arc<DjEngine>, prefs: &LinkPrefs, join: Join) -> Arc<Self> {
        let reading = Arc::<Mutex<LinkStatus>>::default();
        let device = Arc::<OnceLock<SharedOutput>>::default();
        let (shown, latency) = (Arc::clone(&reading), Arc::clone(&device));
        let output = NetOutput::new("om-link", prefs.clone(), move || {
            engine.beat_clock().set_outputs(true, false);
            Box::new(LinkPump {
                engine: Arc::clone(&engine),
                session: join(),
                clock: Extrapolation::default(),
                device: Arc::clone(&latency),
                delay_ms: 0.0,
                rounds: 0,
                reading: Arc::clone(&shown),
            }) as Box<dyn Pump<Config = LinkPrefs>>
        });
        Arc::new(Self {
            output,
            reading,
            device,
        })
    }

    /// The device whose latency the beat is timed by; without one it counts as none.
    pub fn attach(&self, output: SharedOutput) {
        // Only the first window attaches; a second call has nothing new to say.
        let _ = self.device.set(output);
    }

    /// Call once at start-up.
    pub fn start_if_enabled(&self) {
        if self.output.config().enabled {
            self.output.set_enabled(true);
        }
    }

    /// Settings edits reach a running output on its next round.
    pub fn set_prefs(&self, prefs: &LinkPrefs) {
        self.output.set_config(prefs.clone());
        self.output.set_enabled(prefs.enabled);
    }

    pub fn is_enabled(&self) -> bool {
        self.output.is_enabled()
    }

    pub fn status(&self) -> LinkStatus {
        let net = self.output.status();
        if !net.running {
            return LinkStatus {
                error: net.error,
                ..LinkStatus::default()
            };
        }
        LinkStatus {
            running: true,
            error: net.error,
            ..self.reading.lock_unpoisoned().clone()
        }
    }

    pub fn shutdown(&self) {
        self.output.shutdown();
    }
}

/// Lets the Link page push edits into the service.
pub struct AppLinkHost(pub Arc<LinkService>);

impl LinkHost for AppLinkHost {
    fn apply(&mut self, prefs: &LinkPrefs) {
        self.0.set_prefs(prefs);
    }
}

struct LinkPump {
    engine: Arc<DjEngine>,
    session: LinkOutput,
    clock: Extrapolation,
    device: Arc<OnceLock<SharedOutput>>,
    /// From publishing the clock to hearing the frame it names.
    delay_ms: f64,
    rounds: u32,
    reading: Arc<Mutex<LinkStatus>>,
}

impl LinkPump {
    /// The leading deck and what it plays right now, or `None` when nothing usable does.
    fn beat(&mut self) -> Option<(usize, Beat)> {
        let published = self.engine.beat_clock().clock();
        let (seconds, running) = self.clock.now(published);
        let deck = published.lead.filter(|_| running)?;
        let beat = deck_beat(&self.engine, deck, seconds, published.speed)?;
        beat.usable().then_some((deck, beat))
    }

    fn measure_delay(&mut self) {
        let stats = self.device.get().map(|output| output.lock().stats());
        self.delay_ms = stats.as_ref().map_or(0.0, heard_after_ms);
    }

    fn report(&mut self, deck: Option<usize>) {
        let status = LinkStatus {
            running: true,
            peers: self.session.peers(),
            bpm: self.session.tempo(),
            deck: deck.map(|d| d + 1),
            error: None,
        };
        *self.reading.lock_unpoisoned() = status;
    }
}

impl Pump for LinkPump {
    type Config = LinkPrefs;

    fn tick(&mut self, prefs: &LinkPrefs) -> Result<u64, String> {
        let slow = self.rounds.is_multiple_of(SLOW_ROUNDS);
        self.rounds = self.rounds.wrapping_add(1);
        if slow {
            self.measure_delay();
        }
        let leading = self.beat();
        let changed = leading.is_some_and(|(_, beat)| {
            let heard_in = (self.delay_ms + f64::from(prefs.offset_ms)) * 1_000.0;
            self.session.lead(&beat, heard_in as i64)
        });
        if slow {
            self.report(leading.map(|(deck, _)| deck));
        }
        Ok(changed.into())
    }

    fn period(&self, _: &LinkPrefs) -> Duration {
        ROUND
    }

    fn finish(&mut self) {
        self.engine.beat_clock().set_outputs(false, false);
        *self.reading.lock_unpoisoned() = LinkStatus::default();
    }
}

/// The clock names a block's last frame, which is heard one block after its first.
fn heard_after_ms(stats: &AudioStats) -> f64 {
    if stats.sample_rate <= 0.0 {
        return 0.0;
    }
    stats.output_path_ms() + 1_000.0 * stats.buffer_size as f64 / stats.sample_rate
}

/// Tempo and beat `seconds` into the track on `deck`; `None` without a beat grid.
fn deck_beat(engine: &DjEngine, deck: usize, seconds: f64, speed: f64) -> Option<Beat> {
    let grid = engine.deck_control(deck).grid()?;
    let rate = engine.deck(deck).file_sample_rate();
    let frame = seconds * rate;
    let segment = grid.segment_at(frame as i64);
    let beats_per_bar = f64::from(grid.beats_per_bar());
    Some(Beat {
        // From the grid's own stretch, so a track that changes tempo is followed.
        bpm: segment.beats_per_frame * rate * 60.0 * speed,
        beat: segment.beat_at(frame),
        beats_per_bar,
        hold_phase: in_partial_loop(engine, deck, frame, segment.beats_per_frame, beats_per_bar),
    })
}

/// Inside a loop that is not whole bars, whose every repeat would restart the bar.
fn in_partial_loop(engine: &DjEngine, deck: usize, frame: f64, per_frame: f64, bar: f64) -> bool {
    let deck = engine.deck(deck);
    if !deck.is_looping() || bar <= 0.0 {
        return false;
    }
    let bounds = deck.loop_state();
    let inside = (bounds.start as f64..bounds.end as f64).contains(&frame);
    let bars = (bounds.end - bounds.start) as f64 * per_frame / bar;
    let off = (bars - bars.round()).abs() * bar;
    inside && (bars.round() < 1.0 || off > LOOP_SLACK_BEATS)
}

#[cfg(test)]
mod tests;
