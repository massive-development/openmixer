//! OSC in the app: the connector's performance state, sent as OSC over UDP. The encoding is
//! `om_connector::OscEncoder`; nothing is opened or sent until the output is turned on.

use crate::connector_service::{source_state, TrackLookup};
use crate::net_output::{Destination, NetOutput, NetStatus, Pump};
use om_connector::OscEncoder;
use om_engine::DjEngine;
use om_ui::preferences::OscPrefs;
use om_ui::settings::OscHost;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The OSC output plus its live settings.
pub struct OscService {
    output: NetOutput<OscPrefs>,
}

impl OscService {
    pub fn new(engine: Arc<DjEngine>, tracks: TrackLookup, prefs: &OscPrefs) -> Arc<Self> {
        let output = NetOutput::new("om-osc", prefs.clone(), move || {
            Box::new(OscPump {
                engine: Arc::clone(&engine),
                tracks: Arc::clone(&tracks),
                destination: Destination::default(),
                encoder: OscEncoder::default(),
                sent_to: None,
            }) as Box<dyn Pump<Config = OscPrefs>>
        });
        Arc::new(Self { output })
    }

    /// Call once at start-up.
    pub fn start_if_enabled(&self) {
        if self.output.config().enabled {
            self.output.set_enabled(true);
        }
    }

    /// Settings edits reach a running output on its next round.
    pub fn set_prefs(&self, prefs: &OscPrefs) {
        self.output.set_config(prefs.clone());
        // Idempotent, and also starts an output that start-up left alone.
        self.output.set_enabled(prefs.enabled);
    }

    pub fn is_enabled(&self) -> bool {
        self.output.is_enabled()
    }

    pub fn status(&self) -> NetStatus {
        self.output.status()
    }

    pub fn shutdown(&self) {
        self.output.shutdown();
    }
}

/// Lets the OSC page push edits into the service.
pub struct AppOscHost(pub Arc<OscService>);

impl OscHost for AppOscHost {
    fn apply(&mut self, prefs: &OscPrefs) {
        self.0.set_prefs(prefs);
    }
}

struct OscPump {
    engine: Arc<DjEngine>,
    tracks: TrackLookup,
    destination: Destination,
    encoder: OscEncoder,
    sent_to: Option<SocketAddr>,
}

impl Pump for OscPump {
    type Config = OscPrefs;

    fn tick(&mut self, prefs: &OscPrefs) -> Result<u64, String> {
        let name = om_lighting::udp_host(&prefs.host).map_err(|e| e.to_string())?;
        let (socket, to) = self.destination.resolve(&name, prefs.port)?;
        if self.sent_to != Some(to) {
            // A new receiver gets everything at once.
            self.encoder.reset();
            self.sent_to = Some(to);
        }
        let state = source_state(&self.engine, &self.tracks);
        let mut sent = 0;
        for datagram in self.encoder.datagrams(&state, Instant::now()) {
            socket
                .send_to(&datagram, to)
                .map_err(|error| format!("cannot send: {error}"))?;
            sent += 1;
        }
        Ok(sent)
    }

    fn period(&self, prefs: &OscPrefs) -> Duration {
        Duration::from_secs(1) / u32::from(prefs.rate.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector_service::DeckTracks;
    use std::net::UdpSocket;

    #[test]
    fn bundles_reach_the_target_only_while_enabled() {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (engine, _audio) = DjEngine::new(2);
        let prefs = OscPrefs {
            port: socket.local_addr().unwrap().port(),
            ..OscPrefs::default()
        };
        let service = OscService::new(
            Arc::new(engine),
            Arc::<DeckTracks>::default().lookup(),
            &prefs,
        );
        service.start_if_enabled();
        assert!(!service.is_enabled(), "off by default");
        service.set_prefs(&OscPrefs {
            enabled: true,
            ..prefs
        });
        let mut buffer = [0; 1500];
        let length = socket.recv(&mut buffer).unwrap();
        assert_eq!(&buffer[..8], b"#bundle\0");
        let text = String::from_utf8_lossy(&buffer[..length]);
        assert!(text.contains("/openmixer/deck/a/state"));
        service.shutdown();
        assert!(!service.is_enabled());
    }
}
