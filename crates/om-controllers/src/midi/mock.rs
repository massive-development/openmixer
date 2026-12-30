//! In-memory [`MidiBackend`] for tests and headless runs: a fixed device list, injected input bytes
//! and recorded output bytes. It never touches the host's MIDI system.

use crate::midi::backend::{
    number_duplicates, MidiBackend, MidiCallback, MidiInputConnection, MidiOutputPort,
    MidiPortInfo, PortSnapshot,
};
use crate::midi::error::MidiError;
use om_core::sync::LockExt;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Devices {
    inputs: Vec<MidiPortInfo>,
    outputs: Vec<MidiPortInfo>,
    callbacks: HashMap<String, Arc<Mutex<MidiCallback>>>,
    sent: HashMap<String, Vec<Vec<u8>>>,
    /// Inputs that refuse to open, as a device still appearing does.
    busy: HashSet<String>,
    addresses: u32,
}

/// Clones share one device set, so a test keeps a handle after giving a copy to a router.
#[derive(Clone, Default)]
pub struct MockBackend {
    devices: Arc<Mutex<Devices>>,
    snapshot: Arc<Mutex<PortSnapshot>>,
}

/// The ports as a host lists them: duplicates carry an ordinal.
fn numbered(ports: &[MidiPortInfo]) -> Vec<MidiPortInfo> {
    let mut ports = ports.to_vec();
    number_duplicates(&mut ports);
    ports
}

impl Devices {
    /// A port named `id` at an address of its own, as a host gives each connection.
    fn port(&mut self, id: &str) -> MidiPortInfo {
        self.addresses += 1;
        MidiPortInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            address: self.addresses.to_string(),
        }
    }
}

impl MockBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an input and an output with the same name, as a controller usually shows up.
    pub fn add_device(&self, name: &str) {
        let mut d = self.lock();
        let port = d.port(name);
        d.inputs.push(port.clone());
        d.outputs.push(port);
    }

    pub fn add_input(&self, name: &str) {
        let mut d = self.lock();
        let port = d.port(name);
        d.inputs.push(port);
    }

    pub fn add_output(&self, name: &str) {
        let mut d = self.lock();
        let port = d.port(name);
        d.outputs.push(port);
    }

    /// Removes the ports listed as `name`, as an unplug does. An open input stops receiving.
    pub fn remove_device(&self, name: &str) {
        let mut d = self.lock();
        let Devices {
            inputs,
            outputs,
            callbacks,
            ..
        } = &mut *d;
        for list in [inputs, outputs] {
            let mut keep = numbered(list).into_iter().map(|p| p.id != name);
            list.retain(|_| keep.next().unwrap_or(true));
        }
        callbacks.remove(name);
    }

    /// The device drops and returns: its ports keep their names at a new address, and an open
    /// input stops receiving.
    pub fn replug(&self, name: &str) {
        let mut d = self.lock();
        d.addresses += 1;
        let address = d.addresses.to_string();
        let Devices {
            inputs, outputs, ..
        } = &mut *d;
        for port in inputs.iter_mut().chain(outputs).filter(|p| p.id == name) {
            port.address.clone_from(&address);
        }
        d.callbacks.remove(name);
    }

    /// While `busy`, opening the input `name` fails.
    pub fn set_busy(&self, name: &str, busy: bool) {
        let mut d = self.lock();
        if busy {
            d.busy.insert(name.to_owned());
        } else {
            d.busy.remove(name);
        }
    }

    /// Delivers `bytes` to the open input `id`, as the device would. False when it is not open.
    pub fn inject(&self, id: &str, bytes: &[u8]) -> bool {
        let callback = self.lock().callbacks.get(id).cloned();
        match callback {
            Some(cb) => {
                (cb.lock_unpoisoned())(bytes);
                true
            }
            None => false,
        }
    }

    /// Every message sent to the output `id`, in order.
    pub fn sent(&self, id: &str) -> Vec<Vec<u8>> {
        self.lock().sent.get(id).cloned().unwrap_or_default()
    }

    /// Whether an input is currently open.
    pub fn is_open(&self, id: &str) -> bool {
        self.lock().callbacks.contains_key(id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Devices> {
        self.devices.lock_unpoisoned()
    }
}

struct MockInput {
    id: String,
    devices: Arc<Mutex<Devices>>,
}

impl MidiInputConnection for MockInput {}

impl Drop for MockInput {
    fn drop(&mut self) {
        let mut d = self.devices.lock_unpoisoned();
        d.callbacks.remove(&self.id);
    }
}

struct MockOutput {
    id: String,
    devices: Arc<Mutex<Devices>>,
}

impl MidiOutputPort for MockOutput {
    fn send(&mut self, bytes: &[u8]) -> Result<(), MidiError> {
        let mut d = self.devices.lock_unpoisoned();
        d.sent
            .entry(self.id.clone())
            .or_default()
            .push(bytes.to_vec());
        Ok(())
    }
}

impl MidiBackend for MockBackend {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn inputs(&mut self) -> Result<Vec<MidiPortInfo>, MidiError> {
        Ok(numbered(&self.lock().inputs))
    }

    fn outputs(&mut self) -> Result<Vec<MidiPortInfo>, MidiError> {
        Ok(numbered(&self.lock().outputs))
    }

    fn open_input(
        &mut self,
        id: &str,
        callback: MidiCallback,
    ) -> Result<Box<dyn MidiInputConnection>, MidiError> {
        let mut d = self.lock();
        if !numbered(&d.inputs).iter().any(|p| p.id == id) {
            return Err(MidiError::Device(format!("no input named {id}")));
        }
        if d.busy.contains(id) {
            return Err(MidiError::Device(format!("input {id} is busy")));
        }
        if d.callbacks.contains_key(id) {
            return Err(MidiError::Device(format!("input {id} is already open")));
        }
        d.callbacks
            .insert(id.to_owned(), Arc::new(Mutex::new(callback)));
        Ok(Box::new(MockInput {
            id: id.to_owned(),
            devices: Arc::clone(&self.devices),
        }))
    }

    fn open_output(&mut self, id: &str) -> Result<Box<dyn MidiOutputPort>, MidiError> {
        if !numbered(&self.lock().outputs).iter().any(|p| p.id == id) {
            return Err(MidiError::Device(format!("no output named {id}")));
        }
        Ok(Box::new(MockOutput {
            id: id.to_owned(),
            devices: Arc::clone(&self.devices),
        }))
    }

    fn refresh(&mut self) -> Result<bool, MidiError> {
        let (inputs, outputs) = {
            let d = self.lock();
            (numbered(&d.inputs), numbered(&d.outputs))
        };
        let mut snapshot = self.snapshot.lock_unpoisoned();
        Ok(snapshot.update(inputs, outputs))
    }
}
