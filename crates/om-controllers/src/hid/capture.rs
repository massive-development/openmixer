//! The capture log (ADR 0006): a plain text record of one device's descriptor and input reports,
//! with the author's marks saying which control they operated.
//!
//! ```text
//! # openmixer hid capture v1
//! device 1234:0001 interface 3 usagepage 000c name Example pad
//! descriptor 05 0c 09 01
//! mark play on deck A
//! report 120 01 00 00
//! report 151 01 01 00  # changed bytes: 1
//! ```
//!
//! `report` carries milliseconds since the capture started and the bytes as read; `#` starts a
//! comment. A map author reads the changed bytes after each mark, and a finished map replays the
//! same log through [`crate::hid::HidMapper`].

use crate::hid::backend::{HidDevice, HidDeviceInfo};
use crate::hid::error::HidError;
use crate::hid::map::MAX_REPORT;
use crate::parse_hex;
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Instant;

const HEADER: &str = "# openmixer hid capture v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureEntry {
    Report { ms: u64, bytes: Vec<u8> },
    Mark(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureLog {
    /// The text after `device`.
    pub device: String,
    pub descriptor: Vec<u8>,
    pub entries: Vec<CaptureEntry>,
}

fn hex(bytes: &[u8]) -> String {
    let parts: Vec<_> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    parts.join(" ")
}

impl CaptureLog {
    pub fn parse(text: &str) -> Result<Self, HidError> {
        let mut lines = text.lines().enumerate();
        if lines.next().map(|(_, l)| l.trim()) != Some(HEADER) {
            return Err(HidError::Invalid("not an openmixer HID capture".to_owned()));
        }
        let mut log = Self::default();
        for (i, line) in lines {
            let line = line.trim();
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            let bad = || HidError::Invalid(format!("line {}: cannot read", i + 1));
            match word {
                "" | "#" => {}
                "device" => log.device = rest.to_owned(),
                "descriptor" => log.descriptor = parse_hex(strip_comment(rest)).ok_or_else(bad)?,
                "mark" => log.entries.push(CaptureEntry::Mark(rest.to_owned())),
                "report" => {
                    let (ms, bytes) = strip_comment(rest).split_once(' ').ok_or_else(bad)?;
                    log.entries.push(CaptureEntry::Report {
                        ms: ms.parse().map_err(|_| bad())?,
                        bytes: parse_hex(bytes).ok_or_else(bad)?,
                    });
                }
                _ => return Err(bad()),
            }
        }
        Ok(log)
    }
}

fn strip_comment(text: &str) -> &str {
    text.split_once('#').map_or(text, |(data, _)| data).trim()
}

/// True when the descriptor has a Report ID item (HID 1.11 6.2.2), so reports start with an id.
fn has_report_ids(mut descriptor: &[u8]) -> bool {
    while let Some((&prefix, rest)) = descriptor.split_first() {
        if prefix & 0xFC == 0x84 {
            return true;
        }
        let size = match prefix {
            // Long item: data size, tag, data.
            0xFE => 2 + usize::from(rest.first().copied().unwrap_or(0)),
            _ => [0, 1, 2, 4][usize::from(prefix & 3)],
        };
        descriptor = rest.get(size..).unwrap_or_default();
    }
    false
}

/// Writes a log line by line, flushing each, so stopping the capture with Ctrl-C loses nothing.
pub struct CaptureWriter<W: Write> {
    out: W,
    /// Whether the first byte of a report is its id.
    numbered: bool,
    /// Per report id (first byte): the previous report, to name the changed bytes.
    last: HashMap<u8, Vec<u8>>,
}

impl<W: Write> CaptureWriter<W> {
    pub fn new(mut out: W, info: &HidDeviceInfo, descriptor: &[u8]) -> Result<Self, HidError> {
        writeln!(out, "{HEADER}")?;
        let name = info.product.replace(['\n', '\r'], " ");
        writeln!(
            out,
            "device {:04x}:{:04x} interface {} usagepage {:04x} name {name}",
            info.vendor_id, info.product_id, info.interface, info.usage_page
        )?;
        if !descriptor.is_empty() {
            writeln!(out, "descriptor {}", hex(descriptor))?;
        }
        out.flush()?;
        Ok(Self {
            out,
            numbered: has_report_ids(descriptor),
            last: HashMap::new(),
        })
    }

    pub fn mark(&mut self, text: &str) -> Result<(), HidError> {
        writeln!(self.out, "mark {}", text.trim())?;
        Ok(self.out.flush()?)
    }

    pub fn report(&mut self, ms: u64, bytes: &[u8]) -> Result<(), HidError> {
        let first = bytes.first().copied().unwrap_or(0);
        let id = if self.numbered { first } else { 0 };
        let changed: Vec<_> = self.last.get(&id).map_or_else(Vec::new, |before| {
            (0..bytes.len())
                .filter(|&i| before.get(i) != bytes.get(i))
                .map(|i| i.to_string())
                .collect()
        });
        write!(self.out, "report {ms} {}", hex(bytes))?;
        if !changed.is_empty() {
            write!(self.out, "  # changed bytes: {}", changed.join(" "))?;
        }
        writeln!(self.out)?;
        self.last.insert(id, bytes.to_vec());
        Ok(self.out.flush()?)
    }
}

/// Logs `device` until `stop` is set or the device goes away (an error). `marks` delivers the
/// author's notes. Returns the number of reports written.
pub fn run_capture<W: Write>(
    device: &mut dyn HidDevice,
    writer: &mut CaptureWriter<W>,
    marks: &Receiver<String>,
    stop: &AtomicBool,
) -> Result<usize, HidError> {
    let start = Instant::now();
    let mut buf = [0u8; MAX_REPORT];
    let mut count = 0;
    while !stop.load(Ordering::Acquire) {
        for mark in marks.try_iter() {
            writer.mark(&mark)?;
        }
        let len = device.read(&mut buf, 20)?.min(MAX_REPORT);
        if len > 0 {
            writer.report(start.elapsed().as_millis() as u64, &buf[..len])?;
            count += 1;
        }
    }
    for mark in marks.try_iter() {
        writer.mark(&mark)?;
    }
    Ok(count)
}
