//! The device-independent mapping layer shared by [`crate::midi`] and [`crate::hid`]: how a
//! control's input becomes a parameter value, how learn is armed, and how LEDs follow engine state.

mod lamps;
mod learn;
mod pickup;

use om_core::{ParamId, ParameterTarget, StateReader};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use lamps::{Blink, Lamps, Light, OutputMode};
pub use pickup::Pickup;
pub(crate) use learn::default_center;
pub use learn::{LearnRequest, LearnSlot, LearnType};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MapMode {
    Absolute,
    Relative,
    #[serde(rename = "relative2c")]
    RelativeTwosComplement,
    Button,
    Toggle,
    Absolute14,
}

impl MapMode {
    /// The JSON spelling of the mode.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Absolute => "absolute",
            Self::Relative => "relative",
            Self::RelativeTwosComplement => "relative2c",
            Self::Button => "button",
            Self::Toggle => "toggle",
            Self::Absolute14 => "absolute14",
        }
    }

    /// Toggle and relative modes start from the parameter's current value.
    fn reads_current(self) -> bool {
        matches!(
            self,
            Self::Toggle | Self::Relative | Self::RelativeTwosComplement
        )
    }
}

/// What a control did, already decoded from its protocol.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// Position of an absolute control, 0 to 1.
    Position(f64),
    /// Signed detents or ticks of a relative control.
    Turn(f64),
    Press(bool),
}

/// The range and behaviour of one binding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    pub mode: MapMode,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub invert: bool,
    /// The value in the middle of travel, when it is not halfway from `min` to `max`.
    pub center: Option<f64>,
}

/// Travel either side of the middle that reads as the centre: 7-bit controllers send 63 or 64
/// there, never a true half.
const CENTRE_HALF_WIDTH: f64 = 0.6 / 127.0;

/// Whether `x` lies strictly inside the range, in either direction.
pub(crate) fn between(x: f64, a: f64, b: f64) -> bool {
    x > a.min(b) && x < a.max(b)
}

impl Scale {
    /// The value at `norm` (0 to 1) of travel, linear on each side of a centre.
    fn position(&self, norm: f64) -> f64 {
        let Some(center) = self.center.filter(|&c| between(c, self.min, self.max)) else {
            return self.min + norm * (self.max - self.min);
        };
        let (low, high) = (0.5 - CENTRE_HALF_WIDTH, 0.5 + CENTRE_HALF_WIDTH);
        if norm < low {
            self.min + (center - self.min) * (norm / low)
        } else if norm > high {
            center + (self.max - center) * ((norm - high) / (1.0 - high))
        } else {
            center
        }
    }

    /// The new value given `current`, or `None` when the input does not change the parameter
    /// (a toggle's release, for one). Not yet clamped.
    pub fn next(&self, input: Input, current: f64) -> Option<f64> {
        match input {
            Input::Position(norm) => {
                let norm = if self.invert { 1.0 - norm } else { norm };
                Some(self.position(norm))
            }
            Input::Turn(ticks) => {
                let ticks = if self.invert { -ticks } else { ticks };
                Some(current + ticks * self.step)
            }
            Input::Press(pressed) if self.mode == MapMode::Toggle => {
                pressed.then_some(if current == self.max {
                    self.min
                } else {
                    self.max
                })
            }
            Input::Press(pressed) => Some(if pressed != self.invert {
                self.max
            } else {
                self.min
            }),
        }
    }
}

/// Where a binding's value goes, and where its current value comes from.
pub struct Outlet<'a> {
    /// Last value produced per parameter id, or its initial value.
    pub values: &'a mut HashMap<String, f64>,
    pub target: Option<&'a dyn ParameterTarget>,
    /// The engine's live values: the truth for toggle and relative when the id is known.
    pub reader: Option<&'a dyn StateReader>,
}

impl Outlet<'_> {
    /// Applies `input` to `id`. True when a parameter update was produced.
    pub fn apply(&mut self, id: &str, scale: &Scale, input: Input) -> bool {
        let stored = self.values.get(id).copied().unwrap_or(0.0);
        // A delta target gets this turn's ticks, not a running total.
        let current = if ParamId::is_delta_id(id) {
            0.0
        } else {
            stored
        };
        let current = match self.reader {
            Some(reader) if scale.mode.reads_current() => reader.read_state(id).unwrap_or(current),
            _ => current,
        };
        let Some(raw) = scale.next(input, current) else {
            return false;
        };
        let value = raw.clamp(scale.min.min(scale.max), scale.min.max(scale.max));
        let held = ParamId::is_edge_id(id) && !(stored < 0.5 && value >= 0.5);
        match self.values.get_mut(id) {
            Some(slot) => *slot = value,
            None => {
                self.values.insert(id.to_owned(), value);
            }
        }
        if held {
            return false;
        }
        if let Some(target) = self.target {
            target.set_parameter(id, value);
        }
        true
    }
}
