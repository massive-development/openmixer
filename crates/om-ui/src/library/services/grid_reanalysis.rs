//! Tracks whose only cached beat grid is from the old analyser version: finds them, re-analyses
//! them in bulk, and moves their saved cues and loops once the new grid exists.

use super::{stored_grid, track_hash, LibraryEvent, LibraryServices};
use om_analysis::{BpmResult, LEGACY_BPM_VERSION, PREVIOUS_BPM_ID};
use om_library::{follow_grid, LibraryError, TrackRecord};
use std::path::Path;

/// Cache entry recording that the cues have been moved off the old grid.
const FOLLOWED: &str = "bpm-grid-followed";

/// What one bulk request did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GridReanalysis {
    /// Tracks queued for analysis; their cues move when it finishes.
    pub queued: usize,
    /// Cues and loops moved at once, for tracks already analysed again.
    pub moved: usize,
}

impl LibraryServices {
    /// Queues every track whose grid is still the old version, and moves the cues of those already
    /// analysed again. Fails with [`LibraryError::Busy`] while an import writes.
    pub fn reanalyse_old_grids(&mut self) -> Result<GridReanalysis, LibraryError> {
        if self.writes_held() {
            return Err(LibraryError::Busy);
        }
        let mut done = GridReanalysis::default();
        for track in self.library.tracks().all()? {
            if !self.on_old_grid(&track) {
                continue;
            }
            if self.cached_analysis(&track, "bpm").is_some() {
                done.moved += self.follow_old_grid(track.id)?;
            } else if Path::new(&track.path).is_file() {
                self.analyse(track.id, false)?;
                done.queued += 1;
            }
        }
        Ok(done)
    }

    /// Whether the cache still holds an old grid this track's cues have not been moved off. A
    /// stored library grid wins over analysis, so such a track never counts.
    pub fn on_old_grid(&self, track: &TrackRecord) -> bool {
        let Some(cache) = self.cache.as_ref() else {
            return false;
        };
        if stored_grid(track).is_some() || !self.has_newer_bpm_analyzer() {
            return false;
        }
        let hash = track_hash(track);
        !hash.is_empty()
            && self.old_grid(&hash).is_some()
            && cache.find(&hash, FOLLOWED, LEGACY_BPM_VERSION).is_none()
    }

    /// The version 1 result, still in place or set aside when the current one replaced it.
    fn old_grid(&self, hash: &str) -> Option<String> {
        let cache = self.cache.as_ref()?;
        cache
            .find(hash, "bpm", LEGACY_BPM_VERSION)
            .or_else(|| cache.find(hash, PREVIOUS_BPM_ID, LEGACY_BPM_VERSION))
    }

    fn has_newer_bpm_analyzer(&self) -> bool {
        self.analyzers
            .find("bpm")
            .is_some_and(|a| a.version() > LEGACY_BPM_VERSION)
    }

    /// Moves the cues and loops of `track_id` (and of its duplicates, which share the cached grids)
    /// from the old grid to the current one, once. Does nothing until the current analysis exists.
    /// Returns how many moved and tells subscribers which tracks changed.
    pub fn follow_old_grid(&mut self, track_id: i64) -> Result<usize, LibraryError> {
        let Some(track) = self.library.tracks().find_by_id(track_id)? else {
            return Ok(0);
        };
        if !self.on_old_grid(&track) {
            return Ok(0);
        }
        let hash = track_hash(&track);
        let Some(current) = self
            .cached(&hash, "bpm")
            .and_then(|json| BpmResult::from_json(&json))
        else {
            return Ok(0);
        };
        let Some(old) = self
            .old_grid(&hash)
            .and_then(|json| BpmResult::from_json(&json))
        else {
            return Ok(0);
        };
        let mut total = 0;
        for duplicate in self.same_content(&track)? {
            if stored_grid(&duplicate).is_some() {
                continue;
            }
            let moved = follow_grid(&self.library, duplicate.id, &old.grid, &current.grid)?;
            if moved > 0 {
                total += moved;
                self.broadcast(&LibraryEvent::CuesMoved(duplicate.id));
            }
        }
        if let Some(cache) = self.cache.as_ref() {
            if !cache.store(&hash, FOLLOWED, LEGACY_BPM_VERSION, "{}") {
                self.report("could not record that the cues followed the new beat grid");
            }
        }
        Ok(total)
    }

    fn same_content(&self, track: &TrackRecord) -> Result<Vec<TrackRecord>, LibraryError> {
        if track.content_hash.is_empty() {
            return Ok(vec![track.clone()]);
        }
        self.library
            .tracks()
            .find_by_content_hash(&track.content_hash)
    }
}

#[cfg(test)]
mod tests;
