//! The frame loop: hear the master output, draw a frame, send it, publish the meters.

use super::device::{self, Watch};
use super::output::{Output, Target, SYNC_PERIOD};
use super::{EffectiveLightingMode, LightingPhase, Shared};
use om_core::sync::LockExt;
use om_lighting::{
    manual_frame, render_pixels, FlashLimit, LightingMode, PixelConfig, SpectrumAnalyzer,
    SpectrumFrame, DEFAULT_LED_COUNT, MAX_LED_COUNT, SOUND_SYNC_MULTICAST,
};
use om_ui::preferences::LightingPrefs;
use std::net::SocketAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Used until the engine's output has been prepared.
const FALLBACK_RATE: u32 = 48_000;
const MAX_PIXEL_FPS: u8 = 60;

/// Runs until `stop` says so or is dropped.
pub(super) fn run(shared: &Shared, stop: &Receiver<()>) {
    let rate = prepared_rate(shared);
    let analyzer = match SpectrumAnalyzer::new(rate) {
        Ok(analyzer) => analyzer,
        Err(error) => return shared.fail(error.to_string()),
    };
    let mut frames = Frames {
        shared,
        analyzer,
        rate,
        samples: Vec::new(),
        watch: Watch::new(),
        output: Output::new(shared.notifier_port),
        flashes: FlashLimit::default(),
        started: Instant::now(),
    };
    shared.feed.set_enabled(true);
    // Whatever was left from an earlier run is stale.
    shared.feed.drain_into(&mut frames.samples);
    let mut next = Instant::now();
    loop {
        let prefs = shared.live_prefs();
        next += frames.tick(&prefs);
        // A late frame is skipped, never made up for in a burst.
        let now = Instant::now();
        next = next.max(now);
        if stop.recv_timeout(next - now) != Err(RecvTimeoutError::Timeout) {
            break;
        }
    }
    frames.output.leave();
    shared.feed.set_enabled(false);
    shared.feed.drain_into(&mut frames.samples);
}

fn prepared_rate(shared: &Shared) -> u32 {
    shared
        .feed
        .sample_rate()
        .map_or(FALLBACK_RATE, |rate| rate.round() as u32)
}

struct Frames<'a> {
    shared: &'a Shared,
    analyzer: SpectrumAnalyzer,
    rate: u32,
    samples: Vec<f32>,
    watch: Watch,
    output: Output,
    flashes: FlashLimit,
    started: Instant,
}

/// What one tick did.
struct Sent {
    mode: EffectiveLightingMode,
    frame: bool,
    /// Nothing can be sent at all.
    stuck: bool,
    error: Option<String>,
}

impl Sent {
    fn nothing(mode: EffectiveLightingMode, error: Option<String>) -> Self {
        Self {
            mode,
            frame: false,
            stuck: false,
            error,
        }
    }

    fn stuck(mode: EffectiveLightingMode, error: String) -> Self {
        Self {
            stuck: true,
            ..Self::nothing(mode, Some(error))
        }
    }
}

impl Frames<'_> {
    /// One frame; returns the time until the next.
    fn tick(&mut self, prefs: &LightingPrefs) -> Duration {
        let frame = self.hear(prefs);
        let sent = self.send(prefs, &frame);
        let period = match sent.mode {
            EffectiveLightingMode::Pixels => {
                Duration::from_secs(1) / u32::from(prefs.fps.clamp(1, MAX_PIXEL_FPS))
            }
            _ => SYNC_PERIOD,
        };
        self.publish(&frame, sent);
        period
    }

    // The audio is analysed in manual mode too, so that going live resumes cleanly.
    fn hear(&mut self, prefs: &LightingPrefs) -> SpectrumFrame {
        self.follow_rate();
        self.shared.feed.drain_into(&mut self.samples);
        self.analyzer.push_interleaved(&self.samples);
        let sensitivity = f32::from(prefs.sensitivity) / 100.0;
        let live = self.analyzer.analyze(sensitivity, prefs.auto_gain);
        if prefs.manual_spectrum {
            manual_frame(&prefs.band_levels)
        } else {
            live
        }
    }

    // The output device may be prepared, or changed, after the worker started.
    fn follow_rate(&mut self) {
        let rate = prepared_rate(self.shared);
        if rate == self.rate {
            return;
        }
        match SpectrumAnalyzer::new(rate) {
            Ok(analyzer) => self.analyzer = analyzer,
            Err(error) => tracing::warn!(%error, "lighting keeps the old sample rate"),
        }
        self.rate = rate;
    }

    fn send(&mut self, prefs: &LightingPrefs, frame: &SpectrumFrame) -> Sent {
        let host = prefs.host.trim();
        if let Err(error) = device::check_host(host) {
            self.output.leave();
            self.watch = Watch::new();
            device::forget_device(&mut self.shared.status.lock_unpoisoned());
            return Sent::stuck(EffectiveLightingMode::Off, error);
        }
        self.look(host, prefs.sync_port);
        let Some(mode) = self.mode(prefs) else {
            // A new host: the old one is not kept waiting for the probe.
            self.output.leave();
            return Sent::nothing(EffectiveLightingMode::Off, None);
        };
        let Some(target) = self.target(prefs, mode) else {
            self.output.leave();
            return match &self.watch.address_error {
                Some(error) => Sent::stuck(mode, error.clone()),
                None => Sent::nothing(mode, None),
            };
        };
        if let Err(error) = self.output.aim(Some(target), self.reported_port()) {
            return Sent::stuck(mode, error);
        }
        self.flashes
            .frame(self.started.elapsed(), prefs.max_flashes);
        let sent = match mode {
            EffectiveLightingMode::WledEffects => {
                let heard = self.limit_peak(*frame);
                self.output.send_sound(&heard)
            }
            _ => {
                let mut pixels = self.draw(prefs, frame);
                self.flashes.limit_pixels(&mut pixels);
                self.output.send_pixels(&pixels)
            }
        };
        Sent {
            mode,
            frame: sent.is_ok(),
            stuck: false,
            error: sent.err().or_else(|| self.watch.probe_error.clone()),
        }
    }

    fn reported_port(&self) -> u16 {
        self.watch
            .known
            .as_ref()
            .map_or(0, |probe| probe.info.udp_port)
    }

    fn look(&mut self, host: &str, sync_port: u16) {
        let refresh = self.shared.refresh.load(Relaxed);
        let polled = self.watch.poll(host, sync_port, refresh);
        {
            let mut status = self.shared.status.lock_unpoisoned();
            if polled.moved {
                device::forget_device(&mut status);
            }
            if let Some(probe) = &polled.probe {
                device::apply_probe(&mut status, probe);
            }
        }
        if matches!(&polled.probe, Some(Ok(probe)) if probe.audio_reactive_ready) {
            self.shared.forget_setup_failure();
        }
    }

    /// `None` while the first probe has yet to say what to send.
    fn mode(&self, prefs: &LightingPrefs) -> Option<EffectiveLightingMode> {
        let watch = &self.watch;
        match prefs.mode {
            LightingMode::WledEffects => Some(EffectiveLightingMode::WledEffects),
            // The strip's length may be the device's to say.
            LightingMode::Pixels => {
                (prefs.led_count > 0 || watch.probed).then_some(EffectiveLightingMode::Pixels)
            }
            LightingMode::Auto => watch.probed.then_some(if watch.sound_sync {
                EffectiveLightingMode::WledEffects
            } else {
                EffectiveLightingMode::Pixels
            }),
        }
    }

    // Multicast sound sync needs no address; everything else waits for the host's.
    fn target(&self, prefs: &LightingPrefs, mode: EffectiveLightingMode) -> Option<Target> {
        let to_host = |port| self.watch.address.map(|ip| SocketAddr::new(ip, port));
        let destination = match mode {
            EffectiveLightingMode::WledEffects if prefs.sync_multicast => {
                Some((SOUND_SYNC_MULTICAST, prefs.sync_port).into())
            }
            EffectiveLightingMode::WledEffects => to_host(prefs.sync_port),
            EffectiveLightingMode::Pixels => to_host(prefs.ddp_port),
            EffectiveLightingMode::Off => None,
        }?;
        Some(Target { mode, destination })
    }

    // WLED draws its effects itself; the peak it flashes on is what can be held back.
    fn limit_peak(&mut self, frame: SpectrumFrame) -> SpectrumFrame {
        let level = f32::from(u8::from(frame.peak));
        SpectrumFrame {
            peak: self.flashes.limit(0, level) >= level && frame.peak,
            ..frame
        }
    }

    fn draw(&self, prefs: &LightingPrefs, frame: &SpectrumFrame) -> Vec<[u8; 3]> {
        let reported = self.watch.known.as_ref().map_or(0, |p| p.info.led_count);
        let led_count = [prefs.led_count, reported]
            .into_iter()
            .find(|&count| count > 0)
            .unwrap_or(DEFAULT_LED_COUNT)
            .min(MAX_LED_COUNT);
        let look = PixelConfig {
            led_count,
            pattern: prefs.pattern,
            brightness: prefs.brightness,
            gamma: prefs.gamma,
            mirror: prefs.mirror,
            reverse: prefs.reverse,
        };
        render_pixels(frame, &look, &prefs.band_colors)
    }

    fn publish(&self, frame: &SpectrumFrame, sent: Sent) {
        let mut status = self.shared.status.lock_unpoisoned();
        status.phase = if sent.stuck {
            LightingPhase::Failed
        } else if self.output.is_streaming() {
            LightingPhase::Streaming
        } else {
            LightingPhase::Starting
        };
        status.effective_mode = sent.mode;
        status.frames_sent += u64::from(sent.frame);
        status.last_error = sent.error;
        status.band_levels = frame.bands;
        status.level = frame.level;
    }
}
