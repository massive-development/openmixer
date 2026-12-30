//! Turns finished analysis payloads into track metadata. Runs on the caller's thread with the
//! caller's `TrackDao`. A stored library beat grid (imported or user-corrected) wins: analysis may
//! fill the key but never overwrites the grid's BPM. Without a stored grid, analysis overwrites.
//! Results whose content hash differs from the row's (the file was replaced while the job ran) are
//! dropped so stale BPM and key never land on the new file.

use crate::error::{LibraryError, Result};
use crate::track_dao::TrackDao;
use om_analysis::{BpmResult, KeyResult, LoudnessResult, MusicalKey};
use std::collections::BTreeMap;

/// What happened to a finished job's results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepOutcome {
    Applied,
    /// The row now holds different content; the caller must queue the track again.
    Stale,
}

fn parse_bpm(results: &BTreeMap<String, String>) -> Option<f64> {
    let parsed = BpmResult::from_json(results.get("bpm")?)?;
    (parsed.bpm > 0.0).then_some(parsed.bpm)
}

fn parse_key(results: &BTreeMap<String, String>) -> Option<MusicalKey> {
    let parsed = KeyResult::from_json(results.get("key")?)?;
    parsed.tonal.then_some(parsed.key)
}

/// Writes the BPM and key found in `results` (analyser id -> JSON). Missing or unusable entries
/// leave the stored value alone. A track that no longer exists is an error. `content_hash` is
/// the hash the job analysed; when the row already has a different non-empty hash the results are
/// stale and nothing is written.
pub fn apply_prep_results(
    tracks: &TrackDao<'_>,
    track_id: i64,
    content_hash: &str,
    results: &BTreeMap<String, String>,
) -> Result<PrepOutcome> {
    let Some(track) = tracks.find_by_id(track_id)? else {
        return Err(LibraryError::NotFound("track no longer exists"));
    };
    if !content_hash.is_empty()
        && !track.content_hash.is_empty()
        && track.content_hash != content_hash
    {
        return Ok(PrepOutcome::Stale);
    }
    if track.content_hash.is_empty() && !content_hash.is_empty() {
        tracks.fill_content_hash(track_id, content_hash)?;
    }
    let bpm = if track.beat_grid.is_some() {
        None
    } else {
        parse_bpm(results)
    };
    let key = parse_key(results);
    let loudness = results
        .get("loudness")
        .and_then(|json| LoudnessResult::from_json(json));
    if bpm.is_none() && key.is_none() && loudness.is_none() {
        return Ok(PrepOutcome::Applied);
    }
    // Narrow writes: a whole-row update would race the scan connection.
    if bpm.is_some() || key.is_some() {
        tracks.update_analysis(track_id, bpm, key.as_ref())?;
    }
    if let Some(l) = loudness {
        tracks.update_loudness(track_id, l.integrated_lufs, l.true_peak_dbtp)?;
    }
    Ok(PrepOutcome::Applied)
}
