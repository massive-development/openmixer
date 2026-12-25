//! USB HID controllers: report maps (data files), input decoding, learn, LED output reports,
//! hot-plug and the capture log a map author reads (ADR 0006).
//!
//! The device layer is a [`HidBackend`] ([`SystemBackend`] on `hidapi` in the app); tests use
//! [`MockHidBackend`]. Only devices that a loaded map names are ever opened, so keyboards, mice and
//! other HID devices are left alone. No map for a named device ships until it has been captured.

mod backend;
mod capture;
mod decode;
mod error;
mod hub;
mod map;
mod mapper;
mod mock;
mod output;
mod system;

pub use backend::{HidBackend, HidDevice, HidDeviceInfo};
pub use capture::{run_capture, CaptureEntry, CaptureLog, CaptureWriter};
pub use decode::{Change, Decoder};
pub use error::HidError;
pub use hub::{HidHub, HidStatus};
pub use map::{
    Control, ControlKind, DeviceMatch, HidBinding, HidMap, InputReport, LightSpec, OutputReport,
    MAP_VERSION,
};
pub use mapper::HidMapper;
pub use mock::MockHidBackend;
pub use output::HidFeedback;
pub use system::SystemBackend;
