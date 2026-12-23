//! In-progress waveform data published while a clip is analysed. A partial snapshot is a prefix of
//! the finest level plus the clip's full length; it is never written to the result cache and never
//! marks the waveform complete. Snapshots are versioned and ordered by attempt then revision, so a
//! stale worker or an older snapshot can never replace newer data.

use crate::WaveformData;
use om_core::sync::LockExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Runtime permission for a job to publish partial waveforms. Shared with the job's gate so a
/// track loaded into a deck while background analysis is already running starts filling in.
#[derive(Clone, Debug, Default)]
pub struct PartialGate(Arc<AtomicBool>);

impl PartialGate {
    /// Background jobs: no partial snapshots.
    pub fn disabled() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    /// A deck is showing this track: publish snapshots.
    pub fn enabled() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }

    pub fn set(&self, enabled: bool) {
        self.0.store(enabled, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Contract version of the in-progress snapshot. Bump when its meaning or shape changes; readers
/// drop snapshots with another version.
pub const PARTIAL_WAVEFORM_VERSION: u32 = 1;

/// One published prefix of a track's waveform.
#[derive(Debug, Clone, PartialEq)]
pub struct PartialWaveform {
    /// [`PARTIAL_WAVEFORM_VERSION`].
    pub version: u32,
    /// Analysis attempt that produced this snapshot (higher is newer).
    pub attempt: u64,
    /// Monotonic revision within the attempt; older or equal revisions lose.
    pub revision: u64,
    /// Progress within the waveform analyser, 0..1.
    pub progress: f32,
    /// Data whose base level holds only the points computed so far and whose `num_samples` is the
    /// clip's full length, so missing audio can be laid out.
    pub data: Arc<WaveformData>,
}

impl PartialWaveform {
    /// Share of the track's samples covered by the points computed so far, 0..1.
    pub fn coverage(&self) -> f64 {
        let Some(base) = self.data.levels().first() else {
            return 0.0;
        };
        let total = self.data.num_samples();
        if total <= 0 {
            return 0.0;
        }
        let covered = base.points.len().saturating_mul(base.samples_per_point) as f64;
        (covered / total as f64).clamp(0.0, 1.0)
    }

    /// Whether this snapshot speaks the contract readers implement.
    pub fn is_supported(&self) -> bool {
        self.version == PARTIAL_WAVEFORM_VERSION
    }
}

/// The latest partial waveform of one job, guarded so worker writes and control-thread reads are
/// atomic. Older attempts, stale revisions and unknown versions are ignored; clearing removes only
/// the snapshot, never cached results.
#[derive(Debug, Default)]
pub struct PartialWaveformSlot {
    inner: Mutex<Option<Arc<PartialWaveform>>>,
}

impl PartialWaveformSlot {
    fn lock(&self) -> MutexGuard<'_, Option<Arc<PartialWaveform>>> {
        self.inner.lock_unpoisoned()
    }

    /// Stores `partial` when it is supported and newer than the stored one. True when stored.
    pub fn publish(&self, partial: PartialWaveform) -> bool {
        if !partial.is_supported() || !partial.data.is_valid() {
            return false;
        }
        let mut slot = self.lock();
        if let Some(old) = slot.as_ref() {
            if partial.attempt < old.attempt
                || (partial.attempt == old.attempt && partial.revision <= old.revision)
            {
                return false;
            }
        }
        *slot = Some(Arc::new(partial));
        true
    }

    /// The latest snapshot, cheap to clone.
    pub fn get(&self) -> Option<Arc<PartialWaveform>> {
        self.lock().clone()
    }

    /// Drops the snapshot; true when there was one. Used when an attempt ends or is cancelled.
    pub fn clear(&self) -> bool {
        self.lock().take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WaveformLevel, WaveformPoint};
    use std::sync::Barrier;

    pub(crate) fn partial(attempt: u64, revision: u64, points: usize) -> PartialWaveform {
        let block = 128;
        let total = 128 * 8;
        let base = WaveformLevel {
            samples_per_point: block,
            points: vec![WaveformPoint::default(); points],
        };
        PartialWaveform {
            version: PARTIAL_WAVEFORM_VERSION,
            attempt,
            revision,
            progress: revision as f32 / 8.0,
            data: Arc::new(WaveformData::new(44_100.0, total, base)),
        }
    }

    #[test]
    fn coverage_is_the_share_of_the_full_track_in_the_prefix() {
        assert_eq!(partial(1, 1, 2).coverage(), 0.25);
        assert_eq!(partial(1, 2, 8).coverage(), 1.0);
        let empty = PartialWaveform {
            data: Arc::new(WaveformData::default()),
            ..partial(1, 1, 2)
        };
        assert_eq!(empty.coverage(), 0.0);
    }

    #[test]
    fn revisions_and_attempts_are_ordered_and_unknown_versions_dropped() {
        let slot = PartialWaveformSlot::default();
        assert!(slot.publish(partial(1, 1, 1)));
        assert!(!slot.publish(partial(1, 1, 2)), "same revision is stale");
        assert!(slot.publish(partial(2, 1, 2)));
        assert!(!slot.publish(partial(2, 1, 3)), "same revision is stale");
        assert!(!slot.publish(partial(1, 99, 3)), "older attempt is stale");
        assert!(slot.publish(partial(2, 2, 4)));
        assert_eq!(slot.get().unwrap().coverage(), 0.5);
        assert!(slot.publish(partial(3, 1, 1)), "a new attempt restarts");
        assert_eq!(slot.get().unwrap().attempt, 3);
        let mut bad = partial(3, 2, 1);
        bad.version += 1;
        assert!(!slot.publish(bad));
        assert!(
            slot.publish(partial(3, 2, 1)),
            "rejected write changed nothing"
        );
        assert!(slot.clear());
        assert!(!slot.clear());
        assert!(slot.get().is_none());
    }

    #[test]
    fn a_race_between_an_old_and_new_attempt_leaves_the_newer_one() {
        let slot = Arc::new(PartialWaveformSlot::default());
        let gate = Arc::new(Barrier::new(2));
        let old = {
            let (slot, gate) = (Arc::clone(&slot), Arc::clone(&gate));
            std::thread::spawn(move || {
                gate.wait();
                for revision in 1..=50 {
                    slot.publish(partial(1, revision, 1));
                }
            })
        };
        let newer = {
            let (slot, gate) = (Arc::clone(&slot), Arc::clone(&gate));
            std::thread::spawn(move || {
                gate.wait();
                for revision in 1..=5 {
                    slot.publish(partial(2, revision, revision as usize));
                }
            })
        };
        old.join().unwrap();
        newer.join().unwrap();
        let latest = slot.get().unwrap();
        assert_eq!(latest.attempt, 2, "an old worker cannot win");
        assert_eq!(latest.revision, 5);
        assert_eq!(latest.coverage(), 5.0 / 8.0);
    }
}
