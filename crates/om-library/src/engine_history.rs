//! Play history: `Database2/hm.db`, the only place Engine DJ records what was played. It adds a
//! play count and a last-played time to the tracks of `m.db`; docs/features/engine-import.md
//! names the sources.

use crate::engine_database::{integer, text, EngineDatabase, Table};
use crate::engine_tracks::TrackIndex;
use crate::import_model::{ImportReport, ImportedTrack};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

/// Caps far above real libraries; they keep a bad file from exhausting memory.
const MAX_TRACKS: usize = 500_000;
const MAX_ENTRIES: usize = 2_000_000;
/// Unix seconds from 2000 to 2100. A player with an unset clock writes 1970.
const PLAUSIBLE_TIMES: Range<i64> = 946_684_800..4_102_444_800;

/// The history keeps its own copy of each track, so only the lasting identity links the two.
const TRACK: Table = Table {
    name: "Track",
    required: &["id", "originDatabaseUuid", "originTrackId"],
};
const ENTRY: Table = Table {
    name: "HistorylistEntity",
    required: &["id", "trackId", "startTime"],
};

#[derive(Default)]
struct Plays {
    count: i32,
    last_ms: Option<i64>,
}

impl Plays {
    fn add(&mut self, start_time: Option<i64>) {
        self.count = self.count.saturating_add(1);
        let played = start_time.filter(|t| PLAUSIBLE_TIMES.contains(t));
        self.last_ms = self.last_ms.max(played.map(|t| t * 1000));
    }
}

/// History is extra: a missing file is silent, an unreadable one is reported and never fails
/// the import of the tracks.
pub fn add_plays(
    database: &Path,
    index: &TrackIndex,
    tracks: &mut [ImportedTrack],
    report: &mut ImportReport,
) {
    let history = database.with_file_name("hm.db");
    if !history.is_file() {
        return;
    }
    match read_plays(&history, index, report) {
        Ok(plays) => apply(&plays, tracks),
        Err(e) => {
            report.errors += 1;
            report.note(format!("the play history was not read: {e}"));
        }
    }
}

fn read_plays(
    path: &Path,
    index: &TrackIndex,
    report: &mut ImportReport,
) -> Result<HashMap<i64, Plays>, crate::error::ImportError> {
    let history = EngineDatabase::open_unversioned(path)?;
    let mut ids = HashMap::new();
    let wanted = TRACK.required;
    let end = history.read(&TRACK, wanted, MAX_TRACKS, |row| {
        let origin = text(row, 1).ok().flatten().zip(integer(row, 2));
        // An empty or "0" origin names no database, so its number could mean any track.
        let origin = origin.filter(|(uuid, _)| !uuid.is_empty() && uuid != "0");
        let found = origin.and_then(|(uuid, id)| index.find(&uuid, id));
        if let Some((entry_id, track_id)) = integer(row, 0).zip(found) {
            ids.insert(entry_id, track_id);
        }
    })?;
    end.note("history Track", report);
    let mut plays: HashMap<i64, Plays> = HashMap::new();
    let mut unknown = 0_usize;
    let end = history.read(&ENTRY, ENTRY.required, MAX_ENTRIES, |row| {
        match integer(row, 1).and_then(|id| ids.get(&id)) {
            Some(track) => plays.entry(*track).or_default().add(integer(row, 2)),
            None => unknown += 1,
        }
    })?;
    end.note(ENTRY.name, report);
    if unknown > 0 {
        report.note(format!(
            "{unknown} plays are of tracks this library does not have"
        ));
    }
    Ok(plays)
}

fn apply(plays: &HashMap<i64, Plays>, tracks: &mut [ImportedTrack]) {
    for track in tracks {
        let id = track.key.parse::<i64>().ok();
        if let Some(found) = id.and_then(|id| plays.get(&id)) {
            track.record.play_count = found.count;
            track.record.last_played_ms = found.last_ms;
        }
    }
}
