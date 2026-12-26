//! Play history: `Database2/hm.db`, the only place Engine DJ records what was played. It adds a
//! play count and a last-played time to the tracks of `m.db`, and one playlist per session;
//! docs/features/engine-import.md names the sources.

use crate::engine_database::{integer, text, EngineDatabase, Table};
use crate::engine_tracks::{track_key, TrackIndex};
use crate::error::ImportError;
use crate::import_model::{ImportReport, ImportedPlaylist, ImportedTrack};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

/// Caps far above real libraries; they keep a bad file from exhausting memory.
const MAX_TRACKS: usize = 500_000;
const MAX_ENTRIES: usize = 2_000_000;
const MAX_SESSIONS: usize = 20_000;
const FOLDER: &str = "Engine DJ history";
/// Unix seconds from 2000 to 2100. A player with an unset clock writes 1970.
const PLAUSIBLE_TIMES: Range<i64> = 946_684_800..4_102_444_800;

/// The history keeps its own copy of each track, so only the lasting identity links the two.
const TRACK: Table = Table {
    name: "Track",
    required: &["id", "originDatabaseUuid", "originTrackId"],
};
const ENTRY: Table = Table {
    name: "HistorylistEntity",
    required: &["id", "listId", "trackId", "startTime"],
};
/// Only names the sessions, so it may be missing.
const SESSION: Table = Table {
    name: "Historylist",
    required: &["id"],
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

#[derive(Default)]
struct History {
    plays: HashMap<i64, Plays>,
    /// Session id to its `(startTime, entry id, track id)`.
    sessions: BTreeMap<i64, Vec<(i64, i64, i64)>>,
    starts: HashMap<i64, i64>,
}

/// History is extra: a missing file is silent, an unreadable one is reported and never fails
/// the import of the tracks. Returns the folder of sessions, if there are any.
pub fn add_history(
    database: &Path,
    index: &TrackIndex,
    tracks: &mut [ImportedTrack],
    report: &mut ImportReport,
) -> Option<ImportedPlaylist> {
    let path = database.with_file_name("hm.db");
    if !path.is_file() {
        return None;
    }
    match read_history(&path, index, report) {
        Ok(history) => {
            apply(&history.plays, tracks);
            sessions_folder(history)
        }
        Err(e) => {
            report.errors += 1;
            report.note(format!("the play history was not read: {e}"));
            None
        }
    }
}

fn read_history(
    path: &Path,
    index: &TrackIndex,
    report: &mut ImportReport,
) -> Result<History, ImportError> {
    let database = EngineDatabase::open_unversioned(path)?;
    let ids = read_track_ids(&database, index, report)?;
    let mut history = History::default();
    let mut unknown = 0_usize;
    let end = database.read(&ENTRY, ENTRY.required, MAX_ENTRIES, |row| {
        let Some(&track) = integer(row, 2).and_then(|id| ids.get(&id)) else {
            unknown += 1;
            return;
        };
        let start = integer(row, 3);
        history.plays.entry(track).or_default().add(start);
        if let Some((entry, list)) = integer(row, 0).zip(integer(row, 1)) {
            let session = history.sessions.entry(list).or_default();
            session.push((start.unwrap_or(0), entry, track));
        }
    })?;
    end.note(ENTRY.name, report);
    if unknown > 0 {
        report.note(format!(
            "{unknown} plays are of tracks this library does not have"
        ));
    }
    read_session_starts(&database, &mut history);
    Ok(history)
}

/// The history's track ids, mapped to the library's.
fn read_track_ids(
    database: &EngineDatabase,
    index: &TrackIndex,
    report: &mut ImportReport,
) -> Result<HashMap<i64, i64>, ImportError> {
    let mut ids = HashMap::new();
    let end = database.read(&TRACK, TRACK.required, MAX_TRACKS, |row| {
        let origin = text(row, 1).ok().flatten().zip(integer(row, 2));
        // An empty or "0" origin names no database, so its number could mean any track.
        let origin = origin.filter(|(uuid, _)| !uuid.is_empty() && uuid != "0");
        let found = origin.and_then(|(uuid, id)| index.find(&uuid, id));
        if let Some((history_id, track)) = integer(row, 0).zip(found) {
            ids.insert(history_id, track);
        }
    })?;
    end.note("history Track", report);
    Ok(ids)
}

fn read_session_starts(database: &EngineDatabase, history: &mut History) {
    // A missing or damaged table only costs the sessions their date names.
    let _ = database.read(&SESSION, &["id", "startTime"], MAX_SESSIONS, |row| {
        let start = integer(row, 1).filter(|t| PLAUSIBLE_TIMES.contains(t));
        if let Some((id, start)) = integer(row, 0).zip(start) {
            history.starts.insert(id, start);
        }
    });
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

fn sessions_folder(history: History) -> Option<ImportedPlaylist> {
    let starts = history.starts;
    let sessions = history.sessions.into_iter().take(MAX_SESSIONS);
    let children: Vec<ImportedPlaylist> = sessions
        .map(|(id, mut plays)| {
            plays.sort_unstable();
            ImportedPlaylist {
                name: session_name(id, starts.get(&id).copied()),
                track_keys: plays.iter().map(|p| track_key(p.2)).collect(),
                ..ImportedPlaylist::default()
            }
        })
        .collect();
    (!children.is_empty()).then(|| ImportedPlaylist {
        name: FOLDER.to_owned(),
        is_folder: true,
        children,
        ..ImportedPlaylist::default()
    })
}

/// Stable across imports, so importing again adds nothing.
fn session_name(id: i64, start: Option<i64>) -> String {
    let Some(start) = start else {
        return format!("Session {id}");
    };
    let (year, month, day) = civil_date(start.div_euclid(86_400));
    let second = start.rem_euclid(86_400);
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// Gregorian date of a day counted from 1970-01-01 (Howard Hinnant, "chrono-Compatible Low-Level
/// Date Algorithms", public domain).
fn civil_date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_named_by_their_utc_start() {
        assert_eq!(
            session_name(1, Some(946_684_800)),
            "2000-01-01 00:00:00 UTC"
        );
        assert_eq!(
            session_name(1, Some(1_709_251_199)),
            "2024-02-29 23:59:59 UTC"
        );
        assert_eq!(session_name(7, None), "Session 7");
    }
}
