//! The level the laser figures move with, and whether it is still true. Peak meters only fall while
//! the audio callback runs, so a stopped engine would hold its last level for ever.

use om_engine::DjEngine;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A level and the count of audio blocks rendered when it was read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metered {
    /// The master peak, 0..=1.
    pub peak: f32,
    pub blocks: u64,
}

pub type LaserLevel = Arc<dyn Fn() -> Metered + Send + Sync>;

/// The level the room hears: after the master gain, the sampler included.
pub fn engine_level(engine: &Arc<DjEngine>) -> LaserLevel {
    let engine = Arc::clone(engine);
    Arc::new(move || {
        let mixer = engine.mixer();
        Metered {
            peak: mixer.master_peak_left().max(mixer.master_peak_right()),
            blocks: mixer.blocks_rendered(),
        }
    })
}

/// Without a new block for this long, the level counts as silence.
const STALE: Duration = Duration::from_millis(250);
/// Without one for this long, the engine is not coming back by itself and the laser disarms.
const STALLED: Duration = Duration::from_secs(2);

/// Follows the block count of one armed run.
pub(crate) struct Watch {
    blocks: u64,
    advanced: Instant,
    /// False until a block is rendered after arming: the first reading may be an old one.
    live: bool,
}

impl Watch {
    pub(crate) fn new(first: Metered, now: Instant) -> Self {
        Self {
            blocks: first.blocks,
            advanced: now,
            live: false,
        }
    }

    /// The level to draw with, or `None` once the engine has stalled.
    pub(crate) fn level(&mut self, reading: Metered, now: Instant) -> Option<f32> {
        if reading.blocks != self.blocks {
            (self.blocks, self.advanced, self.live) = (reading.blocks, now, true);
        }
        let age = now.saturating_duration_since(self.advanced);
        if age >= STALLED {
            return None;
        }
        let fresh = self.live && age < STALE;
        Some(if fresh { reading.peak } else { 0.0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_engine::AudioCallback;

    fn reading(blocks: u64) -> Metered {
        Metered { peak: 0.8, blocks }
    }

    #[test]
    fn a_frozen_meter_is_silence_and_then_a_stall() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut watch = Watch::new(reading(1), start);
        assert_eq!(watch.level(reading(1), at(1)), Some(0.0), "not yet live");
        assert_eq!(watch.level(reading(2), at(10)), Some(0.8));
        assert_eq!(watch.level(reading(2), at(259)), Some(0.8));
        assert_eq!(watch.level(reading(2), at(260)), Some(0.0));
        assert_eq!(watch.level(reading(3), at(900)), Some(0.8), "back again");
        assert_eq!(watch.level(reading(3), at(2899)), Some(0.0));
        assert_eq!(watch.level(reading(3), at(2900)), None);
    }

    #[test]
    fn an_engine_that_never_renders_stalls() {
        let start = Instant::now();
        let mut watch = Watch::new(reading(0), start);
        assert_eq!(watch.level(reading(0), start + STALLED), None);
    }

    fn render(audio: &mut impl AudioCallback) {
        let mut buffers = vec![vec![0.0_f32; 256]; 4];
        let mut outputs: Vec<&mut [f32]> = buffers.iter_mut().map(Vec::as_mut_slice).collect();
        audio.process(&[], &mut outputs);
    }

    #[test]
    fn the_engine_level_follows_the_master_and_counts_blocks() {
        let dir = om_testing::fs::TempDir::new("om_laser_level");
        let wav = dir.file("tone.wav");
        let tone = om_testing::signals::stereo_sine(440.0, 0.8, 48_000.0, 48_000);
        om_testing::wav::write_float_wav(&wav, 2, 48_000, &tone);
        let (engine, mut audio) = DjEngine::new(2);
        let engine = Arc::new(engine);
        let level = engine_level(&engine);
        audio.prepare(48_000.0, 256);
        engine.deck(0).load(&wav).unwrap();
        engine.deck(0).play();
        engine.mixer().set_master_gain(0.0);
        // The decoder fills the deck on its own thread.
        let heard = om_testing::wait::wait_until(
            Duration::from_secs(3),
            om_testing::wait::DEFAULT_POLL,
            || {
                render(&mut audio);
                engine.snapshot().mixer.channels[0].peak_left > 0.1
            },
        );
        assert!(heard, "the channel never sounded");
        assert_eq!(level().peak, 0.0, "master down, laser dark");
        engine.mixer().set_master_gain(1.0);
        let before = level().blocks;
        render(&mut audio);
        assert!(level().peak > 0.1 && level().blocks > before);
        assert_eq!(level(), level(), "no callback, no new block");
    }
}
