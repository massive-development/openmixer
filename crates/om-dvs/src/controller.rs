//! Pure mode logic: readings in, deck actions out. No I/O, no allocation.
//!
//! The engine deck has a playback rate of 0..=8 and cannot run backwards, so reverse motion
//! (backspins, scratches) pauses the deck and walks it with seeks; reverse is therefore silent.
//! Seeks interrupt audio and leave an active loop, so they are throttled: forward drift is only
//! corrected above [`DRIFT_SECONDS`], at most every [`SEEK_INTERVAL`] seconds (needle drops over
//! [`JUMP_SECONDS`] seek at once), and rate changes below [`RATE_DEADBAND`] are ignored.
//!
//! The deck is only paused for a lost signal after the record has been read once, so choosing a
//! DVS mode with no turntable connected does not stop a playing deck.

use crate::decoder::DvsReading;
use crate::signal;
use crate::{DvsError, DvsMode};

/// Upper end of the engine deck's rate range.
pub const MAX_DECK_RATE: f64 = 8.0;
/// Position error tolerated while playing forward.
const DRIFT_SECONDS: f64 = 0.05;
/// An error this large is a needle drop and is not throttled.
const JUMP_SECONDS: f64 = 0.5;
/// Minimum time between drift corrections.
const SEEK_INTERVAL: f64 = 0.1;
/// Minimum time between seeks while walking backwards.
const REVERSE_SEEK_INTERVAL: f64 = 0.03;
/// Rate changes smaller than this are timecode jitter.
const RATE_DEADBAND: f64 = 0.002;
/// In relative mode a deck this far from the accumulator was moved by the user.
const REANCHOR_SECONDS: f64 = 0.25;

/// One thing the deck's owner should do, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DvsAction {
    /// Set the deck rate, 0..=[`MAX_DECK_RATE`].
    SetRate(f64),
    /// Seek to this track time (multiply by the file sample rate for a frame).
    SeekSeconds(f64),
    SetPlaying(bool),
    /// Route the DVS input straight to the deck's mixer channel, or stop doing so.
    Thru(bool),
}

const MAX_ACTIONS: usize = 4;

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
    since_seek: f64,
    relative: Option<f64>,
    remaining: f64,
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
            since_seek: SEEK_INTERVAL,
            relative: None,
            remaining: vinyl_length,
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
            self.since_seek = SEEK_INTERVAL;
        }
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
        self.since_seek += dt;
        self.remaining = reading.remaining_seconds.clamp(0.0, self.vinyl_length);
        let mut actions = DvsActions::default();
        self.update_thru(&mut actions);
        match self.mode {
            DvsMode::Absolute => self.absolute(reading, deck_position, &mut actions),
            DvsMode::Relative => self.relative(reading, deck_position, dt, &mut actions),
            DvsMode::Internal | DvsMode::Thru => {}
        }
        DvsUpdate {
            deck: self.deck,
            actions,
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
        let target = reading.position_seconds.clamp(0.0, self.vinyl_length);
        let error = (target - deck).abs();
        if reading.speed < 0.0 {
            return self.reverse(target, error, actions);
        }
        self.follow_rate(reading.speed, actions);
        let drifted = error > DRIFT_SECONDS && self.since_seek >= SEEK_INTERVAL;
        if error > JUMP_SECONDS || drifted {
            self.seek(target, actions);
        }
        self.set_playing(true, actions);
    }

    fn relative(&mut self, reading: &DvsReading, deck: f64, dt: f64, actions: &mut DvsActions) {
        if !reading.is_playing() {
            self.relative = None;
            return self.stop(actions);
        }
        self.engaged = true;
        let forward = reading.speed > 0.0;
        let mut position = self.relative.map_or(deck, |p| p + reading.speed * dt);
        // Forward the deck plays by itself, so a gap means a hotcue or loop moved it.
        if forward && (position - deck).abs() > REANCHOR_SECONDS {
            position = deck;
        }
        let position = position.max(0.0);
        self.relative = Some(position);
        if !forward {
            return self.reverse(position, (position - deck).abs(), actions);
        }
        self.follow_rate(reading.speed, actions);
        self.set_playing(true, actions);
    }

    fn reverse(&mut self, target: f64, error: f64, actions: &mut DvsActions) {
        self.set_playing(false, actions);
        if error > 0.0 && self.since_seek >= REVERSE_SEEK_INTERVAL {
            self.seek(target, actions);
        }
    }

    fn stop(&mut self, actions: &mut DvsActions) {
        if self.engaged {
            self.set_playing(false, actions);
        }
    }

    fn follow_rate(&mut self, speed: f64, actions: &mut DvsActions) {
        let rate = speed.clamp(0.0, MAX_DECK_RATE);
        if self.rate.is_none_or(|r| (r - rate).abs() > RATE_DEADBAND) {
            self.rate = Some(rate);
            actions.push(DvsAction::SetRate(rate));
        }
    }

    fn seek(&mut self, target: f64, actions: &mut DvsActions) {
        self.since_seek = 0.0;
        actions.push(DvsAction::SeekSeconds(target));
    }

    fn set_playing(&mut self, playing: bool, actions: &mut DvsActions) {
        if self.playing != Some(playing) {
            self.playing = Some(playing);
            actions.push(DvsAction::SetPlaying(playing));
        }
    }
}
