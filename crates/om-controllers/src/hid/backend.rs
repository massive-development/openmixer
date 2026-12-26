//! What the hub needs from a HID stack, so tests and the hot-plug logic run without hardware.

use crate::hid::error::HidError;

/// One HID interface the host can see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HidDeviceInfo {
    /// Stable while the device stays plugged in (the OS device path).
    pub id: String,
    pub vendor_id: u16,
    pub product_id: u16,
    /// USB interface number, -1 when the OS does not say.
    pub interface: i32,
    pub usage_page: u16,
    pub product: String,
    pub serial: String,
}

/// An opened HID interface. It is owned by one thread.
pub trait HidDevice: Send {
    /// Reads one input report into `buf`, waiting at most `timeout_ms`. 0 means none arrived.
    /// An error means the device is gone or broken.
    fn read(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, HidError>;

    /// Writes an output report. The first byte is the report id, 0 when the device has none.
    fn write(&mut self, report: &[u8]) -> Result<(), HidError>;

    /// The raw HID report descriptor.
    fn report_descriptor(&mut self) -> Result<Vec<u8>, HidError>;
}

pub trait HidBackend: Send {
    /// The interfaces present now.
    fn devices(&mut self) -> Result<Vec<HidDeviceInfo>, HidError>;

    fn open(&mut self, id: &str) -> Result<Box<dyn HidDevice>, HidError>;
}
