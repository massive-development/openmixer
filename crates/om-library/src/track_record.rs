//! Plain data for one library track row. Value type; safe to copy between threads.

use om_analysis::BeatGridModel;

/// The BPM a stored grid makes authoritative: its first marker's tempo when the grid is valid.
pub(crate) fn grid_bpm(grid: &BeatGridModel) -> Option<f64> {
    (grid.is_valid() && grid.bpm() > 0.0).then(|| grid.bpm())
}

/// One row of the `tracks` table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackRecord {
    /// 0 until inserted.
    pub id: i64,
    /// Unique; absolute file path.
    pub path: String,
    /// SHA-256 of the file bytes; matches the analysis cache key.
    pub content_hash: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: i32,
    pub duration_sec: f64,
    /// Unset until analysed.
    pub bpm: Option<f64>,
    /// Musical key, for example "Am".
    pub key: String,
    /// Camelot code, for example "8A".
    pub camelot: String,
    /// 0..=5.
    pub rating: i32,
    pub play_count: i32,
    /// 0 on insert means "now".
    pub date_added_ms: i64,
    pub last_played_ms: Option<i64>,
    pub comment: String,
    /// 0 = no colour; otherwise an ARGB colour from the source library.
    pub colour_argb: u32,
    /// The track's library beat grid (imported or user-corrected). When set it wins over the
    /// automatic analysis grid and its BPM is kept when analysis runs.
    pub beat_grid: Option<BeatGridModel>,
    /// Offline EBU R128 integrated loudness, LUFS.
    pub loudness_lufs: Option<f64>,
    /// Offline true peak, dBTP.
    pub true_peak_dbtp: Option<f64>,
}
