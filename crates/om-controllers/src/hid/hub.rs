//! Hot-plug and device threads. [`HidHub::refresh`] reconciles the opened devices with what is
//! plugged in; each opened device gets one thread that owns the handle, so input reads and LED
//! writes never share it and nothing blocks the caller.

use crate::hid::backend::{HidBackend, HidDevice, HidDeviceInfo};
use crate::hid::error::HidError;
use crate::hid::map::DeviceMatch;
use crate::hid::map::MAX_REPORT;
use crate::hid::mapper::HidMapper;
use crate::hid::output::HidFeedback;
use om_core::StateReader;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long one read waits; bounds how late an LED update or a stop can be.
const READ_TIMEOUT_MS: i32 = 4;
/// LED evaluation period, about 30 Hz.
const LIGHT_PERIOD: Duration = Duration::from_millis(33);

/// What one refresh changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HidStatus {
    pub opened: Vec<String>,
    pub closed: Vec<String>,
    /// `id: reason` for devices that would not open.
    pub failed: Vec<String>,
}

struct Session {
    id: String,
    /// The product name and id, for people.
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct HidHub {
    backend: Box<dyn HidBackend>,
    /// Each map's device match beside its mapper; the match never changes.
    mappers: Vec<(DeviceMatch, Arc<HidMapper>)>,
    state: Arc<dyn StateReader>,
    sessions: Vec<Session>,
}

impl HidHub {
    pub fn new(
        backend: Box<dyn HidBackend>,
        mappers: Vec<Arc<HidMapper>>,
        state: Arc<dyn StateReader>,
    ) -> Self {
        Self {
            backend,
            mappers: mappers
                .into_iter()
                .map(|m| (m.snapshot().device, m))
                .collect(),
            state,
            sessions: Vec::new(),
        }
    }

    pub fn open_ids(&self) -> Vec<&str> {
        self.sessions.iter().map(|s| s.id.as_str()).collect()
    }

    /// The open devices as people would name them.
    pub fn open_names(&self) -> Vec<String> {
        self.sessions.iter().map(|s| s.name.clone()).collect()
    }

    /// Opens newly plugged devices a map names and drops gone or failed ones. Call about once a
    /// second.
    pub fn refresh(&mut self) -> Result<HidStatus, HidError> {
        let present = self.backend.devices()?;
        let mut status = HidStatus::default();
        self.sessions.retain(|session| {
            let keep = !session.finished() && present.iter().any(|d| d.id == session.id);
            if !keep {
                status.closed.push(session.id.clone());
            }
            keep
        });
        for info in &present {
            if self.sessions.iter().any(|s| s.id == info.id) {
                continue;
            }
            let Some(mapper) = self.mapper_for(info) else {
                continue;
            };
            match self.start(info, mapper) {
                Ok(session) => {
                    self.sessions.push(session);
                    status.opened.push(info.id.clone());
                }
                Err(error) => status.failed.push(format!("{}: {error}", name_of(info))),
            }
        }
        Ok(status)
    }

    fn mapper_for(&self, info: &HidDeviceInfo) -> Option<Arc<HidMapper>> {
        self.mappers
            .iter()
            .find(|(device, _)| device.matches(info))
            .map(|(_, mapper)| Arc::clone(mapper))
    }

    fn start(&mut self, info: &HidDeviceInfo, mapper: Arc<HidMapper>) -> Result<Session, HidError> {
        let device = self.backend.open(&info.id)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, state) = (Arc::clone(&stop), Arc::clone(&self.state));
        let thread = std::thread::Builder::new()
            .name("openmixer-hid".to_owned())
            .spawn(move || run(device, &mapper, state.as_ref(), &flag))?;
        Ok(Session {
            id: info.id.clone(),
            name: name_of(info),
            stop,
            thread: Some(thread),
        })
    }
}

fn name_of(info: &HidDeviceInfo) -> String {
    if info.product.is_empty() {
        info.id.clone()
    } else {
        format!("{} ({})", info.product, info.id)
    }
}

/// One device's loop. It ends on `stop` or the first read error (the device went away).
fn run(
    mut device: Box<dyn HidDevice>,
    mapper: &HidMapper,
    state: &dyn StateReader,
    stop: &AtomicBool,
) {
    let mut decoder = mapper.decoder();
    let mut feedback = HidFeedback::new(&mapper.snapshot());
    let start = Instant::now();
    let mut lit: Option<Instant> = None;
    let mut buf = [0u8; MAX_REPORT];
    while !stop.load(Ordering::Acquire) {
        match device.read(&mut buf, READ_TIMEOUT_MS) {
            Ok(0) => {}
            Ok(len) => {
                mapper.handle_report(&mut decoder, &buf[..len.min(MAX_REPORT)]);
            }
            Err(error) => {
                tracing::warn!("HID read: {error}");
                break;
            }
        }
        if lit.is_none_or(|at| at.elapsed() >= LIGHT_PERIOD) {
            lit = Some(Instant::now());
            let now_ms = start.elapsed().as_secs_f64() * 1000.0;
            feedback.update(state, now_ms, |report| {
                // A failed LED write is not a reason to drop the inputs.
                if let Err(error) = device.write(report) {
                    tracing::debug!("HID write: {error}");
                }
            });
        }
    }
    mapper.release_held(&decoder);
}
