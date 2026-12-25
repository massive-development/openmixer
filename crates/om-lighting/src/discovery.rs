//! Finding WLED devices with mDNS. Nothing is sent except while [`discover`] runs.

use crate::LightingError;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

const SERVICE: &str = "_wled._tcp.local.";
/// How long one search listens for answers.
pub const DISCOVERY_WINDOW: Duration = Duration::from_secs(3);
/// Anyone on the network can answer, so the list and the names are bounded.
const MAX_DEVICES: usize = 64;
const MAX_NAME_CHARS: usize = 64;
const HTTP_PORT: u16 = 80;

/// A device that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub name: String,
    /// What the host setting takes: the address, with the web port when it is not 80.
    pub host: String,
}

/// Listens for `window`, blocking, then stops the mDNS daemon.
pub fn discover(window: Duration) -> Result<Vec<DiscoveredDevice>, LightingError> {
    let failed = |error: mdns_sd::Error| LightingError::Discovery(error.to_string());
    let daemon = ServiceDaemon::new().map_err(failed)?;
    let found = browse(&daemon, window).map_err(failed);
    if let Err(error) = daemon.shutdown() {
        tracing::debug!(%error, "mDNS daemon not stopped");
    }
    found
}

fn browse(
    daemon: &ServiceDaemon,
    window: Duration,
) -> Result<Vec<DiscoveredDevice>, mdns_sd::Error> {
    let events = daemon.browse(SERVICE)?;
    let deadline = Instant::now() + window;
    let mut found = Vec::new();
    while let Ok(event) = events.recv_deadline(deadline) {
        let ServiceEvent::ServiceResolved(service) = event else {
            continue;
        };
        let address = service.get_addresses_v4().into_iter().min();
        if let Some(address) = address {
            add(
                &mut found,
                device(service.get_fullname(), address, service.get_port()),
            );
        }
    }
    found.sort_by(|a, b| (&a.name, &a.host).cmp(&(&b.name, &b.host)));
    Ok(found)
}

fn device(fullname: &str, address: Ipv4Addr, port: u16) -> DiscoveredDevice {
    let instance = fullname
        .strip_suffix(SERVICE)
        .unwrap_or(fullname)
        .trim_end_matches('.');
    let name: String = instance
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let host = match port {
        HTTP_PORT | 0 => address.to_string(),
        port => format!("{address}:{port}"),
    };
    DiscoveredDevice { name, host }
}

// A device may answer more than once; the latest name wins.
fn add(found: &mut Vec<DiscoveredDevice>, device: DiscoveredDevice) {
    if let Some(known) = found.iter_mut().find(|known| known.host == device.host) {
        *known = device;
    } else if found.len() < MAX_DEVICES {
        found.push(device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_becomes_a_name_and_a_host_the_setting_accepts() {
        let address = Ipv4Addr::new(192, 168, 1, 20);
        let plain = device("Booth._wled._tcp.local.", address, 80);
        assert_eq!(
            (plain.name.as_str(), plain.host.as_str()),
            ("Booth", "192.168.1.20")
        );
        let ported = device("a\n\u{7}b._wled._tcp.local.", address, 8080);
        assert_eq!(
            (ported.name.as_str(), ported.host.as_str()),
            ("ab", "192.168.1.20:8080")
        );
        assert!(crate::udp_host(&ported.host).is_ok());
        let long = device(&"x".repeat(200), address, 80);
        assert_eq!(long.name.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn repeats_replace_and_the_list_is_capped() {
        let mut found = Vec::new();
        for i in 0..200_u8 {
            let address = Ipv4Addr::new(10, 0, 0, i);
            add(&mut found, device("a", address, 80));
            add(&mut found, device("b", address, 80));
        }
        assert_eq!(found.len(), MAX_DEVICES);
        assert!(found.iter().all(|d| d.name == "b"));
    }
}
