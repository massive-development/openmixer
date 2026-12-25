//! `--demo-lighting`, for screenshots: a stand-in strip on loopback that answers like WLED, so
//! the page shows a streaming output. Nothing leaves this machine, the search included.

use super::LightingService;
use om_core::sync::LockExt;
use om_lighting::{DiscoveredDevice, LightingMode};
use om_ui::preferences::LightingPrefs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;

const NAME: &str = "Demo strip";
const LEDS: u16 = 60;
/// A spectrum worth looking at, low bands first.
const LEVELS: [u8; 16] = [
    230, 244, 212, 180, 150, 168, 132, 118, 140, 104, 92, 110, 76, 60, 48, 36,
];

impl LightingService {
    /// Starts the stand-in and returns the settings that point at it; the caller stores them in
    /// its (scratch) preferences, hands them to [`Self::set_prefs`] and enables the output.
    pub fn stage_demo(&self, stored: &LightingPrefs) -> std::io::Result<LightingPrefs> {
        // Takes the pixels and drops them.
        let sink = UdpSocket::bind("127.0.0.1:0")?;
        let udp_port = sink.local_addr()?.port();
        let web = TcpListener::bind("127.0.0.1:0")?;
        let host = web.local_addr()?.to_string();
        std::thread::Builder::new()
            .name("om-lighting-demo".into())
            .spawn(move || {
                let _sink = sink;
                for stream in web.incoming().flatten() {
                    if let Err(error) = answer(stream, udp_port) {
                        tracing::debug!(%error, "demo strip");
                    }
                }
            })?;
        let found = DiscoveredDevice {
            name: NAME.into(),
            host: host.clone(),
        };
        *self.shared.finder.lock_unpoisoned() = Arc::new(move || Ok(vec![found.clone()]));
        // So the list is on the page without a click.
        self.start_discovery();
        Ok(LightingPrefs {
            enabled: true,
            host,
            mode: LightingMode::Pixels,
            ddp_port: udp_port,
            led_count: 0,
            manual_spectrum: true,
            band_levels: LEVELS,
            ..stored.clone()
        })
    }
}

fn answer(mut stream: TcpStream, udp_port: u16) -> std::io::Result<()> {
    let mut reader = BufReader::new(&stream);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut line = String::new();
    while reader.read_line(&mut line)? > 0 && !line.trim().is_empty() {
        line.clear();
    }
    let body = if request.starts_with("GET /json/info") {
        format!(
            r#"{{"name":"{NAME}","ver":"demo","leds":{{"count":{LEDS}}},"udpport":{udp_port}}}"#
        )
    } else if request.starts_with("GET /json/state") {
        r#"{"on":true,"bri":128}"#.into()
    } else {
        "{}".into()
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}
