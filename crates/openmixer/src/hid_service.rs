//! The HID side of the app: the report maps in the user's `hid-maps` folder, and a thread that
//! runs the hot-plug check. With no map, no HID device is listed or opened at all.
//!
//! Device input arrives on the hub's per-device threads and goes to the parameter router, like
//! MIDI input.

use om_controllers::hid::{HidBackend, HidError, HidHub, HidMap, HidMapper};
use om_core::sync::LockExt;
use om_core::{ParameterTarget, StateReader};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the device list is checked for hot-plug.
const HOTPLUG_PERIOD: Duration = Duration::from_secs(1);
/// The folder beside the preferences file that holds the user's report maps.
pub const MAP_DIR: &str = "hid-maps";

/// What the MIDI page shows about HID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HidReport {
    /// The report maps that loaded, by name.
    pub maps: Vec<String>,
    /// The devices in use now.
    pub devices: Vec<String>,
    /// Map and start-up problems: these last until the app restarts.
    pub errors: Vec<String>,
    /// Devices a map names that would not open; retried every second.
    pub refused: Vec<String>,
}

impl HidReport {
    /// What to do about a device that would not open, where the system has a usual cause.
    pub fn hint(&self) -> Option<&'static str> {
        (cfg!(target_os = "linux") && !self.refused.is_empty()).then_some(
            "Give your user access to the device with a udev rule, then plug it in again. \
             The rule is in docs/features/hid-controllers.md.",
        )
    }
}

/// The report as the page reads it, written by the hot-plug thread.
pub type SharedHidReport = Arc<Mutex<HidReport>>;

/// Every `*.json` in `dir`, by file name. A missing folder is no maps; a bad file is reported in
/// the second list and the rest still load.
pub fn load_maps(dir: &Path) -> (Vec<HidMap>, Vec<String>) {
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut maps = Vec::new();
    let mut errors = Vec::new();
    for file in files {
        match fs::read_to_string(&file)
            .map_err(HidError::from)
            .and_then(|text| HidMap::parse(&text))
        {
            Ok(map) => maps.push(map),
            Err(error) => errors.push(format!("{}: {error}", file.display())),
        }
    }
    (maps, errors)
}

/// Runs the hot-plug thread; dropping it closes the devices.
pub struct HidService {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl HidService {
    pub fn start(
        backend: Box<dyn HidBackend>,
        maps: Vec<HidMap>,
        state: Arc<dyn StateReader>,
        target: Arc<dyn ParameterTarget>,
        report: SharedHidReport,
    ) -> io::Result<Self> {
        let mut mappers = Vec::new();
        for map in maps {
            let name = map.name.clone();
            match HidMapper::new(map) {
                Ok(mapper) => {
                    mapper.set_target(Arc::clone(&target));
                    mapper.set_state_reader(Arc::clone(&state));
                    report.lock_unpoisoned().maps.push(name);
                    mappers.push(Arc::new(mapper));
                }
                Err(error) => {
                    eprintln!("openmixer: HID map {name}: {error}");
                    let line = format!("HID map {name}: {error}");
                    report.lock_unpoisoned().errors.push(line);
                }
            }
        }
        let mut hub = HidHub::new(backend, mappers, state);
        let (stop, stopped) = channel::<()>();
        let thread = std::thread::Builder::new()
            .name("openmixer-hid-hotplug".to_owned())
            .spawn(move || {
                // Only changes are reported, so a device that will not open is not repeated.
                let mut failed = Vec::new();
                loop {
                    match hub.refresh() {
                        Ok(status) => {
                            for failure in status.failed.iter().filter(|f| !failed.contains(*f)) {
                                eprintln!("openmixer: HID device {failure}");
                            }
                            failed = status.failed;
                            let devices = hub.open_names();
                            let mut report = report.lock_unpoisoned();
                            report.devices = devices;
                            report.refused.clone_from(&failed);
                        }
                        Err(error) => {
                            eprintln!("openmixer: HID hot-plug: {error}");
                            report.lock_unpoisoned().refused = vec![error.to_string()];
                        }
                    }
                    if stopped.recv_timeout(HOTPLUG_PERIOD) != Err(RecvTimeoutError::Timeout) {
                        return;
                    }
                }
            })?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for HidService {
    fn drop(&mut self) {
        // Closing the channel wakes the thread.
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
