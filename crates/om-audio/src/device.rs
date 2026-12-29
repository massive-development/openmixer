//! The device contract: a real-time backend that drives one [`AudioCallback`]. The latency monitor is shared so the control side can read stats
//! while the device runs.

use om_engine::{AudioCallback, LatencyMonitor, LatencyStats};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AudioError {
    #[error("the device is already running")]
    AlreadyRunning,
    #[error("no audio output device is available")]
    NoDevice,
    #[error("no audio input device is available")]
    NoInputDevice,
    #[error("unsupported device configuration: {0}")]
    Unsupported(String),
    #[error("audio stream error: {0}")]
    Stream(String),
}

/// A start that failed. The callback comes back, so the same engine can be started elsewhere.
#[derive(Error)]
#[error("{error}")]
pub struct StartError {
    pub error: AudioError,
    pub callback: Box<dyn AudioCallback>,
}

impl std::fmt::Debug for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StartError").field(&self.error).finish()
    }
}

/// What the backend has reported about a stream since its device was opened.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StreamHealth {
    /// The device went away and renders nothing more; reopen it to get sound back.
    pub lost: bool,
    pub xruns: u64,
    /// Other errors that left the stream running.
    pub errors: u64,
    /// The callback thread runs at normal priority.
    pub realtime_refused: bool,
}

pub trait AudioDevice: Send {
    /// Prepares `callback` for the device's rate and block size and starts driving it. Fails when
    /// the device is already running or cannot start; the callback is then handed back unreleased.
    fn start(&mut self, callback: Box<dyn AudioCallback>) -> Result<(), StartError>;

    /// Returns once no callback is in flight, and hands the callback back to the caller so the
    /// same engine state can be started again. `None` when the device was not running. The device
    /// does not call `release` on the returned callback; the owner decides.
    fn stop(&mut self) -> Option<Box<dyn AudioCallback>>;

    fn is_running(&self) -> bool;

    fn health(&self) -> StreamHealth {
        StreamHealth::default()
    }

    fn name(&self) -> String;

    /// Tells devices of one name apart; empty where there is nothing to tell them by.
    fn id(&self) -> String {
        String::new()
    }

    /// Output channels the device was opened with.
    fn output_channels(&self) -> u16;

    fn sample_rate(&self) -> f64;

    fn buffer_size(&self) -> usize;

    fn latency_monitor(&self) -> &LatencyMonitor;

    fn latency_stats(&self) -> LatencyStats {
        self.latency_monitor().stats()
    }
}
