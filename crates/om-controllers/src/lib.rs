#![forbid(unsafe_code)]

//! Hardware controllers: MIDI ([`midi`]) devices, maps, learn and feedback.

pub mod midi;

use om_core::sync::LockExt;
use std::sync::{Mutex, MutexGuard};

/// Locks a control-thread mutex, recovering from poisoning: every guarded value here is left
/// consistent by each critical section, so a panicked holder never leaves a half-written state.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_unpoisoned()
}
