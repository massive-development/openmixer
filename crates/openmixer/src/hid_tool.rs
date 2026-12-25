//! `--hid-list` and `--hid-capture`: what a map author needs to write a report map from their own
//! hardware (ADR 0006). Neither opens audio, the library or the preferences.

use om_controllers::hid::{
    run_capture, CaptureWriter, HidBackend, HidDeviceInfo, HidError, SystemBackend,
};
use std::fs::File;
use std::io::{self, BufRead, Write};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;

const USAGE: &str = "use --hid-capture=VID:PID[:INTERFACE] with hex ids, as --hid-list prints them";

/// The capture flags, or `None` when the arguments ask for neither.
#[derive(Debug, PartialEq, Eq)]
pub enum HidCommand {
    List,
    Capture {
        vendor_id: u16,
        product_id: u16,
        interface: Option<i32>,
        /// `None`: standard output.
        out: Option<String>,
    },
}

pub fn command(args: &[String]) -> Result<Option<HidCommand>, String> {
    if args.iter().any(|a| a == "--hid-list") {
        return Ok(Some(HidCommand::List));
    }
    let value = |flag: &str| args.iter().find_map(|a| a.strip_prefix(flag));
    let Some(spec) = value("--hid-capture=") else {
        return Ok(None);
    };
    let mut parts = spec.split(':');
    let mut id = || {
        parts
            .next()
            .and_then(|p| u16::from_str_radix(p, 16).ok())
            .ok_or(USAGE)
    };
    let (vendor_id, product_id) = (id()?, id()?);
    let interface = parts
        .next()
        .map(|p| p.parse().map_err(|_| USAGE))
        .transpose()?;
    Ok(Some(HidCommand::Capture {
        vendor_id,
        product_id,
        interface,
        out: value("--hid-capture-out=").map(str::to_owned),
    }))
}

/// One line per interface.
pub fn list(backend: &mut dyn HidBackend, out: &mut dyn Write) -> Result<(), HidError> {
    for d in backend.devices()? {
        writeln!(
            out,
            "{:04x}:{:04x}:{}  usagepage {:04x}  {}",
            d.vendor_id, d.product_id, d.interface, d.usage_page, d.product
        )?;
    }
    Ok(())
}

/// The first interface matching the ids.
pub fn pick(
    backend: &mut dyn HidBackend,
    vendor_id: u16,
    product_id: u16,
    interface: Option<i32>,
) -> Result<HidDeviceInfo, HidError> {
    backend
        .devices()?
        .into_iter()
        .find(|d| {
            d.vendor_id == vendor_id
                && d.product_id == product_id
                && interface.is_none_or(|i| i == d.interface)
        })
        .ok_or_else(|| HidError::Device("no such device; see --hid-list".to_owned()))
}

/// Runs the command on the system's HID stack. A capture runs until Ctrl-C or unplug; lines typed
/// meanwhile become marks in the log.
pub fn run(command: &HidCommand) -> Result<(), HidError> {
    let mut backend = SystemBackend::open()?;
    let (vendor_id, product_id, interface, out) = match command {
        HidCommand::List => return list(&mut backend, &mut io::stdout()),
        HidCommand::Capture {
            vendor_id,
            product_id,
            interface,
            out,
        } => (*vendor_id, *product_id, *interface, out),
    };
    let info = pick(&mut backend, vendor_id, product_id, interface)?;
    let mut device = backend.open(&info.id)?;
    let descriptor = device.report_descriptor().unwrap_or_default();
    let sink: Box<dyn Write> = match out {
        Some(path) => Box::new(File::create(path)?),
        None => Box::new(io::stdout()),
    };
    let mut writer = CaptureWriter::new(sink, &info, &descriptor)?;
    eprintln!("capturing; type which control you operate and press Enter, Ctrl-C ends");
    let (marks, notes) = channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if marks.send(line).is_err() {
                return;
            }
        }
    });
    let never = AtomicBool::new(false);
    run_capture(device.as_mut(), &mut writer, &notes, &never)?;
    Ok(())
}
