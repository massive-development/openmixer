//! The HID side of the app: the report maps in the user's `hid-maps` folder, and a thread that
//! runs the hot-plug check. With no map, no HID device is listed or opened at all.
//!
//! Device input arrives on the hub's per-device threads and goes to the parameter router, like
//! MIDI input.

use om_controllers::hid::{HidBackend, HidError, HidHub, HidMap, HidMapper};
use om_core::{ParameterTarget, StateReader};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// How often the device list is checked for hot-plug.
const HOTPLUG_PERIOD: Duration = Duration::from_secs(1);
/// The folder beside the preferences file that holds the user's report maps.
pub const MAP_DIR: &str = "hid-maps";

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
    ) -> io::Result<Self> {
        let mut mappers = Vec::new();
        for map in maps {
            let name = map.name.clone();
            match HidMapper::new(map) {
                Ok(mapper) => {
                    mapper.set_target(Arc::clone(&target));
                    mapper.set_state_reader(Arc::clone(&state));
                    mappers.push(Arc::new(mapper));
                }
                Err(error) => eprintln!("openmixer: HID map {name}: {error}"),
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
                        }
                        Err(error) => eprintln!("openmixer: HID hot-plug: {error}"),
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
