#![forbid(unsafe_code)]

//! Hardware controllers: MIDI ([`midi`]) and USB HID ([`hid`]) devices over one shared mapping
//! layer ([`mapping`]: modes, learn, LED behaviour). Maps are data files; tests use the mock backends.

mod hex;
pub mod hid;
pub mod mapping;
pub mod midi;

pub use hex::parse_hex;
use om_core::sync::LockExt;
use std::sync::{Mutex, MutexGuard};

/// Locks a control-thread mutex, recovering from poisoning: every guarded value here is left
/// consistent by each critical section, so a panicked holder never leaves a half-written state.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_unpoisoned()
}
