//! State and counters shared by the tap, the control half and the worker, read without locks.

use om_core::atomic::AtomicF64;
use om_core::sync::LockExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

const RELAXED: Ordering = Ordering::Relaxed;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BroadcastState {
    #[default]
    Idle,
    Connecting,
    Streaming,
    /// The worker stopped itself; `stop` returns the summary and clears the error.
    Error,
}

impl BroadcastState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Connecting,
            2 => Self::Streaming,
            3 => Self::Error,
            _ => Self::Idle,
        }
    }
}

/// What the user sees while broadcasting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BroadcastStatus {
    pub state: BroadcastState,
    /// Input frames handed to the encoder.
    pub frames: u64,
    /// Ogg bytes accepted by the socket, excluding the HTTP request.
    pub bytes_sent: u64,
    pub dropped_frames: u64,
    pub elapsed_ms: u64,
    pub bitrate_kbps: u32,
    /// Sample rate of the master output, in Hz.
    pub sample_rate: u32,
    pub has_error: bool,
}

/// The result of one broadcast.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastSummary {
    pub frames: u64,
    pub bytes_sent: u64,
    pub dropped_frames: u64,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub enabled: AtomicBool,
    state: AtomicU8,
    pub rate: AtomicF64,
    pub bitrate_kbps: AtomicU32,
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    pub dropped: AtomicU64,
    pub elapsed_ms: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Shared {
    pub fn state(&self) -> BroadcastState {
        BroadcastState::from_u8(self.state.load(Ordering::Acquire))
    }

    /// Release pairs with `state`, so a reader that sees Streaming also sees the tap enabled.
    pub fn set_state(&self, state: BroadcastState) {
        self.state.store(state as u8, Ordering::Release);
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock_unpoisoned().clone()
    }

    pub fn fail(&self, message: String) {
        self.enabled.store(false, RELAXED);
        *self.error.lock_unpoisoned() = Some(message);
        self.set_state(BroadcastState::Error);
    }

    pub fn reset(&self, bitrate_kbps: u32) {
        for counter in [&self.frames, &self.bytes, &self.dropped, &self.elapsed_ms] {
            counter.store(0, RELAXED);
        }
        self.bitrate_kbps.store(bitrate_kbps, RELAXED);
        *self.error.lock_unpoisoned() = None;
    }

    pub fn status(&self) -> BroadcastStatus {
        let state = self.state();
        BroadcastStatus {
            state,
            frames: self.frames.load(RELAXED),
            bytes_sent: self.bytes.load(RELAXED),
            dropped_frames: self.dropped.load(RELAXED),
            elapsed_ms: self.elapsed_ms.load(RELAXED),
            bitrate_kbps: self.bitrate_kbps.load(RELAXED),
            sample_rate: self.rate.load() as u32,
            has_error: state == BroadcastState::Error,
        }
    }

    /// Collects the finished broadcast and returns to Idle.
    pub fn take_summary(&self) -> BroadcastSummary {
        let status = self.status();
        let error = self.error.lock_unpoisoned().take();
        self.set_state(BroadcastState::Idle);
        BroadcastSummary {
            frames: status.frames,
            bytes_sent: status.bytes_sent,
            dropped_frames: status.dropped_frames,
            elapsed_ms: status.elapsed_ms,
            error,
        }
    }
}
