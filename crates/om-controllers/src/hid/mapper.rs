//! Applies a [`HidMap`] to decoded control changes and forwards the results to a
//! [`ParameterTarget`], with the same modes and learn behaviour as the MIDI mapper.
//!
//! Control-thread safe. The state lock is held across the target call, so the target must not call
//! back into this mapper on the same thread. Never call from the audio thread.

use crate::hid::decode::{Change, Decoder};
use crate::hid::error::HidError;
use crate::hid::map::{default_mode, mode_fits, Control, ControlKind, HidBinding, HidMap};
use crate::lock;
use crate::mapping::{Input, LearnRequest, LearnSlot, LearnType, MapMode, Outlet};
use om_core::{ParamId, ParameterTarget, StateReader};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

struct State {
    map: HidMap,
    /// Controls in [`HidMap::controls`] order.
    controls: Vec<Control>,
    values: HashMap<String, f64>,
    target: Option<Arc<dyn ParameterTarget>>,
    reader: Option<Arc<dyn StateReader>>,
    /// Axis values first seen since learn was armed, to tell a moved control from a noisy one.
    learn_base: HashMap<usize, u32>,
}

pub struct HidMapper {
    state: Mutex<State>,
    learn: LearnSlot,
}

impl HidMapper {
    pub fn new(map: HidMap) -> Result<Self, HidError> {
        map.validate()?;
        let controls = map.controls().cloned().collect();
        let values = map
            .mappings
            .iter()
            .map(|m| (m.target.clone(), m.initial.unwrap_or(m.min)))
            .collect();
        Ok(Self {
            state: Mutex::new(State {
                map,
                controls,
                values,
                target: None,
                reader: None,
                learn_base: HashMap::new(),
            }),
            learn: LearnSlot::default(),
        })
    }

    pub fn set_target(&self, target: Arc<dyn ParameterTarget>) {
        lock(&self.state).target = Some(target);
    }

    pub fn set_state_reader(&self, reader: Arc<dyn StateReader>) {
        lock(&self.state).reader = Some(reader);
    }

    /// A copy of the live map, learned bindings included.
    pub fn snapshot(&self) -> HidMap {
        lock(&self.state).map.clone()
    }

    /// The next control operated binds to `request.target` and is not forwarded.
    pub fn arm_learn(&self, request: LearnRequest) {
        let mut state = lock(&self.state);
        state.learn_base.clear();
        self.learn.arm(request);
    }

    pub fn cancel_learn(&self) {
        self.learn.cancel();
    }

    pub fn is_learning(&self) -> bool {
        self.learn.is_armed()
    }

    pub fn value(&self, target_id: &str) -> f64 {
        lock(&self.state)
            .values
            .get(target_id)
            .copied()
            .unwrap_or(0.0)
    }

    /// A fresh decoder for one opened device.
    pub fn decoder(&self) -> Decoder {
        Decoder::new(&lock(&self.state).map)
    }

    /// Feeds one input report through the map. Returns the number of parameter updates produced.
    pub fn handle_report(&self, decoder: &mut Decoder, report: &[u8]) -> usize {
        let mut state = lock(&self.state);
        let changes = decoder.decode(&state.map, report);
        changes
            .into_iter()
            .map(|change| {
                if self.learn.is_armed() {
                    self.capture(&mut state, change);
                    0
                } else {
                    apply(&mut state, change, false)
                }
            })
            .sum()
    }

    /// Releases every button the decoder last saw held, for a device that is going away.
    pub fn release_held(&self, decoder: &Decoder) {
        let mut state = lock(&self.state);
        for change in decoder.held(&state.map) {
            apply(&mut state, change, true);
        }
    }

    /// A learned control replaces whatever the target or the control was bound to.
    fn capture(&self, state: &mut State, change: Change) {
        let Some(control) = state.controls.get(change.control) else {
            return;
        };
        let moved = match control.kind {
            ControlKind::Button => change.raw != 0,
            ControlKind::Encoder => change.ticks != 0,
            ControlKind::Axis => {
                let base = *state.learn_base.entry(change.control).or_insert(change.raw);
                // A sixteenth of the travel: more than a resting pot's jitter.
                base.abs_diff(change.raw) > (control.top() - control.min) / 16
            }
        };
        if !moved {
            return;
        }
        let Some(binding) = self.learn.take(|request| bind_request(request, control)) else {
            return;
        };
        state
            .map
            .mappings
            .retain(|m| m.target != binding.target && m.control != binding.control);
        let initial = binding.initial.unwrap_or(binding.min);
        state.values.insert(binding.target.clone(), initial);
        state.map.mappings.push(binding);
    }
}

/// The binding learn makes for this control, or `None` when the requested type does not fit it.
fn bind_request(request: &LearnRequest, control: &Control) -> Option<HidBinding> {
    let mode = match request.learn_type {
        LearnType::Auto => default_mode(control.kind),
        LearnType::Absolute | LearnType::Absolute14 => MapMode::Absolute,
        LearnType::Relative | LearnType::RelativeTwosComplement => MapMode::Relative,
        LearnType::Button => MapMode::Button,
        LearnType::Toggle => MapMode::Toggle,
    };
    mode_fits(control.kind, mode).then(|| HidBinding {
        control: control.name.clone(),
        target: request.target.clone(),
        mode: Some(mode),
        min: request.min,
        max: request.max,
        step: Some(request.step_or_default()),
        initial: Some(request.initial),
        invert: request.invert,
        center: request.center,
    })
}

/// Every binding on the changed control.
/// `unplugged`: an inverted button rests at its maximum, which must not start or stop anything
/// live when the device goes away.
fn apply(state: &mut State, change: Change, unplugged: bool) -> usize {
    let State {
        map,
        controls,
        values,
        target,
        reader,
        ..
    } = state;
    let Some(control) = controls.get(change.control) else {
        return 0;
    };
    let mut outlet = Outlet {
        values,
        target: target.as_deref(),
        reader: reader.as_deref(),
    };
    let input = input_of(control, change);
    map.mappings
        .iter()
        .filter(|m| m.control == control.name)
        .filter(|m| !(unplugged && m.invert && ParamId::is_edge_id(&m.target)))
        .filter(|m| outlet.apply(&m.target, &m.scale(control.kind), input))
        .count()
}

fn input_of(control: &Control, change: Change) -> Input {
    match control.kind {
        ControlKind::Button => Input::Press(change.raw != 0),
        ControlKind::Encoder => Input::Turn(change.ticks as f64),
        ControlKind::Axis => {
            let travel = f64::from(change.raw.clamp(control.min, control.top()) - control.min);
            Input::Position(travel / f64::from(control.top() - control.min))
        }
    }
}
