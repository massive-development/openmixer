//! DMX in the app: hear the master output, look at the decks, fill the patched universes and send
//! them as Art-Net or sACN. Nothing is opened or sent until the output is turned on.

#[cfg(test)]
mod tests;

use crate::net_output::{Destination, NetOutput, NetStatus, Pump};
use om_core::{EngineSnapshot, XfaderAssign};
use om_engine::DjEngine;
use om_lighting::dmx::{
    artnet_dmx, render_universes, sacn_data, sacn_multicast, DmxProtocol, SacnSource, ShowInput,
    ARTNET_PORT, SACN_PORT, UNIVERSE_SIZE,
};
use om_lighting::{FlashLimit, LightingFeed, SpectrumAnalyzer, SpectrumFrame};
use om_ui::preferences::DmxPrefs;
use om_ui::settings::DmxHost;
use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Used until the engine's output has been prepared.
const FALLBACK_RATE: u32 = 48_000;
/// E1.31 asks for three terminated packets; the same number of dark frames goes first.
const GOODBYES: usize = 3;
const SOURCE_NAME: &str = "OpenMixer";

/// The DMX output plus its live settings.
pub struct DmxService {
    output: NetOutput<DmxPrefs>,
}

impl DmxService {
    pub fn new(engine: Arc<DjEngine>, prefs: &DmxPrefs) -> Arc<Self> {
        let output = NetOutput::new("om-dmx", prefs.clone(), move || {
            Box::new(DmxPump::new(Arc::clone(&engine))) as Box<dyn Pump<Config = DmxPrefs>>
        });
        Arc::new(Self { output })
    }

    /// Call once at start-up.
    pub fn start_if_enabled(&self) {
        if self.output.config().enabled {
            self.output.set_enabled(true);
        }
    }

    /// Settings edits reach a running output on its next frame.
    pub fn set_prefs(&self, prefs: &DmxPrefs) {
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

/// Lets the DMX page push edits into the service.
pub struct AppDmxHost(pub Arc<DmxService>);

impl DmxHost for AppDmxHost {
    fn apply(&mut self, prefs: &DmxPrefs) {
        self.0.set_prefs(prefs);
    }
}

/// How the universes are sent.
#[derive(Debug, Clone, PartialEq)]
struct Route {
    protocol: DmxProtocol,
    host: String,
    multicast: bool,
    cid: String,
    priority: u8,
}

impl Route {
    fn of(prefs: &DmxPrefs) -> Self {
        Self {
            protocol: prefs.protocol,
            host: prefs.host.trim().to_owned(),
            multicast: prefs.protocol == DmxProtocol::Sacn && prefs.multicast,
            cid: prefs.cid.clone(),
            priority: prefs.priority,
        }
    }

    /// Whether receivers of `other` also receive this; if not, they are let go first.
    fn reaches(&self, other: &Self) -> bool {
        let to = |r: &Self| (r.protocol, r.host.clone(), r.multicast, r.cid.clone());
        to(self) == to(other)
    }

    fn source(&self) -> SacnSource {
        let mut cid = [0; 16];
        for (byte, pair) in cid.iter_mut().zip(self.cid.as_bytes().chunks(2)) {
            let digits = std::str::from_utf8(pair).unwrap_or("0");
            *byte = u8::from_str_radix(digits, 16).unwrap_or(0);
        }
        SacnSource {
            cid,
            name: SOURCE_NAME.into(),
            priority: self.priority,
        }
    }
}

/// The name and port of a `host[:port]` setting.
fn split_port(host: &str, default: u16) -> Result<(String, u16), String> {
    let name = om_lighting::udp_host(host).map_err(|e| e.to_string())?;
    let after = match host.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(_, after)| after),
        None => host.strip_prefix(name.as_str()),
    };
    let port = after.and_then(|a| a.strip_prefix(':'));
    let port = port.and_then(|p| p.parse().ok()).unwrap_or(default);
    Ok((name, port))
}

#[derive(Default)]
struct Wire {
    unicast: Destination,
    multicast: Option<UdpSocket>,
    sequence: u8,
    route: Option<Route>,
    /// Universes a receiver may be holding our levels for.
    lit: BTreeSet<u16>,
}

impl Wire {
    fn send(
        &mut self,
        route: &Route,
        universe: u16,
        slots: &[u8; UNIVERSE_SIZE],
        terminated: bool,
    ) -> Result<(), String> {
        // Art-Net reads 0 as "no ordering".
        if self.sequence == 0 {
            self.sequence = 1;
        }
        let (packet, port) = match route.protocol {
            DmxProtocol::ArtNet => (artnet_dmx(universe, self.sequence, slots), ARTNET_PORT),
            DmxProtocol::Sacn => {
                let source = route.source();
                let packet = sacn_data(&source, universe, self.sequence, terminated, slots);
                (packet, SACN_PORT)
            }
        };
        let sent = if route.multicast {
            if self.multicast.is_none() {
                self.multicast = Some(
                    UdpSocket::bind("0.0.0.0:0")
                        .map_err(|e| format!("cannot open a network socket: {e}"))?,
                );
            }
            let to = SocketAddr::from((sacn_multicast(universe), port));
            match &self.multicast {
                Some(socket) => socket.send_to(&packet, to),
                None => return Ok(()),
            }
        } else {
            let (name, port) = split_port(&route.host, port)?;
            let (socket, to) = self.unicast.resolve(&name, port)?;
            socket.send_to(&packet, to)
        };
        sent.map(drop)
            .map_err(|error| format!("cannot send: {error}"))
    }

    /// Darkens `universes` on the current route and, for sACN, ends their streams.
    fn release(&mut self, universes: &[u16]) {
        let Some(route) = self.route.clone() else {
            return;
        };
        let dark = [0; UNIVERSE_SIZE];
        for terminated in [false, true] {
            if terminated && route.protocol != DmxProtocol::Sacn {
                break;
            }
            for _ in 0..GOODBYES {
                for &universe in universes {
                    self.sequence = self.sequence.wrapping_add(1);
                    if let Err(error) = self.send(&route, universe, &dark, terminated) {
                        tracing::debug!(%error, "DMX release not sent");
                    }
                }
            }
        }
        for universe in universes {
            self.lit.remove(universe);
        }
    }

    fn release_all(&mut self) {
        let lit: Vec<u16> = self.lit.iter().copied().collect();
        self.release(&lit);
    }
}

struct DmxPump {
    engine: Arc<DjEngine>,
    feed: LightingFeed,
    analyzer: Option<SpectrumAnalyzer>,
    rate: u32,
    samples: Vec<f32>,
    wire: Wire,
    flashes: FlashLimit,
    started: Instant,
}

impl DmxPump {
    fn new(engine: Arc<DjEngine>) -> Self {
        let feed = engine.dmx_audio();
        feed.set_enabled(true);
        // Whatever was left from an earlier run is stale.
        let mut samples = Vec::new();
        feed.drain_into(&mut samples);
        Self {
            engine,
            feed,
            analyzer: None,
            rate: 0,
            samples,
            wire: Wire::default(),
            flashes: FlashLimit::default(),
            started: Instant::now(),
        }
    }

    fn hear(&mut self, prefs: &DmxPrefs) -> Result<SpectrumFrame, String> {
        let rate = self
            .feed
            .sample_rate()
            .map_or(FALLBACK_RATE, |r| r.round() as u32);
        if self.analyzer.is_none() || rate != self.rate {
            self.analyzer = Some(SpectrumAnalyzer::new(rate).map_err(|e| e.to_string())?);
            self.rate = rate;
        }
        self.feed.drain_into(&mut self.samples);
        let Some(analyzer) = self.analyzer.as_mut() else {
            return Ok(SpectrumFrame::silent());
        };
        analyzer.push_interleaved(&self.samples);
        let sensitivity = f32::from(prefs.sensitivity) / 100.0;
        Ok(analyzer.analyze(sensitivity, prefs.auto_gain))
    }

    fn show(&self, prefs: &DmxPrefs, frame: SpectrumFrame) -> ShowInput {
        let snapshot = self.engine.snapshot();
        let weights = deck_weights(&snapshot);
        let loudest = weights
            .iter()
            .enumerate()
            .filter(|(_, w)| **w > 0.0)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(deck, _)| deck);
        let beat_phase = loudest.and_then(|deck| {
            let grid = self.engine.deck_control(deck).grid()?;
            let position = snapshot.decks.get(deck)?.position_frames;
            Some(grid.beat_at_frame(position).rem_euclid(1.0))
        });
        ShowInput {
            frame,
            beat_phase,
            color: mix_colors(&prefs.deck_colors, &weights),
        }
    }
}

/// How much each deck is on air: playing, times its fader, times the crossfader's side.
fn deck_weights(snapshot: &EngineSnapshot) -> Vec<f32> {
    let angle = snapshot.mixer.crossfader.clamp(0.0, 1.0) * FRAC_PI_2;
    snapshot
        .decks
        .iter()
        .enumerate()
        .map(|(i, deck)| {
            let Some(channel) = snapshot.mixer.channels.get(i) else {
                return 0.0;
            };
            if !(deck.loaded && deck.playing) {
                return 0.0;
            }
            let side = match channel.assign {
                XfaderAssign::Left => angle.cos(),
                XfaderAssign::Right => angle.sin(),
                XfaderAssign::Thru => 1.0,
            };
            // Below this the deck is not heard: cos of a fully crossed fader is not exactly 0.
            let weight = channel.fader * side;
            if weight > 0.001 {
                weight
            } else {
                0.0
            }
        })
        .collect()
}

/// The deck colours weighted by how much each is on air; white when none is.
fn mix_colors(colors: &[[u8; 3]; 4], weights: &[f32]) -> [u8; 3] {
    let total: f32 = weights.iter().take(colors.len()).sum();
    if total <= 0.0 {
        return [255; 3];
    }
    std::array::from_fn(|c| {
        let sum: f32 = colors
            .iter()
            .zip(weights)
            .map(|(color, w)| f32::from(color[c]) * w)
            .sum();
        (sum / total).round() as u8
    })
}

impl Pump for DmxPump {
    type Config = DmxPrefs;

    fn tick(&mut self, prefs: &DmxPrefs) -> Result<u64, String> {
        let frame = self.hear(prefs)?;
        if let Err(error) = prefs.ready() {
            self.wire.release_all();
            return Err(error);
        }
        let route = Route::of(prefs);
        // A new priority alone keeps the stream: no blackout.
        if self.wire.route.as_ref().is_some_and(|r| !route.reaches(r)) {
            self.wire.release_all();
        }
        self.wire.route = Some(route.clone());
        let show = self.show(prefs, frame);
        self.flashes
            .frame(self.started.elapsed(), prefs.max_flashes);
        let universes =
            render_universes(&prefs.fixtures, &show, prefs.brightness, &mut self.flashes);
        // A universe dropped from the patch must not stay lit.
        let gone: Vec<u16> = self
            .wire
            .lit
            .iter()
            .copied()
            .filter(|u| !universes.contains_key(u))
            .collect();
        self.wire.release(&gone);
        self.wire.sequence = self.wire.sequence.wrapping_add(1);
        let mut sent = 0;
        for (universe, slots) in &universes {
            self.wire.send(&route, *universe, slots, false)?;
            self.wire.lit.insert(*universe);
            sent += 1;
        }
        Ok(sent)
    }

    fn period(&self, prefs: &DmxPrefs) -> Duration {
        Duration::from_secs(1) / u32::from(prefs.fps.max(1))
    }

    fn finish(&mut self) {
        self.wire.release_all();
        self.feed.set_enabled(false);
        self.feed.drain_into(&mut self.samples);
    }
}
