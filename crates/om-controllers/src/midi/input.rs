//! Routes live MIDI bytes into a [`MidiMapper`], with optional recording. Opening the inputs goes
//! through a [`MidiBackend`]; the routing itself runs on injected bytes too, so tests need no device.

use crate::lock;
use crate::midi::backend::{MidiBackend, MidiInputConnection, MidiPortInfo};
use crate::midi::echo::EchoGuard;
use crate::midi::error::MidiError;
use crate::midi::event::{MidiEvent, MidiKind};
use crate::midi::mapper::MidiMapper;
use crate::midi::trace::MidiTrace;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

struct Recording {
    started: Instant,
    trace: MidiTrace,
}

struct Shared {
    mapper: Arc<MidiMapper>,
    recording: Mutex<Option<Recording>>,
    echo: Arc<EchoGuard>,
    /// Button controls held down now, per input port id.
    held: Mutex<HashMap<String, Vec<MidiEvent>>>,
}

impl Shared {
    /// One message from the input `port` (None when it is not from a device). An echo of
    /// feedback sent to that port is dropped before recording or routing.
    fn handle(&self, port: Option<&MidiPortInfo>, bytes: &[u8]) -> usize {
        if let Some(port) = port {
            if self.echo.is_echo(&port.id, bytes, Instant::now()) {
                return 0;
            }
        }
        self.record(port, bytes);
        let Some(event) = MidiEvent::from_bytes(bytes) else {
            return 0;
        };
        if let Some(port) = port {
            self.track_held(&port.id, &event);
        }
        self.mapper.handle_event(&event)
    }

    fn track_held(&self, port: &str, e: &MidiEvent) {
        let pressed = match e.kind {
            MidiKind::Note => e.note_on,
            _ => e.value > 0,
        };
        let same = |h: &MidiEvent| (h.kind, h.channel, h.number) == (e.kind, e.channel, e.number);
        let mut held = lock(&self.held);
        if pressed && self.mapper.is_momentary(e) {
            let list = held.entry(port.to_owned()).or_default();
            if !list.iter().any(same) {
                list.push(*e);
            }
        } else if !pressed {
            if let Some(list) = held.get_mut(port) {
                list.retain(|h| !same(h));
            }
        }
    }

    /// Sends the release of everything `port` still holds; call once its input is closed.
    fn release_held(&self, port: &str) {
        let held = lock(&self.held).remove(port).unwrap_or_default();
        for event in held {
            self.mapper.release(&event);
        }
    }

    fn record(&self, port: Option<&MidiPortInfo>, bytes: &[u8]) {
        if let Some(rec) = lock(&self.recording).as_mut() {
            // A trace names one device: the first one heard.
            if let (true, Some(port)) = (rec.trace.device.is_empty(), port) {
                rec.trace.device = display_name(port).to_owned();
            }
            // Debug use only: allocates.
            rec.trace
                .add(rec.started.elapsed().as_secs_f64(), bytes.to_vec());
        }
    }
}

/// The id stands in when the host gives a port no name.
fn display_name(port: &MidiPortInfo) -> &str {
    if port.name.is_empty() {
        &port.id
    } else {
        &port.name
    }
}

/// The inputs the user selected: every input, or the listed ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Selection {
    all: bool,
    ids: Vec<String>,
}

impl Selection {
    fn selects(&self, port: &MidiPortInfo) -> bool {
        self.all || self.ids.contains(&port.id)
    }
}

#[derive(Default)]
struct Open {
    selection: Selection,
    /// The port each connection was opened on.
    connections: Vec<(MidiPortInfo, Box<dyn MidiInputConnection>)>,
    /// A selected input did not open, so the next refresh tries again.
    retry: bool,
}

/// What [`MidiInputRouter::enable`] did: how many inputs opened, and why the others did not.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EnableReport {
    pub opened: usize,
    pub failed: Vec<String>,
}

/// Routes live MIDI bytes into a [`MidiMapper`] and records them while recording. Selection and
/// hot-plug run on the control thread; the input callbacks run on the backend's threads.
pub struct MidiInputRouter {
    shared: Arc<Shared>,
    open: Mutex<Open>,
}

impl MidiInputRouter {
    pub fn new(mapper: Arc<MidiMapper>) -> Self {
        Self::with_echo(mapper, Arc::new(EchoGuard::new()))
    }

    /// A router that drops echoes of the feedback recorded in `echo` (shared with the output router).
    pub fn with_echo(mapper: Arc<MidiMapper>, echo: Arc<EchoGuard>) -> Self {
        Self {
            shared: Arc::new(Shared {
                mapper,
                recording: Mutex::new(None),
                echo,
                held: Mutex::new(HashMap::new()),
            }),
            open: Mutex::new(Open::default()),
        }
    }

    /// While recording, incoming messages are also stored in a trace.
    pub fn start_recording(&self) {
        *lock(&self.shared.recording) = Some(Recording {
            started: Instant::now(),
            trace: MidiTrace::default(),
        });
    }

    /// Stops recording and returns the trace, if one was running.
    pub fn stop_recording(&self) -> Option<MidiTrace> {
        lock(&self.shared.recording).take().map(|r| r.trace)
    }

    /// The input callback body: records (when recording) and routes one raw message through the
    /// mapper. Returns the number of parameter updates produced.
    pub fn handle_incoming(&self, bytes: &[u8]) -> usize {
        self.shared.handle(None, bytes)
    }

    /// Replaces the selection: closes every open input, then opens the selected ones
    /// (every input when `all`). A port that cannot open is reported and skipped.
    pub fn enable(
        &self,
        backend: &mut dyn MidiBackend,
        all: bool,
        ids: &[String],
    ) -> Result<EnableReport, MidiError> {
        let mut open = lock(&self.open);
        self.close_where(&mut open, |_| true);
        open.selection = Selection {
            all,
            ids: ids.to_vec(),
        };
        let inputs = backend.inputs()?;
        let selection = open.selection.clone();
        let mut report = EnableReport::default();
        for port in inputs.iter().filter(|p| selection.selects(p)) {
            match self.open_one(backend, port) {
                Ok(connection) => {
                    open.connections.push((port.clone(), connection));
                    report.opened += 1;
                }
                Err(error) => report.failed.push(format!("{}: {error}", port.name)),
            }
        }
        open.retry = !report.failed.is_empty();
        Ok(report)
    }

    /// Closes every input. The selection is kept, so [`MidiInputRouter::refresh`] stays quiet.
    pub fn disable_all(&self) {
        let mut open = lock(&self.open);
        self.close_where(&mut open, |_| true);
        open.retry = false;
    }

    /// Closes the inputs `gone` picks, then releases what each still held.
    fn close_where(&self, open: &mut Open, gone: impl Fn(&MidiPortInfo) -> bool) {
        let (closed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut open.connections)
            .into_iter()
            .partition(|(port, _)| gone(port));
        open.connections = kept;
        for (port, connection) in closed {
            // Dropped first, so no late press can arrive after the release.
            drop(connection);
            self.shared.release_held(&port.id);
        }
    }

    /// Ids of the inputs that are open now.
    pub fn open_ids(&self) -> Vec<String> {
        lock(&self.open)
            .connections
            .iter()
            .map(|(port, _)| port.id.clone())
            .collect()
    }

    /// Hot-plug: when the backend's port list changed, closes inputs whose device is gone or was
    /// replugged and opens selected inputs that appeared. An input that did not open is tried
    /// again on every call. Returns true when anything changed.
    pub fn refresh(&self, backend: &mut dyn MidiBackend) -> Result<bool, MidiError> {
        let listed_anew = backend.refresh()?;
        let mut open = lock(&self.open);
        if !listed_anew && !open.retry {
            return Ok(false);
        }
        let inputs = backend.inputs()?;
        let before = open.connections.len();
        self.close_where(&mut open, |port| !inputs.contains(port));
        let closed = open.connections.len() != before;
        let opened = self.open_missing(backend, &mut open, &inputs);
        Ok(closed || opened)
    }

    /// Opens every selected input that is not open. True when one opened.
    fn open_missing(
        &self,
        backend: &mut dyn MidiBackend,
        open: &mut Open,
        inputs: &[MidiPortInfo],
    ) -> bool {
        let selection = open.selection.clone();
        let (mut opened, mut failed) = (false, false);
        for port in inputs.iter().filter(|p| selection.selects(p)) {
            if open.connections.iter().any(|(p, _)| p.id == port.id) {
                continue;
            }
            match self.open_one(backend, port) {
                Ok(connection) => {
                    open.connections.push((port.clone(), connection));
                    opened = true;
                }
                Err(_) => failed = true,
            }
        }
        open.retry = failed;
        opened
    }

    fn open_one(
        &self,
        backend: &mut dyn MidiBackend,
        port: &MidiPortInfo,
    ) -> Result<Box<dyn MidiInputConnection>, MidiError> {
        let shared = Arc::clone(&self.shared);
        let source = port.clone();
        backend.open_input(
            &port.id,
            Box::new(move |bytes: &[u8]| {
                shared.handle(Some(&source), bytes);
            }),
        )
    }
}
