#![forbid(unsafe_code)]

//! Audio device layer: the [`AudioDevice`] contract, a headless [`MockAudioDevice`] for tests, and
//! the cpal-backed device and input capture ([`open_input`]). Devices drive an [`AudioCallback`] (re-exported from `om-engine`); the
//! callback runs on the device's audio thread and must not allocate, lock or block. cpal promotes
//! the callback thread itself; on Linux that needs the `realtime-dbus` feature (libdbus; `openmixer` enables it by default),
//! otherwise the callback runs at normal priority.

mod cpal_device;
mod device;
mod format;
mod identity;
mod input;
mod mock;

pub use cpal_device::{
    hosts, open_channels, output_devices, output_devices_on, CpalAudioDevice, OutputDeviceInfo,
    OutputRequest, COMMON_BUFFERS, COMMON_RATES, MAX_DEVICE_CHANNELS,
};
pub use device::{AudioDevice, AudioError, StartError, StreamHealth};
pub use identity::match_device;
pub use input::{input_device_names, open_input, InputStream};
pub use mock::MockAudioDevice;
pub use om_engine::{
    AudioCallback, DjEngine, DjEngineAudio, LatencyMonitor, LatencyStats, OutputPairs,
    OutputRouter, RecordSettings,
};
