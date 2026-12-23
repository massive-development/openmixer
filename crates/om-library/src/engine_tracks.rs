//! The `Track` table: one row per file on the database's drive.

use crate::engine_database::{
    integer, number, text, BadText, EngineDatabase, Table, MAX_TEXT_BYTES,
};
use crate::engine_paths::PathBase;
use crate::error::ImportError;
use crate::import_fields::{clamp_stars, plausible_bpm, plausible_seconds, plausible_year};
use crate::import_model::{ImportReport, ImportedTrack};
use crate::track_record::TrackRecord;
use rusqlite::types::ValueRef;
use rusqlite::Row;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// A cap far above real libraries; keeps a bad file from exhausting memory.
const MAX_TRACKS: usize = 500_000;
/// Ratings run from 0 to 100, and every 20 points are a star.
const POINTS_PER_STAR: i64 = 20;

const TRACK: Table = Table {
    name: "Track",
    required: &["id", "path"],
};
const COLUMNS: [&str; 14] = [
    "id",
    "path",
    "title",
    "artist",
    "album",
    "genre",
    "comment",
    "year",
    "length",
    "bpmAnalyzed",
    "bpm",
    "rating",
    "originDatabaseUuid",
    "originTrackId",
];
const STREAMING_COLUMN: &str = "streamingSource";

/// Finds the track a playlist entry means.
#[derive(Default)]
pub struct TrackIndex {
    ids: BTreeSet<i64>,
    /// A track keeps the database and id it was first added with when it is copied to a drive.
    by_origin: HashMap<String, HashMap<i64, i64>>,
    own_uuid: String,
}

impl TrackIndex {
    /// `Track.id` of the entry's track, `None` when this database does not have it.
    pub fn find(&self, uuid: &str, track_id: i64) -> Option<i64> {
        let by_origin = self.by_origin.get(uuid).and_then(|ids| ids.get(&track_id));
        // "0" was left behind by the update from version 1.
        let is_own = uuid == self.own_uuid || uuid.is_empty() || uuid == "0";
        let own = || (is_own && self.ids.contains(&track_id)).then_some(track_id);
        by_origin.copied().or_else(own)
    }

    fn add(&mut self, id: i64, origin: Option<(String, i64)>) {
        self.ids.insert(id);
        if let Some((uuid, origin_id)) = origin {
            let ids = self.by_origin.entry(uuid).or_default();
            ids.entry(origin_id).or_insert(id);
        }
    }
}

/// What playlists call a track; see [`TrackIndex::find`].
pub fn track_key(id: i64) -> String {
    id.to_string()
}

struct TrackRow {
    id: i64,
    stored_path: String,
    record: TrackRecord,
    origin: Option<(String, i64)>,
}

pub fn read_tracks(
    database: &EngineDatabase,
    library: &Path,
    report: &mut ImportReport,
) -> Result<(Vec<ImportedTrack>, TrackIndex), ImportError> {
    let rows = read_rows(database, report)?;
    let paths: Vec<&str> = rows.iter().map(|r| r.stored_path.as_str()).collect();
    let base = PathBase::find(library, &paths);
    if !base.confirmed {
        report.errors += 1;
        let library = library.display();
        report.note(format!(
            "none of the checked files was found from {library}"
        ));
    }
    let mut index = TrackIndex {
        own_uuid: database.uuid.clone(),
        ..TrackIndex::default()
    };
    let mut tracks = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(path) = base.local_path(&row.stored_path) else {
            report.tracks_skipped += 1;
            report.note(format!("unusable path of track {}", row.id));
            continue;
        };
        index.add(row.id, row.origin);
        tracks.push(ImportedTrack {
            key: track_key(row.id),
            record: TrackRecord { path, ..row.record },
            ..ImportedTrack::default()
        });
    }
    Ok((tracks, index))
}

fn read_rows(
    database: &EngineDatabase,
    report: &mut ImportReport,
) -> Result<Vec<TrackRow>, ImportError> {
    let mut wanted = COLUMNS.to_vec();
    wanted.push(STREAMING_COLUMN);
    let mut rows = Vec::new();
    let end = database.read(&TRACK, &wanted, MAX_TRACKS, |row| {
        let id = integer(row, 0);
        let streaming = id.is_some_and(|id| is_streaming(row, id, report));
        match track_row(row, report) {
            Some(track) if !streaming => rows.push(track),
            _ => report.tracks_skipped += 1,
        }
    })?;
    end.note(TRACK.name, report);
    Ok(rows)
}

/// A non-empty, readable `streamingSource` names a track with no local file. A value that cannot
/// be read could be one too, so it is skipped and counted instead of imported.
fn is_streaming(row: &Row<'_>, id: i64, report: &mut ImportReport) -> bool {
    let usable = match row.get_ref(COLUMNS.len()) {
        Ok(ValueRef::Null) => return false,
        Ok(ValueRef::Text(bytes)) => {
            if bytes.is_empty() {
                return false;
            }
            bytes.len() <= MAX_TEXT_BYTES && std::str::from_utf8(bytes).is_ok()
        }
        _ => false,
    };
    if !usable {
        report.errors += 1;
        report.note(format!("unusable streamingSource of track {id}"));
    }
    true
}

/// `None` without a usable id or path.
fn track_row(row: &Row<'_>, report: &mut ImportReport) -> Option<TrackRow> {
    let id = integer(row, 0)?;
    let stored_path = text(row, 1).ok()??;
    let mut field = |column: usize| {
        let value = text(row, column).unwrap_or_else(|BadText| {
            report.errors += 1;
            report.note(format!("unusable {} of track {id}", COLUMNS[column]));
            None
        });
        value.unwrap_or_default()
    };
    let record = TrackRecord {
        title: field(2),
        artist: field(3),
        album: field(4),
        genre: field(5),
        comment: field(6),
        year: plausible_year(integer(row, 7).unwrap_or(0)),
        duration_sec: number(row, 8).and_then(plausible_seconds).unwrap_or(0.0),
        bpm: bpm(row, 9).or_else(|| bpm(row, 10)),
        rating: clamp_stars(integer(row, 11).unwrap_or(0) / POINTS_PER_STAR),
        ..TrackRecord::default()
    };
    let origin = text(row, 12).ok().flatten().zip(integer(row, 13));
    Some(TrackRow {
        id,
        stored_path,
        record,
        origin,
    })
}

fn bpm(row: &Row<'_>, column: usize) -> Option<f64> {
    number(row, column).and_then(plausible_bpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_find_tracks_by_origin_before_id() {
        let mut index = TrackIndex {
            own_uuid: "own".to_owned(),
            ..TrackIndex::default()
        };
        index.add(1, Some(("desktop".to_owned(), 2)));
        index.add(2, Some(("desktop".to_owned(), 1)));
        index.add(3, None);
        index.add(5, None);
        index.add(6, Some(("own".to_owned(), 5)));
        assert_eq!(index.find("desktop", 1), Some(2));
        assert_eq!(index.find("own", 1), Some(1));
        assert_eq!(index.find("own", 3), Some(3));
        assert_eq!(index.find("0", 3), Some(3));
        assert_eq!(index.find("other", 3), None);
        assert_eq!(index.find("own", 5), Some(6));
        assert_eq!(index.find("own", 4), None);
    }
}
