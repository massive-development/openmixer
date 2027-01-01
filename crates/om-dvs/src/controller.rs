//! Pure mode logic: readings in, deck actions out. No I/O, no allocation.
//!
//! The deck's rate is a magnitude (0..=8) with a separate reverse switch, so backwards motion
//! (backspins, scratches) plays and is heard. Seeks interrupt audio and leave an active loop, so
//! only a needle drop (an error over [`JUMP_SECONDS`]) seeks; smaller drift is closed by nudging
//! the rate by at most [`MAX_NUDGE`].
//!
//! Relative mode follows speed alone, so it starts as soon as the speed is readable; it does not
//! wait for a position fix. It does not nudge while the deck loops, which would bend the pitch.
//!
//! In absolute mode the target leads the needle by the measured latency (see
//! [`DvsController::set_latency`]), so the deck does not trail it.
//!
//! The deck is only paused for a lost signal after the record has been read once, so choosing a
//! DVS mode with no turntable connected does not stop a playing deck.

use crate::decoder::DvsReading;
use crate::signal;
use crate::{DvsError, DvsMode};

/// Upper end of the engine deck's rate range.
pub const MAX_DECK_RATE: f64 = 8.0;
/// Position error left alone: below the deck's position reporting granularity.
const DRIFT_SECONDS: f64 = 0.02;
/// An error this large is a needle drop and seeks.
const JUMP_SECONDS: f64 = 0.5;
/// Rate added per second of position error.
const NUDGE_GAIN: f64 = 2.0;
/// Most a drift correction changes the rate.
const MAX_NUDGE: f64 = 0.25;
/// Latency compensation accepted, in seconds.
const LATENCY_RANGE: (f64, f64) = (-0.2, 0.5);
/// Rate changes smaller than this are timecode jitter.
const RATE_DEADBAND: f64 = 0.002;
/// In relative mode a deck this far from the accumulator was moved by the user.
const REANCHOR_SECONDS: f64 = 0.25;
/// Speed magnitudes that can be a platter at a settled pitch, rather than one stopping or thrown.
const STEADY_RANGE: (f64, f64) = (0.5, 2.0);
/// Speeds this close together count as unchanging.
const STEADY_TOLERANCE: f64 = 0.01;
/// How long the speed must hold to count as steady.
const STEADY_SECONDS: f64 = 0.5;

/// One thing the deck's owner should do, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DvsAction {
    /// Set the deck rate, 0..=[`MAX_DECK_RATE`].
    SetRate(f64),
    /// Play backwards (true) or forwards.
    SetReverse(bool),
    /// Seek to this track time (multiply by the file sample rate for a frame).
    SeekSeconds(f64),
    SetPlaying(bool),
    /// Route the DVS input straight to the deck's mixer channel, or stop doing so.
    Thru(bool),
}

const MAX_ACTIONS: usize = 5;

/// A small fixed list of actions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvsActions {
    items: [DvsAction; MAX_ACTIONS],
    len: usize,
}

impl Default for DvsActions {
    fn default() -> Self {
        Self {
            items: [DvsAction::Thru(false); MAX_ACTIONS],
            len: 0,
        }
    }
}

impl DvsActions {
    fn push(&mut self, action: DvsAction) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = action;
            self.len += 1;
        }
    }

    pub fn as_slice(&self) -> &[DvsAction] {
        &self.items[..self.len]
    }
}

/// Actions for one deck.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvsUpdate {
    /// Target deck index.
    pub deck: usize,
    pub actions: DvsActions,
}

/// Per-deck DVS state machine.
#[derive(Debug, Clone)]
pub struct DvsController {
    deck: usize,
    mode: DvsMode,
    vinyl_length: f64,
    engaged: bool,
    playing: Option<bool>,
    rate: Option<f64>,
    thru: bool,
    reverse: bool,
    latency: f64,
    relative: Option<f64>,
    remaining: f64,
    looping: bool,
    /// The speed being timed, and for how long it has held.
    settling: (f64, f64),
    steady: Option<f64>,
}

impl DvsController {
    pub fn new(deck: usize, mode: DvsMode, vinyl_length_seconds: f64) -> Result<Self, DvsError> {
        let vinyl_length = signal::check_vinyl_length(vinyl_length_seconds)?;
        Ok(Self {
            deck,
            mode,
            vinyl_length,
            engaged: false,
            playing: None,
            rate: None,
            thru: false,
            reverse: false,
            latency: 0.0,
            relative: None,
            remaining: vinyl_length,
            looping: false,
            settling: (0.0, 0.0),
            steady: None,
        })
    }

    pub fn mode(&self) -> DvsMode {
        self.mode
    }

    /// Changes mode; the next update emits whatever the new mode needs.
    pub fn set_mode(&mut self, mode: DvsMode) {
        if mode != self.mode {
            self.mode = mode;
            self.engaged = false;
            self.playing = None;
            self.rate = None;
            self.relative = None;
        }
    }

    /// Seconds from the needle reading to sound leaving the deck: input, decode and output
    /// buffering. Absolute mode aims this far ahead of the needle, in the direction it moves.
    pub fn set_latency(&mut self, seconds: f64) {
        if seconds.is_finite() {
            self.latency = seconds.clamp(LATENCY_RANGE.0, LATENCY_RANGE.1);
        }
    }

    /// Whether the deck has an active loop or loop roll.
    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// Absolute or relative: the modes in which the record moves the deck.
    pub fn follows_record(&self) -> bool {
        matches!(self.mode, DvsMode::Absolute | DvsMode::Relative)
    }

    /// The record has been read in a mode that follows it, so this controller drives the deck.
    pub fn is_driving(&self) -> bool {
        self.engaged && self.follows_record()
    }

    /// The last rate the platter held, forwards: the deck's tempo once the record lets go.
    pub fn steady_rate(&self) -> Option<f64> {
        self.steady
    }

    /// The deck was last told to play backwards.
    pub fn is_reversing(&self) -> bool {
        self.reverse
    }

    /// Vinyl time left under the needle at the last update.
    pub fn remaining_seconds(&self) -> f64 {
        self.remaining
    }

    /// The accumulated track position in relative mode, once locked.
    pub fn relative_position(&self) -> Option<f64> {
        self.relative
    }

    /// Feeds one reading; `deck_position` is the deck's current track time, `dt` the time since
    /// the previous call.
    pub fn update(&mut self, reading: &DvsReading, deck_position: f64, dt: f64) -> DvsUpdate {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.remaining = reading.remaining_seconds.clamp(0.0, self.vinyl_length);
        let mut actions = DvsActions::default();
        self.update_thru(&mut actions);
        self.settle(reading, dt);
        match self.mode {
            DvsMode::Absolute => self.absolute(reading, deck_position, &mut actions),
            DvsMode::Relative => self.relative(reading, deck_position, dt, &mut actions),
            // Leaving a mode that follows the record must not leave the deck backwards.
            DvsMode::Internal | DvsMode::Thru => self.set_reverse(false, &mut actions),
        }
        DvsUpdate {
            deck: self.deck,
            actions,
        }
    }

    /// Times how long the platter has held one speed; a braking or scratched one never settles.
    fn settle(&mut self, reading: &DvsReading, dt: f64) {
        let speed = reading.speed;
        let plausible = (STEADY_RANGE.0..=STEADY_RANGE.1).contains(&speed);
        if !reading.has_speed() || !plausible {
            self.settling = (0.0, 0.0);
            return;
        }
        let (anchor, held) = self.settling;
        if (speed - anchor).abs() > STEADY_TOLERANCE {
            self.settling = (speed, 0.0);
            return;
        }
        let held = held + dt;
        self.settling = (anchor, held);
        if held + 1e-9 >= STEADY_SECONDS {
            self.steady = Some(anchor);
        }
    }

    fn update_thru(&mut self, actions: &mut DvsActions) {
        let thru = self.mode == DvsMode::Thru;
        if thru != self.thru {
            self.thru = thru;
            actions.push(DvsAction::Thru(thru));
        }
    }

    fn absolute(&mut self, reading: &DvsReading, deck: f64, actions: &mut DvsActions) {
        if !reading.is_playing() {
            return self.stop(actions);
        }
        self.engaged = true;
        let needle = reading.position_seconds + reading.speed * self.latency;
        let target = needle.clamp(0.0, self.vinyl_length);
        let error = target - deck;
        self.set_reverse(reading.speed < 0.0, actions);
        if error.abs() > JUMP_SECONDS {
            self.follow_rate(reading.speed.abs(), actions);
            self.seek(target, actions);
        } else {
            self.follow_rate(nudged(reading.speed, error), actions);
        }
        self.set_playing(true, actions);
    }

    fn relative(&mut self, reading: &DvsReading, deck: f64, dt: f64, actions: &mut DvsActions) {
        if !reading.has_speed() {
            self.relative = None;
            return self.stop(actions);
        }
        self.engaged = true;
        let mut position = self.relative.map_or(deck, |p| p + reading.speed * dt);
        // The deck plays by itself, so a large gap means a hotcue or loop moved it. A loop moves
        // it backwards over and over, so the accumulator stays with the deck while it lasts.
        if self.looping || (position - deck).abs() > REANCHOR_SECONDS {
            position = deck;
        }
        let position = position.max(0.0);
        self.relative = Some(position);
        self.set_reverse(reading.speed < 0.0, actions);
        self.follow_rate(nudged(reading.speed, position - deck), actions);
        self.set_playing(true, actions);
    }

    fn stop(&mut self, actions: &mut DvsActions) {
        if self.engaged {
            self.set_playing(false, actions);
            self.set_reverse(false, actions);
        }
    }

    fn set_reverse(&mut self, reverse: bool, actions: &mut DvsActions) {
        if self.reverse != reverse {
            self.reverse = reverse;
            actions.push(DvsAction::SetReverse(reverse));
        }
    }

    fn follow_rate(&mut self, rate: f64, actions: &mut DvsActions) {
        let rate = rate.clamp(0.0, MAX_DECK_RATE);
        if self.rate.is_none_or(|r| (r - rate).abs() > RATE_DEADBAND) {
            self.rate = Some(rate);
            actions.push(DvsAction::SetRate(rate));
        }
    }

    fn seek(&mut self, target: f64, actions: &mut DvsActions) {
        actions.push(DvsAction::SeekSeconds(target));
    }

    fn set_playing(&mut self, playing: bool, actions: &mut DvsActions) {
        if self.playing != Some(playing) {
            self.playing = Some(playing);
            actions.push(DvsAction::SetPlaying(playing));
        }
    }
}

/// The deck's rate magnitude for signed `speed` and a position `error` (target minus deck, in
/// track seconds), pushed towards the target in the direction of travel.
fn nudged(speed: f64, error: f64) -> f64 {
    if error.abs() <= DRIFT_SECONDS {
        return speed.abs();
    }
    let along = error * speed.signum();
    speed.abs() + (along * NUDGE_GAIN).clamp(-MAX_NUDGE, MAX_NUDGE)
}
