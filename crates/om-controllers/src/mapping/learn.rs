//! Arming learn: which parameter the next operated control binds to. Arm and cancel come from the
//! control thread, capture from the device thread. An atomic flag keeps the not-armed path
//! lock-free.

mod defaults;

use crate::lock;
use om_core::ParamId;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// What the learned control is. `Auto`: notes become buttons, CCs and pitch bend absolute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnType {
    Auto,
    Absolute,
    Relative,
    RelativeTwosComplement,
    Button,
    Toggle,
    Absolute14,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LearnRequest {
    pub target: String,
    pub learn_type: LearnType,
    pub min: f64,
    pub max: f64,
    /// Negative: the mapping default, `(max - min) / 127`.
    pub step: f64,
    pub initial: f64,
    /// `false`: bind to the channel the control sent on.
    pub any_channel: bool,
    pub invert: bool,
    /// `None`: the control's own detent, if the range is its own.
    pub center: Option<f64>,
    /// Soft takeover for a learned absolute control (MIDI).
    pub pickup: bool,
}

impl Default for LearnRequest {
    fn default() -> Self {
        Self {
            target: String::new(),
            learn_type: LearnType::Auto,
            min: 0.0,
            max: 1.0,
            step: -1.0,
            initial: 0.0,
            any_channel: false,
            invert: false,
            center: None,
            pickup: false,
        }
    }
}

impl LearnRequest {
    /// A new request for `target` with the default range and type.
    pub fn new(target: &str) -> Self {
        Self {
            target: target.to_owned(),
            ..Self::default()
        }
    }

    /// Sensible type and range for a router id (eq -48..6 dB, filter -1..1, rate 0.92..1.08,
    /// sampler pad volume/pitch/mode, buttons for pfl/play/...).
    pub fn for_target(id: &str) -> Self {
        let mut r = Self::new(id);
        if let Some((min, max, detent)) = detent_of(id) {
            (r.min, r.max, r.initial) = (min, max, detent);
        } else if id.ends_with(".rate") {
            r.min = 0.92;
            r.max = 1.08;
            r.initial = 1.0;
        } else if id == "lighting.pattern" {
            // Spectrum, VU meter, pulse.
            r.max = 2.0;
        } else if id == "sync.mode" {
            // Beat, bar, phrase, tempo only.
            r.max = 3.0;
        } else if id.starts_with("sampler.pad") {
            if id.ends_with(".volume") {
                r.max = 1.5;
                r.initial = 1.0;
            } else if id.ends_with(".pitch") {
                r.min = -12.0;
                r.max = 12.0;
            } else if id.ends_with(".mode") {
                // One-shot, gate, loop.
                r.max = 2.0;
            }
        }
        if ends_with_any(
            id,
            &[
                ".play",
                ".keylock",
                ".sync",
                ".sync.master",
                ".slip",
                ".quantize",
                ".keep.pause",
                ".keep.jump",
                ".keep.load",
                "lighting.enable",
            ],
        ) {
            r.learn_type = LearnType::Toggle;
        } else if ends_with_any(
            id,
            &[
                ".pfl",
                ".clear",
                ".loop.exit",
                ".loop.reloop",
                ".cue",
                ".reverse",
            ],
        ) || id.contains(".hotcue")
            || id.contains(".loop.quantized.")
        {
            r.learn_type = LearnType::Button;
        }
        if let Ok(parsed) = id.parse::<ParamId>() {
            defaults::apply(&mut r, &parsed);
        }
        r
    }

    /// Applies what the user picked for the control, over the target's own type. A target that
    /// takes encoder ticks only reads as an encoder.
    pub fn choose(mut self, control: Option<LearnType>, pickup: bool) -> Self {
        let encoder = |c| {
            matches!(
                c,
                LearnType::Relative | LearnType::RelativeTwosComplement
            )
        };
        if let Some(c) = control.filter(|&c| !ParamId::is_delta_id(&self.target) || encoder(c)) {
            self.learn_type = c;
        }
        self.pickup = pickup;
        self
    }

    /// The requested step, or `(max - min) / 127`.
    pub fn step_or_default(&self) -> f64 {
        if self.step >= 0.0 {
            self.step
        } else {
            (self.max - self.min) / 127.0
        }
    }
}

/// Controls with a detent, as `(min, max, detent)`: the on-screen knob sits on the detent at
/// 12 o'clock.
fn detent_of(id: &str) -> Option<(f64, f64, f64)> {
    if ends_with_any(id, &[".eq.low", ".eq.mid", ".eq.high"]) {
        Some((-48.0, 6.0, 0.0))
    } else if id.ends_with(".filter") {
        Some((-1.0, 1.0, 0.0))
    } else if id.ends_with(".trim") {
        Some((0.0, 4.0, 1.0))
    } else if id == "mixer.master" || id == "mixer.cue.level" {
        Some((0.0, 2.0, 1.0))
    } else {
        None
    }
}

/// The centre a binding gets when it names none: the control's detent, when the binding spans the
/// control's own range. Another range stays linear.
pub(crate) fn default_center(target: &str, min: f64, max: f64) -> Option<f64> {
    let (low, high, detent) = detent_of(target)?;
    ((min.min(max), min.max(max)) == (low, high)).then_some(detent)
}

fn ends_with_any(id: &str, tails: &[&str]) -> bool {
    tails.iter().any(|t| id.ends_with(t))
}

#[derive(Debug, Default)]
pub struct LearnSlot {
    request: Mutex<LearnRequest>,
    armed: AtomicBool,
}

impl LearnSlot {
    /// Arms with `request`. An empty target disarms.
    pub fn arm(&self, request: LearnRequest) {
        let mut guard = lock(&self.request);
        self.armed
            .store(!request.target.is_empty(), Ordering::Release);
        *guard = request;
    }

    pub fn cancel(&self) {
        let _guard = lock(&self.request);
        self.armed.store(false, Ordering::Release);
    }

    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    pub fn request(&self) -> LearnRequest {
        lock(&self.request).clone()
    }

    /// Runs `bind` on the armed request and disarms when it returns a binding; a control it
    /// cannot bind leaves learn armed.
    pub fn take<T>(&self, bind: impl FnOnce(&LearnRequest) -> Option<T>) -> Option<T> {
        if !self.is_armed() {
            return None;
        }
        let request = lock(&self.request);
        if !self.armed.load(Ordering::Relaxed) {
            return None;
        }
        let bound = bind(&request)?;
        self.armed.store(false, Ordering::Release);
        Some(bound)
    }
}
