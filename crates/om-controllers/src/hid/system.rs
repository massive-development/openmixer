//! The `hidapi` backend: hidraw on Linux, IOKit on macOS, the Windows HID API.
//! On Linux the user needs read and write access to `/dev/hidraw*` (a udev rule).

use crate::hid::backend::{HidBackend, HidDevice, HidDeviceInfo};
use crate::hid::error::HidError;
use hidapi::{HidApi, MAX_REPORT_DESCRIPTOR_SIZE};

fn device_error(error: impl std::fmt::Display) -> HidError {
    HidError::Device(error.to_string())
}

pub struct SystemBackend {
    api: HidApi,
}

impl SystemBackend {
    pub fn open() -> Result<Self, HidError> {
        let api = HidApi::new().map_err(device_error)?;
        Ok(Self { api })
    }
}

impl HidBackend for SystemBackend {
    fn devices(&mut self) -> Result<Vec<HidDeviceInfo>, HidError> {
        self.api.reset_devices().map_err(device_error)?;
        self.api.add_devices(0, 0).map_err(device_error)?;
        Ok(self
            .api
            .device_list()
            .map(|d| HidDeviceInfo {
                id: d.path().to_string_lossy().into_owned(),
                vendor_id: d.vendor_id(),
                product_id: d.product_id(),
                interface: d.interface_number(),
                usage_page: d.usage_page(),
                product: d.product_string().unwrap_or_default().to_owned(),
                serial: d.serial_number().unwrap_or_default().to_owned(),
            })
            .collect())
    }

    fn open(&mut self, id: &str) -> Result<Box<dyn HidDevice>, HidError> {
        let path = std::ffi::CString::new(id).map_err(device_error)?;
        let device = self.api.open_path(&path).map_err(device_error)?;
        Ok(Box::new(SystemDevice(device)))
    }
}

struct SystemDevice(hidapi::HidDevice);

impl HidDevice for SystemDevice {
    fn read(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, HidError> {
        self.0.read_timeout(buf, timeout_ms).map_err(device_error)
    }

    fn write(&mut self, report: &[u8]) -> Result<(), HidError> {
        self.0.write(report).map(|_| ()).map_err(device_error)
    }

    fn report_descriptor(&mut self) -> Result<Vec<u8>, HidError> {
        let mut buf = [0u8; MAX_REPORT_DESCRIPTOR_SIZE];
        let len = self
            .0
            .get_report_descriptor(&mut buf)
            .map_err(device_error)?;
        Ok(buf[..len].to_vec())
    }
}
