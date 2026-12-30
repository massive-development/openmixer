//! Device layer: what the MIDI routers need from the host's MIDI system. Enumerate inputs and
//! outputs, open an input with a byte callback, open an output, and report hot-plug changes.
//!
//! The concrete backends are [`crate::MidirBackend`] (all platforms, on `midir`: the ALSA
//! sequencer, CoreMIDI or WinMM) and [`crate::MockBackend`] (tests); see `openmixer-workbench/docs/spikes/DECISIONS.md`.

use crate::midi::error::MidiError;
use std::collections::HashSet;

/// One MIDI port as the host names it. `id` is stable across restarts (it is what a preference
/// stores); `name` is what the user sees. `address` names this connection of the device, so a
/// replug between two polls shows as a change; empty where the host gives none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiPortInfo {
    pub id: String,
    pub name: String,
    pub address: String,
}

/// Receives the raw bytes of each complete message from an input, on the backend's thread.
/// Must not block: it runs on the device's thread.
pub type MidiCallback = Box<dyn FnMut(&[u8]) + Send>;

/// An open input. Dropping it stops the callback.
pub trait MidiInputConnection: Send {}

/// An open output. Sends are control-thread work and may block briefly.
pub trait MidiOutputPort: Send {
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiError>;
}

pub trait MidiBackend: Send {
    /// Short name for diagnostics, such as "midir" or "mock".
    fn name(&self) -> &'static str;

    /// Input ports the host can see now.
    fn inputs(&mut self) -> Result<Vec<MidiPortInfo>, MidiError>;

    /// Output ports the host can see now.
    fn outputs(&mut self) -> Result<Vec<MidiPortInfo>, MidiError>;

    /// Opens the input port `id` and calls `callback` for each message.
    fn open_input(
        &mut self,
        id: &str,
        callback: MidiCallback,
    ) -> Result<Box<dyn MidiInputConnection>, MidiError>;

    /// Opens the output port `id`.
    fn open_output(&mut self, id: &str) -> Result<Box<dyn MidiOutputPort>, MidiError>;

    /// Re-reads the port lists. True when the set of inputs or outputs changed since the last
    /// refresh (the first refresh reports true). Hot-plug handling polls this.
    fn refresh(&mut self) -> Result<bool, MidiError>;
}

/// Gives a second port with the same id an ordinal (`Pad`, `Pad #2`), in listing order, so each of
/// two identical controllers opens once. The first keeps the plain id that preferences store.
pub fn number_duplicates(ports: &mut [MidiPortInfo]) {
    let mut taken: HashSet<String> = HashSet::new();
    for port in ports {
        let mut ordinal = 1;
        let mut id = port.id.clone();
        while !taken.insert(id.clone()) {
            ordinal += 1;
            id = format!("{} #{ordinal}", port.id);
        }
        if ordinal > 1 {
            port.name.clone_from(&id);
            port.id = id;
        }
    }
}

/// The last port lists a backend reported, for [`MidiBackend::refresh`] to compare against.
#[derive(Debug, Default)]
pub struct PortSnapshot {
    last: Option<(Vec<MidiPortInfo>, Vec<MidiPortInfo>)>,
}

impl PortSnapshot {
    /// Records the lists and returns whether they differ from the previous ones.
    pub fn update(&mut self, inputs: Vec<MidiPortInfo>, outputs: Vec<MidiPortInfo>) -> bool {
        let changed = self.last.as_ref() != Some(&(inputs.clone(), outputs.clone()));
        self.last = Some((inputs, outputs));
        changed
    }
}

/// The backend for this platform: midir. It fails when the host's MIDI system is not present (on
/// Linux, no `/dev/snd/seq`), and the app then runs without MIDI.
pub fn system_backend() -> Result<Box<dyn MidiBackend>, MidiError> {
    Ok(Box::new(crate::midi::midir_backend::MidirBackend::open()?))
}
