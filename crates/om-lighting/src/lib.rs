//! Lighting: DMX over Art-Net and sACN ([`dmx`]), the DDP pixel protocol, the AudioReactive sound-sync packet, a spectrum
//! analyzer, a pixel renderer, a lock-free tap on the master output and a small WLED HTTP client.
//!
//! Only [`LightingTap::process`] runs on the audio thread. Everything else is control-side.

use std::net::Ipv4Addr;

mod discovery;
pub mod dmx;
mod error;
mod flash;
mod protocol;
mod render;
mod spectrum;
mod tap;
mod wled;

pub use discovery::{discover, DiscoveredDevice, DISCOVERY_WINDOW};
pub use error::LightingError;
pub use flash::{FlashLimit, DEFAULT_FLASHES, MAX_FLASHES, MIN_FLASHES};
pub use protocol::{ddp_packets, realtime_exit_packet, sound_sync_packet};
pub use render::{default_band_colors, gamma_channel, render_pixels, PixelConfig};
pub use spectrum::{band_label, manual_frame, SpectrumAnalyzer, SpectrumFrame};
pub use tap::{LightingFeed, LightingTap};
pub use wled::{http_base, udp_host, WledClient, WledInfo, WledProbe, WledState};

use serde::{Deserialize, Serialize};

pub const BAND_COUNT: usize = 16;
pub const DDP_PORT: u16 = 4048;
/// WLED's UDP notifier port, where [`realtime_exit_packet`] is read.
pub const NOTIFIER_PORT: u16 = 21324;
pub const SOUND_SYNC_PORT: u16 = 11988;
pub const SOUND_SYNC_MULTICAST: Ipv4Addr = Ipv4Addr::new(239, 0, 0, 1);
pub const DEFAULT_LED_COUNT: u16 = 60;
pub const MAX_LED_COUNT: u16 = 2048;
/// The frequency range of each of WLED's 16 spectrum bands.
pub const BAND_EDGES_HZ: [(f32, f32); BAND_COUNT] = [
    (43., 86.),
    (86., 129.),
    (129., 216.),
    (216., 301.),
    (301., 430.),
    (430., 560.),
    (560., 818.),
    (818., 1120.),
    (1120., 1421.),
    (1421., 1895.),
    (1895., 2412.),
    (2412., 3015.),
    (3015., 3704.),
    (3704., 4479.),
    (4479., 7106.),
    (7106., 9259.),
];

/// How OpenMixer drives the strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum LightingMode {
    /// WLED effects when the device is ready to receive sound sync, pixels otherwise.
    #[default]
    Auto,
    WledEffects,
    Pixels,
}

/// The look of host-rendered pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum LightingPattern {
    #[default]
    Spectrum,
    VuMeter,
    Pulse,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choices_serialize_in_camel_case() {
        let modes = [
            LightingMode::Auto,
            LightingMode::WledEffects,
            LightingMode::Pixels,
        ];
        assert_eq!(
            serde_json::to_string(&modes).unwrap(),
            r#"["auto","wledEffects","pixels"]"#
        );
        let patterns = [
            LightingPattern::Spectrum,
            LightingPattern::VuMeter,
            LightingPattern::Pulse,
        ];
        assert_eq!(
            serde_json::to_string(&patterns).unwrap(),
            r#"["spectrum","vuMeter","pulse"]"#
        );
        let read: LightingMode = serde_json::from_str(r#""wledEffects""#).unwrap();
        assert_eq!(read, LightingMode::WledEffects);
    }
}
