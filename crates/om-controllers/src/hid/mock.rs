//! A scripted HID host for tests: plug and unplug devices, queue input reports, read what was
//! written. Clones share the same devices.

use crate::hid::backend::{HidBackend, HidDevice, HidDeviceInfo};
use crate::hid::error::HidError;
use crate::lock;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Plugged {
    info: HidDeviceInfo,
    /// Bumped on every plug, so a handle to an unplugged device stays dead after a replug.
    plug: u64,
    input: VecDeque<Vec<u8>>,
    written: Vec<Vec<u8>>,
    descriptor: Vec<u8>,
}

#[derive(Default)]
struct Bus {
    devices: HashMap<String, Plugged>,
    plugs: u64,
    opens: usize,
}

#[derive(Clone, Default)]
pub struct MockHidBackend {
    bus: Arc<(Mutex<Bus>, Condvar)>,
}

impl MockHidBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn plug(&self, info: HidDeviceInfo) {
        let mut bus = lock(&self.bus.0);
        bus.plugs += 1;
        let plug = bus.plugs;
        let device = Plugged {
            info: info.clone(),
            plug,
            ..Plugged::default()
        };
        bus.devices.insert(info.id, device);
    }

    pub fn unplug(&self, id: &str) {
        lock(&self.bus.0).devices.remove(id);
        self.bus.1.notify_all();
    }

    /// Queues an input report; it is dropped when the device is not plugged in.
    pub fn send_input(&self, id: &str, report: &[u8]) {
        if let Some(device) = lock(&self.bus.0).devices.get_mut(id) {
            device.input.push_back(report.to_vec());
        }
        self.bus.1.notify_all();
    }

    pub fn set_descriptor(&self, id: &str, descriptor: &[u8]) {
        if let Some(device) = lock(&self.bus.0).devices.get_mut(id) {
            device.descriptor = descriptor.to_vec();
        }
    }

    /// Every output report written since the device was plugged in.
    pub fn written(&self, id: &str) -> Vec<Vec<u8>> {
        lock(&self.bus.0)
            .devices
            .get(id)
            .map(|d| d.written.clone())
            .unwrap_or_default()
    }

    /// How many times a device was opened.
    pub fn opens(&self) -> usize {
        lock(&self.bus.0).opens
    }
}

impl HidBackend for MockHidBackend {
    fn devices(&mut self) -> Result<Vec<HidDeviceInfo>, HidError> {
        let mut list: Vec<_> = lock(&self.bus.0)
            .devices
            .values()
            .map(|d| d.info.clone())
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(list)
    }

    fn open(&mut self, id: &str) -> Result<Box<dyn HidDevice>, HidError> {
        let mut bus = lock(&self.bus.0);
        let plug = bus.devices.get(id).map(|d| d.plug).ok_or_else(gone)?;
        bus.opens += 1;
        Ok(Box::new(MockDevice {
            bus: Arc::clone(&self.bus),
            id: id.to_owned(),
            plug,
        }))
    }
}

fn gone() -> HidError {
    HidError::Device("device is not plugged in".to_owned())
}

struct MockDevice {
    bus: Arc<(Mutex<Bus>, Condvar)>,
    id: String,
    plug: u64,
}

impl MockDevice {
    fn plugged<'a>(&self, bus: &'a mut Bus) -> Result<&'a mut Plugged, HidError> {
        bus.devices
            .get_mut(&self.id)
            .filter(|d| d.plug == self.plug)
            .ok_or_else(gone)
    }
}

impl HidDevice for MockDevice {
    fn read(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, HidError> {
        let mut bus = lock(&self.bus.0);
        if self.plugged(&mut bus)?.input.is_empty() && timeout_ms > 0 {
            let wait = Duration::from_millis(timeout_ms as u64);
            bus = self
                .bus
                .1
                .wait_timeout(bus, wait)
                .map_or_else(|poisoned| poisoned.into_inner().0, |(bus, _)| bus);
        }
        let Some(report) = self.plugged(&mut bus)?.input.pop_front() else {
            return Ok(0);
        };
        let len = report.len().min(buf.len());
        buf[..len].copy_from_slice(&report[..len]);
        Ok(len)
    }

    fn write(&mut self, report: &[u8]) -> Result<(), HidError> {
        let mut bus = lock(&self.bus.0);
        self.plugged(&mut bus)?.written.push(report.to_vec());
        Ok(())
    }

    fn report_descriptor(&mut self) -> Result<Vec<u8>, HidError> {
        let mut bus = lock(&self.bus.0);
        Ok(self.plugged(&mut bus)?.descriptor.clone())
    }
}
