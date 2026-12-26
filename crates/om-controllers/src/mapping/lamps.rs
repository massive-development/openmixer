//! LED behaviour (on/off, level meter, blink) and the change tracking that sends a lamp's value
//! only when it differs from what was last sent.

use om_core::{StateKey, StateReader};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    #[default]
    Bool,
    Level,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blink {
    #[default]
    None,
    #[serde(rename = "on")]
    WhenOn,
    #[serde(rename = "off")]
    WhenOff,
}

/// How a state value becomes a controller value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub mode: OutputMode,
    pub on_value: i32,
    pub off_value: i32,
    /// Bool mode: state at or above this is "on".
    pub threshold: f64,
    /// Level mode: the state range mapped onto `off_value..on_value`.
    pub min: f64,
    pub max: f64,
    pub blink: Blink,
    /// Half period.
    pub blink_ms: i32,
}

impl Light {
    /// The controller value for `state` at `now_ms` (any monotonic clock, milliseconds).
    pub fn evaluate(&self, state: f64, now_ms: f64) -> i32 {
        if self.mode == OutputMode::Level {
            let norm = ((state - self.min) / (self.max - self.min)).clamp(0.0, 1.0);
            let value =
                f64::from(self.off_value) + norm * f64::from(self.on_value - self.off_value);
            return value.round() as i32;
        }
        let on = state >= self.threshold;
        let blinking = match self.blink {
            Blink::WhenOn => on,
            Blink::WhenOff => !on,
            Blink::None => false,
        };
        if !blinking {
            return if on { self.on_value } else { self.off_value };
        }
        // Lit on even half periods, so every blinking lamp shares one phase.
        let phase = (now_ms / f64::from(self.blink_ms)).floor() as i64;
        if phase % 2 == 0 {
            self.on_value
        } else {
            self.off_value
        }
    }
}

/// The lamps of one device: what each reads and what was last sent to it.
#[derive(Default)]
pub struct Lamps {
    /// Per lamp: its source id, parsed once.
    keys: Vec<StateKey>,
    lights: Vec<Light>,
    /// Scratch for one pass.
    values: Vec<Option<f64>>,
    last_sent: Vec<Option<i32>>,
}

impl Lamps {
    pub fn new<'a>(lamps: impl IntoIterator<Item = (&'a str, Light)>) -> Self {
        let (keys, lights): (Vec<_>, Vec<_>) = lamps
            .into_iter()
            .map(|(source, light)| (StateKey::new(source), light))
            .unzip();
        Self {
            values: vec![None; keys.len()],
            last_sent: vec![None; keys.len()],
            keys,
            lights,
        }
    }

    /// Forgets what was sent: the next update re-sends every lamp (controller reconnected).
    pub fn resend(&mut self) {
        self.last_sent.fill(None);
    }

    /// Calls `send(index, value)` for each lamp whose value changed; returns how many.
    pub fn update(
        &mut self,
        state: &dyn StateReader,
        now_ms: f64,
        mut send: impl FnMut(usize, i32),
    ) -> usize {
        // One read for the whole pass, so every lamp sees the same state.
        state.read_states(&self.keys, &mut self.values);
        let mut sent = 0;
        for (i, light) in self.lights.iter().enumerate() {
            // An unknown id (a plugin that is not loaded) leaves its lamp alone.
            let Some(value) = self.values[i].map(|s| light.evaluate(s, now_ms)) else {
                continue;
            };
            if self.last_sent[i] != Some(value) {
                send(i, value);
                self.last_sent[i] = Some(value);
                sent += 1;
            }
        }
        sent
    }
}
