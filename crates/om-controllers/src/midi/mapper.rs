//! Applies a [`MidiMap`] to incoming events and forwards the results to a [`ParameterTarget`]. Also
//! the editing surface for the map: learn mode, binding CRUD and save.
//!
//! Control-thread safe: a map reload or edit is atomic with respect to `handle_event` on the MIDI
//! thread. The state lock is held across the target call, so the target must not call back into
//! this mapper on the same thread. Never call from the audio thread.

use crate::lock;
use crate::mapping::{Input, LearnRequest, Outlet, Pickup};
use crate::midi::editor::{channels_overlap, write_atomic};
use crate::midi::error::MidiError;
use crate::midi::event::{MidiEvent, MidiKind};
use crate::midi::learn::MidiLearn;
use crate::midi::map::{MapMode, Mapping, MidiMap};
use crate::midi::map_files::{LoadFailure, MapFiles};
use crate::midi::output_rule::OutputRule;
use om_core::{ParamId, ParameterTarget, StateReader};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

type LearnCallback = Arc<dyn Fn(&Mapping) + Send + Sync>;
type ChannelKey = (MidiKind, i32, i32);

/// The target that holds the shift layer; the mapper consumes it.
pub const SHIFT_TARGET: &str = "controller.shift";

/// How close, as a fraction of the range, a soft-takeover control must be: about three steps.
const PICKUP_TRAVEL: f64 = 3.0 / 127.0;

/// How many received events the monitor keeps.
pub const MONITOR_CAPACITY: usize = 50;

/// One received normalised event and when it arrived (the MIDI thread's clock).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorEntry {
    pub event: MidiEvent,
    pub at: Instant,
}

#[derive(Default)]
struct State {
    target: Option<Arc<dyn ParameterTarget>>,
    map: MidiMap,
    /// (kind, channel, number) to the mappings that listen there; channel 0 is "any".
    index: HashMap<ChannelKey, Vec<usize>>,
    /// Last value produced per parameter id, or its initial value.
    values: HashMap<String, f64>,
    /// Per (channel, MSB controller): the 14-bit value so far.
    halves14: HashMap<(i32, i32), i32>,
    on_learned: Option<LearnCallback>,
    /// Reads the engine's live values. A toggle or relative message starts from the engine's value
    /// when this is installed, so the controller agrees with the UI and the engine.
    reader: Option<Arc<dyn StateReader>>,
    /// The last [`MONITOR_CAPACITY`] events, oldest first.
    monitor: VecDeque<MonitorEntry>,
    layers: Layers,
    /// Soft takeover state by mapping index; dropped when the bindings change.
    pickups: HashMap<usize, Pickup>,
}

/// Which shift controls are down, and the layer each held button was pressed on.
#[derive(Default)]
struct Layers {
    shift_held: HashSet<ChannelKey>,
    pressed: HashMap<ChannelKey, bool>,
}

#[derive(Default)]
pub struct MidiMapper {
    state: Mutex<State>,
    learn: MidiLearn,
    generation: AtomicU64,
    files: Mutex<MapFiles>,
}

impl MidiMapper {
    pub fn new() -> Self {
        Self::default()
    }

    /// Where produced parameter updates go.
    pub fn set_target(&self, target: Arc<dyn ParameterTarget>) {
        lock(&self.state).target = Some(target);
    }

    /// Where the engine's live values are read from (see [`State::reader`]).
    pub fn set_state_reader(&self, reader: Arc<dyn StateReader>) {
        lock(&self.state).reader = Some(reader);
    }

    /// Replaces the map. A bad map changes nothing.
    pub fn load_from_json(&self, json: &str) -> Result<(), MidiError> {
        let parsed = MidiMap::parse(json)?;
        self.install(parsed);
        Ok(())
    }

    /// Replaces the map with the file's. A file that is there but does not load changes nothing
    /// and is remembered, see [`MidiMapper::load_failure`].
    pub fn load_from_file(&self, path: &Path) -> Result<(), MidiError> {
        if !path.is_file() {
            return Err(MidiError::NotFound(path.to_path_buf()));
        }
        let result = fs::read_to_string(path)
            .map_err(MidiError::from)
            .and_then(|text| self.load_from_json(&text));
        let mut files = lock(&self.files);
        match &result {
            Ok(()) => files.loaded(path),
            Err(error) => files.refused(path, error.to_string()),
        }
        result
    }

    /// Why `path` would not load, while it has not loaded since.
    pub fn load_failure(&self, path: &Path) -> Option<LoadFailure> {
        lock(&self.files).failure(path)
    }

    /// Writes the current map (schema v2) to `path`, creating parent folders. The write replaces
    /// the file through a temporary sibling and keeps the previous one as `.bak`. A file the live
    /// map was not read from is also copied aside first.
    pub fn save_to_file(&self, path: &Path) -> Result<(), MidiError> {
        self.write_map(path, &self.to_json())
    }

    pub(crate) fn write_map(&self, path: &Path, json: &str) -> Result<(), MidiError> {
        let mut files = lock(&self.files);
        files.keep_foreign(path)?;
        write_atomic(path, json, true)?;
        files.saved(path);
        Ok(())
    }

    pub fn to_json(&self) -> String {
        lock(&self.state).map.to_json()
    }

    pub fn name(&self) -> String {
        lock(&self.state).map.name.clone()
    }

    pub fn set_name(&self, name: &str) {
        lock(&self.state).map.name = name.to_owned();
        self.bump();
    }

    pub fn num_mappings(&self) -> usize {
        lock(&self.state).map.mappings.len()
    }

    /// Feeds one raw message through the map. Returns the number of parameter updates produced.
    pub fn handle_message(&self, bytes: &[u8]) -> usize {
        MidiEvent::from_bytes(bytes).map_or(0, |e| self.handle_event(&e))
    }

    /// Feeds one normalised event through the map. While learn is armed the event is captured
    /// instead (and not forwarded).
    pub fn handle_event(&self, e: &MidiEvent) -> usize {
        {
            let mut s = lock(&self.state);
            if s.monitor.len() == MONITOR_CAPACITY {
                s.monitor.pop_front();
            }
            s.monitor.push_back(MonitorEntry {
                event: *e,
                at: Instant::now(),
            });
        }
        let held_shift = self.learn.is_armed()
            && self.is_shift_control(e)
            && self.learn.request().target != SHIFT_TARGET;
        if self.learn.is_armed() && !held_shift && self.capture_learned(e) {
            return 0;
        }
        self.dispatch(e, |_| true)
    }

    fn dispatch(&self, e: &MidiEvent, wanted: impl Fn(&Mapping) -> bool) -> usize {
        let mut guard = lock(&self.state);
        let State {
            map,
            index,
            values,
            halves14,
            target,
            reader,
            layers,
            pickups,
            ..
        } = &mut *guard;
        let listeners = || {
            [e.channel, 0]
                .into_iter()
                .filter_map(|channel| index.get(&(e.kind, channel, e.number)))
                .flatten()
                .copied()
        };
        let key = (e.kind, e.channel, e.number);
        if listeners().any(|i| map.mappings[i].target == SHIFT_TARGET) {
            layers.hold(key, e.is_press());
            return 0;
        }
        let buttons =
            listeners().any(|i| matches!(map.mappings[i].mode, MapMode::Button | MapMode::Toggle));
        let shifted = layers.layer(key, e.is_press(), buttons);
        // A control with nothing on the shift layer keeps working while shift is held.
        let layer = shifted && listeners().any(|i| map.mappings[i].shift);
        let mut fired = 0;
        let mut outlet = Outlet {
            values,
            target: target.as_deref(),
            reader: reader.as_deref(),
        };
        for i in listeners() {
            let m = &map.mappings[i];
            if m.shift != layer || !wanted(m) {
                continue;
            }
            let pickup = m.pickup.then(|| pickups.entry(i).or_default());
            if apply(m, e, halves14, pickup, &mut outlet) {
                fired += 1;
            }
        }
        fired
    }

    /// Whether `e` comes from a control bound to shift.
    fn is_shift_control(&self, e: &MidiEvent) -> bool {
        let s = lock(&self.state);
        [e.channel, 0].iter().any(|&channel| {
            s.index
                .get(&(e.kind, channel, e.number))
                .is_some_and(|l| l.iter().any(|&i| s.map.mappings[i].target == SHIFT_TARGET))
        })
    }

    /// Whether a shift control is held now.
    pub fn is_shifted(&self) -> bool {
        !lock(&self.state).layers.shift_held.is_empty()
    }

    /// Whether `e` presses a control that a button binding holds until release.
    pub fn is_momentary(&self, e: &MidiEvent) -> bool {
        let s = lock(&self.state);
        [e.channel, 0].iter().any(|&channel| {
            s.index
                .get(&(e.kind, channel, e.number))
                .is_some_and(|l| l.iter().any(|&i| is_momentary_binding(&s.map.mappings[i])))
        })
    }

    /// Releases the button bindings of the control `e` pressed, for a device that went away while
    /// it was held. Other modes are left alone, so no fader or toggle moves.
    pub fn release(&self, e: &MidiEvent) {
        let released = MidiEvent {
            value: 0,
            note_on: false,
            ..*e
        };
        // An inverted button rests at its maximum, which must not start or stop anything live.
        self.dispatch(&released, |m| {
            is_momentary_binding(m) && !(m.invert && ParamId::is_edge_id(&m.target))
        });
    }

    /// Last value produced for a target, or 0 when it has never been set.
    pub fn value(&self, target_id: &str) -> f64 {
        lock(&self.state)
            .values
            .get(target_id)
            .copied()
            .unwrap_or(0.0)
    }

    /// The events received lately, oldest first (at most [`MONITOR_CAPACITY`]).
    pub fn recent_events(&self) -> Vec<MonitorEntry> {
        lock(&self.state).monitor.iter().copied().collect()
    }

    /// A copy of the whole live map (bindings, outputs, metadata).
    pub fn snapshot(&self) -> MidiMap {
        lock(&self.state).map.clone()
    }

    /// Replaces the whole live map with `map` without parsing it, keeping the last value of every
    /// target the new map still has. Used by the map editor for undo, redo and reset.
    pub fn replace_map(&self, map: MidiMap) {
        self.install(map);
    }

    /// Snapshot of the bindings; indices refer to this order.
    pub fn bindings(&self) -> Vec<Mapping> {
        lock(&self.state).map.mappings.clone()
    }

    /// Appends a binding. Fails, leaving the map unchanged, for an invalid mapping.
    pub fn add_binding(&self, m: Mapping) -> Result<(), MidiError> {
        m.validate()?;
        {
            let mut s = lock(&self.state);
            s.map.mappings.push(m);
            rebuild_index(&mut s);
        }
        self.bump();
        Ok(())
    }

    pub fn replace_binding(&self, index: usize, m: Mapping) -> Result<(), MidiError> {
        m.validate()?;
        {
            let mut s = lock(&self.state);
            let slot = s
                .map
                .mappings
                .get_mut(index)
                .ok_or_else(|| MidiError::Invalid(format!("no binding at index {index}")))?;
            *slot = m;
            rebuild_index(&mut s);
        }
        self.bump();
        Ok(())
    }

    /// Removes the binding at `index`; false when there is none.
    pub fn remove_binding(&self, index: usize) -> bool {
        let removed = {
            let mut s = lock(&self.state);
            if index >= s.map.mappings.len() {
                false
            } else {
                s.map.mappings.remove(index);
                rebuild_index(&mut s);
                true
            }
        };
        if removed {
            self.bump();
        }
        removed
    }

    /// Removes every binding for `target_id`; returns how many were removed.
    pub fn remove_bindings_for(&self, target_id: &str) -> usize {
        let removed = {
            let mut s = lock(&self.state);
            let before = s.map.mappings.len();
            s.map.mappings.retain(|m| m.target != target_id);
            let removed = before - s.map.mappings.len();
            rebuild_index(&mut s);
            removed
        };
        self.bump();
        removed
    }

    /// Feedback rules, in map order.
    pub fn outputs(&self) -> Vec<OutputRule> {
        lock(&self.state).map.outputs.clone()
    }

    pub fn set_outputs(&self, rules: Vec<OutputRule>) {
        lock(&self.state).map.outputs = rules;
        self.bump();
    }

    /// The next CC, note or pitch bend binds to `request.target` and is not forwarded.
    pub fn arm_learn(&self, request: LearnRequest) {
        self.learn.arm(request);
    }

    pub fn cancel_learn(&self) {
        self.learn.cancel();
    }

    pub fn is_learning(&self) -> bool {
        self.learn.is_armed()
    }

    /// Runs on the MIDI thread, outside the state lock: post to the UI thread before touching UI.
    pub fn set_on_learned<F>(&self, callback: F)
    where
        F: Fn(&Mapping) + Send + Sync + 'static,
    {
        lock(&self.state).on_learned = Some(Arc::new(callback));
    }

    /// Bumped by every load or edit; the feedback unit reloads its rules when it changes.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Replaces the map. The last value of every target the new map still has is kept, so a
    /// relative control does not jump back to its initial value on a reload.
    fn install(&self, new_map: MidiMap) {
        {
            let mut s = lock(&self.state);
            let targets: HashSet<String> =
                new_map.mappings.iter().map(|m| m.target.clone()).collect();
            s.values.retain(|id, _| targets.contains(id));
            s.map = new_map;
            s.halves14.clear();
            rebuild_index(&mut s);
        }
        self.bump();
    }

    /// MIDI thread: a learned control replaces whatever the target or the control was bound to.
    fn capture_learned(&self, e: &MidiEvent) -> bool {
        let mut callback = None;
        let shift = self.is_shifted();
        let captured = self.learn.capture(e, shift, |learned| {
            let mut s = lock(&self.state);
            bind(&mut s, learned.clone());
            callback = s.on_learned.clone();
            drop(s);
            self.bump();
        });
        let Some(learned) = captured else {
            return false;
        };
        if let Some(callback) = callback {
            callback(&learned);
        }
        true
    }
}

fn is_momentary_binding(m: &Mapping) -> bool {
    m.mode == MapMode::Button || m.target == SHIFT_TARGET
}

impl Layers {
    fn hold(&mut self, key: ChannelKey, down: bool) {
        if down {
            self.shift_held.insert(key);
        } else {
            self.shift_held.remove(&key);
        }
    }

    /// The layer this event belongs to. A button releases on the layer it was pressed on.
    fn layer(&mut self, key: ChannelKey, down: bool, button: bool) -> bool {
        let shifted = !self.shift_held.is_empty();
        if !button {
            shifted
        } else if down {
            self.pressed.insert(key, shifted);
            shifted
        } else {
            self.pressed.remove(&key).unwrap_or(shifted)
        }
    }
}

fn rebuild_index(s: &mut State) {
    s.index.clear();
    s.pickups.clear();
    for (i, m) in s.map.mappings.iter().enumerate() {
        s.index
            .entry((m.kind, m.channel, m.number))
            .or_default()
            .push(i);
        if m.mode == MapMode::Absolute14 {
            s.index
                .entry((m.kind, m.channel, m.lsb_number))
                .or_default()
                .push(i);
        }
        s.values.entry(m.target.clone()).or_insert(m.initial);
    }
    // A shift control that is no longer bound can never report its release.
    let (index, mappings) = (&s.index, &s.map.mappings);
    s.layers.shift_held.retain(|&(kind, channel, number)| {
        [channel, 0].iter().any(|&c| {
            index
                .get(&(kind, c, number))
                .is_some_and(|l| l.iter().any(|&i| mappings[i].target == SHIFT_TARGET))
        })
    });
}

fn bind(s: &mut State, learned: Mapping) {
    // Several shift buttons may exist; a shift button takes over its control on both layers.
    let shift_key = learned.target == SHIFT_TARGET;
    s.map.mappings.retain(|m| {
        let same_control = m.kind == learned.kind
            && channels_overlap(m.channel, learned.channel)
            && m.number == learned.number;
        let same_target = m.target == learned.target && !shift_key;
        !(same_target || (same_control && (shift_key || m.shift == learned.shift)))
    });
    s.values.insert(learned.target.clone(), learned.initial);
    s.map.mappings.push(learned);
    rebuild_index(s);
}

/// Applies one mapping to an event. Returns true when a parameter update was produced.
fn apply(
    m: &Mapping,
    incoming: &MidiEvent,
    halves14: &mut HashMap<(i32, i32), i32>,
    pickup: Option<&mut Pickup>,
    outlet: &mut Outlet<'_>,
) -> bool {
    let mut e = *incoming;
    if m.mode == MapMode::Absolute14 {
        combine14(halves14, m, &mut e);
    }
    let input = input_of(m, &e);
    if pickup.is_some_and(|p| !takes_over(p, m, input, outlet.reader)) {
        return false;
    }
    outlet.apply(&m.target, &m.scale(), input)
}

/// Soft takeover applies only to a position on a parameter the engine can report.
fn takes_over(
    pickup: &mut Pickup,
    m: &Mapping,
    input: Input,
    reader: Option<&dyn StateReader>,
) -> bool {
    let current = reader.and_then(|r| r.read_state(&m.target));
    let (Input::Position(_), Some(current)) = (input, current) else {
        return true;
    };
    let Some(wanted) = m.scale().next(input, current) else {
        return true;
    };
    let (low, high) = (m.min.min(m.max), m.min.max(m.max));
    pickup.admits(
        wanted.clamp(low, high),
        current,
        (high - low) * PICKUP_TRAVEL,
    )
}

/// What the event means to a binding in this mode.
fn input_of(m: &Mapping, e: &MidiEvent) -> Input {
    match m.mode {
        MapMode::Absolute | MapMode::Absolute14 => {
            let wide = e.kind == MidiKind::PitchBend || m.mode == MapMode::Absolute14;
            Input::Position(f64::from(e.value) / if wide { 16383.0 } else { 127.0 })
        }
        MapMode::Relative => Input::Turn(f64::from(e.value - 64)),
        MapMode::RelativeTwosComplement => Input::Turn(f64::from(if e.value < 64 {
            e.value
        } else {
            e.value - 128
        })),
        MapMode::Button | MapMode::Toggle => Input::Press(e.is_press()),
    }
}

/// MSB and LSB arrive as separate CCs; keep the halves and report the combined 14-bit value.
fn combine14(halves14: &mut HashMap<(i32, i32), i32>, m: &Mapping, e: &mut MidiEvent) {
    let bits = halves14.entry((e.channel, m.number)).or_insert(0);
    *bits = if e.number == m.number {
        (e.value << 7) | (*bits & 0x7F)
    } else {
        (*bits & !0x7F) | e.value
    };
    e.value = *bits;
}
