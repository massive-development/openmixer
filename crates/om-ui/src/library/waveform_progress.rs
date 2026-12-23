//! What a deck knows of its waveform while the track is analysed: the cached level, the live
//! prefix published by the running analysis job, and the progress contract the window shows.
//! Pure state so every transition (new attempt, stale snapshot, failure, track switch) is tested
//! without threads or an engine.

use om_analysis::{PartialWaveform, WaveformData, PARTIAL_WAVEFORM_VERSION};
use std::sync::Arc;

/// Where the deck's waveform display stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaveformState {
    /// No analysis is known for the loaded track (empty deck, plain file).
    #[default]
    None,
    /// Analysis is queued or running; no points have arrived yet. The lane shows a placeholder.
    Pending,
    /// A prefix of the analysis is shown; the missing remainder is a placeholder.
    Partial,
    /// The full waveform (or an empty analysed track) is shown; no placeholder.
    Complete,
    /// Analysis failed or was cancelled without a complete waveform; nothing is shown.
    Failed,
}

impl WaveformState {
    /// Whether the lane draws the dim placeholder for the missing remainder.
    pub fn shows_placeholder(self) -> bool {
        matches!(self, Self::Pending | Self::Partial)
    }
}

/// The waveform progress a deck reports to the window. `version` is the snapshot contract,
/// `attempt` and `revision` order snapshots so a stale one never replaces a newer one.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WaveformProgress {
    pub state: WaveformState,
    /// Share of the track covered by the shown waveform, 0..1.
    pub coverage: f64,
    pub version: u32,
    pub attempt: u64,
    pub revision: u64,
}

impl WaveformProgress {
    fn pending(attempt: u64, revision: u64) -> Self {
        Self {
            state: WaveformState::Pending,
            coverage: 0.0,
            version: PARTIAL_WAVEFORM_VERSION,
            attempt,
            revision,
        }
    }

    fn complete() -> Self {
        Self {
            state: WaveformState::Complete,
            coverage: 1.0,
            version: PARTIAL_WAVEFORM_VERSION,
            attempt: 0,
            revision: 0,
        }
    }
}

/// The waveform shown for one deck plus the state that decides when a published snapshot may
/// replace it. `Complete` always wins over partial snapshots; a newer attempt drops the older
/// attempt's prefix before its own points arrive.
#[derive(Debug, Default)]
pub(crate) struct WaveformDisplay {
    pub(crate) waveform: Option<Arc<WaveformData>>,
    pub(crate) progress: WaveformProgress,
    job_attempt: Option<u64>,
    /// An older-format silhouette shown while the format-3 rebuild runs; the first new prefix
    /// may replace it so a legacy track fills in too.
    legacy_rebuild: bool,
}

impl WaveformDisplay {
    /// What analysis/cache holds for a freshly loaded or finished track. Any cached waveform
    /// (current or legacy silhouette) counts as complete; an analysed empty track is complete with
    /// no points, and a track still awaiting analysis starts pending. A legacy silhouette stays
    /// complete-shaped until the format-3 analyser publishes its first prefix.
    pub(crate) fn show_analysis(
        &mut self,
        waveform: Option<&Arc<WaveformData>>,
        waveform_cached: bool,
        analysed: bool,
        awaiting: bool,
    ) {
        self.job_attempt = None;
        self.legacy_rebuild = waveform.is_some() && !waveform_cached;
        self.waveform = waveform.cloned();
        self.progress = if waveform.is_some() || waveform_cached || analysed {
            WaveformProgress::complete()
        } else if awaiting {
            WaveformProgress::pending(0, 0)
        } else {
            WaveformProgress::default()
        };
    }

    /// The active job for this deck's track is `attempt`. A new attempt clears an older partial
    /// prefix and returns to pending; a complete cached waveform stays on show.
    pub(crate) fn begin_job(&mut self, attempt: u64) {
        if self.progress.state == WaveformState::Complete {
            self.job_attempt = Some(attempt);
            return;
        }
        if self.job_attempt == Some(attempt) {
            return;
        }
        self.job_attempt = Some(attempt);
        self.waveform = None;
        self.progress = WaveformProgress::pending(attempt, 0);
    }

    /// Takes a published snapshot when its version is supported and it is newer than what is
    /// shown (higher attempt, else higher revision of the same attempt). Only a pending/partial
    /// display or a legacy silhouette being rebuilt accepts prefixes; failed and complete displays
    /// do not. True when applied.
    pub(crate) fn accept_partial(&mut self, partial: &PartialWaveform) -> bool {
        if !partial.is_supported() {
            return false;
        }
        let accepts = matches!(
            self.progress.state,
            WaveformState::Pending | WaveformState::Partial
        ) || (self.progress.state == WaveformState::Complete && self.legacy_rebuild);
        if !accepts {
            return false;
        }
        if self.job_attempt.is_some_and(|job| partial.attempt < job) {
            return false;
        }
        let newer = match partial.attempt.cmp(&self.progress.attempt) {
            std::cmp::Ordering::Greater => true,
            std::cmp::Ordering::Equal => partial.revision > self.progress.revision,
            std::cmp::Ordering::Less => false,
        };
        if !newer {
            return false;
        }
        self.waveform = Some(Arc::clone(&partial.data));
        self.progress = WaveformProgress {
            state: WaveformState::Partial,
            coverage: partial.coverage(),
            version: partial.version,
            attempt: partial.attempt,
            revision: partial.revision,
        };
        self.job_attempt = Some(partial.attempt);
        self.legacy_rebuild = false;
        true
    }

    /// The analysis attempt failed or was cancelled. A pending or partial display is cleared and
    /// marked failed; a complete waveform (including a legacy silhouette) stays complete.
    pub(crate) fn fail(&mut self) -> bool {
        self.job_attempt = None;
        if !matches!(
            self.progress.state,
            WaveformState::Pending | WaveformState::Partial
        ) {
            return false;
        }
        self.waveform = None;
        self.progress = WaveformProgress {
            state: WaveformState::Failed,
            coverage: 0.0,
            version: PARTIAL_WAVEFORM_VERSION,
            attempt: self.progress.attempt,
            revision: self.progress.revision,
        };
        self.legacy_rebuild = false;
        true
    }

    /// A new prep attempt was queued for the track after none or a failure.
    pub(crate) fn requeued(&mut self) {
        if matches!(
            self.progress.state,
            WaveformState::None | WaveformState::Failed
        ) {
            self.waveform = None;
            self.progress = WaveformProgress::pending(0, 0);
            self.job_attempt = None;
            self.legacy_rebuild = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_analysis::{WaveformLevel, WaveformPoint};

    fn waveform(points: usize, total: i64) -> Arc<WaveformData> {
        Arc::new(WaveformData::new(
            44_100.0,
            total,
            WaveformLevel {
                samples_per_point: 128,
                points: vec![WaveformPoint::default(); points],
            },
        ))
    }

    fn partial(attempt: u64, revision: u64, points: usize) -> PartialWaveform {
        PartialWaveform {
            version: PARTIAL_WAVEFORM_VERSION,
            attempt,
            revision,
            progress: 0.5,
            data: waveform(points, 128 * 8),
        }
    }

    #[test]
    fn a_new_track_pends_then_fills_and_never_regresses() {
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(None, false, false, true);
        assert_eq!(shown.progress.state, WaveformState::Pending);
        assert!(shown.progress.state.shows_placeholder());
        shown.begin_job(7);
        assert_eq!(shown.progress.attempt, 7);
        assert!(shown.accept_partial(&partial(7, 1, 2)));
        assert_eq!(shown.progress.state, WaveformState::Partial);
        assert_eq!(shown.progress.coverage, 0.25);
        assert!(shown.accept_partial(&partial(7, 2, 4)));
        assert_eq!(shown.progress.coverage, 0.5);
        assert!(!shown.accept_partial(&partial(7, 1, 8)), "stale revision");
        assert!(!shown.accept_partial(&partial(6, 9, 8)), "stale attempt");
        assert!(!shown.accept_partial(&partial(7, 2, 8)), "equal revision");
        assert_eq!(shown.progress.revision, 2);
        assert_eq!(shown.waveform.as_ref().unwrap().levels()[0].points.len(), 4);
        let mut wrong = partial(7, 3, 8);
        wrong.version += 1;
        assert!(!shown.accept_partial(&wrong), "unknown snapshot version");
    }

    #[test]
    fn a_newer_attempt_clears_the_old_prefix_and_keeps_the_new_one() {
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(None, false, false, true);
        shown.begin_job(1);
        assert!(shown.accept_partial(&partial(1, 4, 6)));
        assert_eq!(shown.progress.coverage, 0.75);
        shown.begin_job(2);
        assert_eq!(shown.progress.state, WaveformState::Pending);
        assert_eq!(shown.progress.coverage, 0.0);
        assert!(shown.waveform.is_none());
        assert!(!shown.accept_partial(&partial(1, 5, 7)), "old job ignored");
        assert!(shown.accept_partial(&partial(2, 1, 2)));
        assert_eq!(shown.progress.attempt, 2);
        assert_eq!(shown.progress.revision, 1);
        assert_eq!(shown.progress.coverage, 0.25);
    }

    #[test]
    fn completion_from_the_cache_or_an_empty_track_wins_over_partials() {
        let cached = waveform(8, 128 * 8);
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(Some(&cached), true, true, false);
        assert_eq!(shown.progress.state, WaveformState::Complete);
        assert_eq!(shown.progress.coverage, 1.0);
        shown.begin_job(3);
        assert!(!shown.accept_partial(&partial(3, 1, 1)));
        assert!(Arc::ptr_eq(shown.waveform.as_ref().unwrap(), &cached));

        let mut empty = WaveformDisplay::default();
        empty.show_analysis(None, true, true, false);
        assert_eq!(empty.progress.state, WaveformState::Complete);
        assert!(empty.waveform.is_none());
        assert!(!empty.progress.state.shows_placeholder());
    }

    #[test]
    fn failed_and_none_displays_reject_late_prefixes() {
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(None, false, false, true);
        shown.begin_job(1);
        assert!(shown.accept_partial(&partial(1, 1, 2)));
        assert!(shown.fail());
        assert_eq!(shown.progress.state, WaveformState::Failed);
        assert!(
            !shown.accept_partial(&partial(1, 2, 4)),
            "a late snapshot cannot revive a failed display"
        );
        assert!(!shown.accept_partial(&partial(2, 1, 4)));
        assert_eq!(shown.progress.state, WaveformState::Failed);
        assert!(shown.waveform.is_none());

        let mut none = WaveformDisplay::default();
        assert_eq!(none.progress.state, WaveformState::None);
        assert!(!none.accept_partial(&partial(5, 1, 2)));
        assert_eq!(none.progress.state, WaveformState::None);
        assert!(none.waveform.is_none());
    }

    #[test]
    fn a_legacy_silhouette_fills_in_while_its_format_three_rebuild_runs() {
        let silhouette = waveform(16, 128 * 8);
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(Some(&silhouette), false, false, true);
        assert_eq!(shown.progress.state, WaveformState::Complete);
        shown.begin_job(9);
        assert!(
            shown.accept_partial(&partial(9, 1, 2)),
            "a legacy silhouette being rebuilt accepts the new prefix"
        );
        assert_eq!(shown.progress.state, WaveformState::Partial);
        assert_eq!(shown.waveform.as_ref().unwrap().levels()[0].points.len(), 2);
        assert!(shown.accept_partial(&partial(9, 2, 8)));
        assert_eq!(shown.progress.coverage, 1.0);

        let cached = waveform(8, 128 * 8);
        let mut fresh = WaveformDisplay::default();
        fresh.show_analysis(Some(&cached), true, true, false);
        fresh.begin_job(9);
        assert!(
            !fresh.accept_partial(&partial(9, 1, 2)),
            "a current cached waveform still wins over partials"
        );
    }

    #[test]
    fn failure_and_cancellation_clear_only_a_partial_display() {
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(None, false, false, true);
        shown.begin_job(1);
        shown.accept_partial(&partial(1, 1, 3));
        assert!(shown.fail());
        assert_eq!(shown.progress.state, WaveformState::Failed);
        assert!(shown.waveform.is_none());
        assert_eq!(shown.progress.coverage, 0.0);
        assert!(!shown.progress.state.shows_placeholder());
        assert!(!shown.fail(), "failed already stays failed");

        let cached = waveform(8, 128 * 8);
        shown.show_analysis(Some(&cached), true, true, false);
        assert!(!shown.fail());
        assert_eq!(shown.progress.state, WaveformState::Complete);
        assert!(shown.waveform.is_some());

        let mut requeued = WaveformDisplay::default();
        requeued.show_analysis(None, false, false, true);
        requeued.begin_job(1);
        requeued.fail();
        requeued.requeued();
        assert_eq!(requeued.progress.state, WaveformState::Pending);
        assert_eq!(requeued.progress.attempt, 0);
    }

    #[test]
    fn a_track_switch_with_no_analysis_is_none_not_pending() {
        let mut shown = WaveformDisplay::default();
        shown.show_analysis(None, false, false, true);
        shown.begin_job(1);
        shown.accept_partial(&partial(1, 1, 2));
        // Loading a plain file replaces the slot with a default display.
        let plain = WaveformDisplay::default();
        assert_eq!(plain.progress.state, WaveformState::None);
        assert!(plain.waveform.is_none());
        shown.show_analysis(None, false, false, false);
        assert_eq!(shown.progress.state, WaveformState::None);
    }
}
