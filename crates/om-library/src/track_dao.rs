//! Track table access. Non-owning view of a `Database`: the database must outlive the DAO and the
//! DAO is used from the thread that owns that database.

use crate::database::{Database, Transaction};
use crate::error::{LibraryError, Result};
use crate::track_key::set_key;
use crate::track_record::{grid_bpm, TrackRecord};
use om_analysis::{BeatGridModel, MusicalKey};
use rusqlite::{params, Params, Row};

/// Column list for `SELECT <SELECT_COLUMNS> FROM tracks`; shared with the search engine.
pub const SELECT_COLUMNS: &str =
    "id, path, content_hash, title, artist, album, genre, year, duration_sec, \
     bpm, musical_key, camelot, rating, play_count, date_added_ms, last_played_ms, comment, \
     colour_argb, beat_grid";

/// Row mapper for a row selected with [`SELECT_COLUMNS`].
pub fn read_row(row: &Row<'_>) -> rusqlite::Result<TrackRecord> {
    let colour = row.get::<_, i64>(17)?;
    let grid: Option<String> = row.get(18)?;
    Ok(TrackRecord {
        id: row.get(0)?,
        path: row.get(1)?,
        content_hash: row.get(2)?,
        title: row.get(3)?,
        artist: row.get(4)?,
        album: row.get(5)?,
        genre: row.get(6)?,
        year: row.get(7)?,
        duration_sec: row.get(8)?,
        bpm: row.get(9)?,
        key: row.get(10)?,
        camelot: row.get(11)?,
        rating: row.get(12)?,
        play_count: row.get(13)?,
        date_added_ms: row.get(14)?,
        last_played_ms: row.get(15)?,
        comment: row.get(16)?,
        colour_argb: colour as u32,
        beat_grid: grid.as_deref().and_then(parse_grid),
    })
}

/// Track reads and writes.
pub struct TrackDao<'a> {
    db: &'a Database,
}

impl<'a> TrackDao<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Fails if the path already exists. Fills `date_added_ms` with now when it is 0. A stored
    /// beat grid's tempo becomes the row's BPM.
    pub fn insert(&self, track: &TrackRecord) -> Result<i64> {
        let grid_model = track.beat_grid.as_ref().filter(|g| g.is_valid());
        let grid = grid_model.map(format_grid);
        let bpm = grid_model.and_then(grid_bpm).or(track.bpm);
        self.db.connection().execute(
            "INSERT INTO tracks (path, content_hash, title, artist, album, genre, year, duration_sec, bpm, \
             musical_key, camelot, rating, play_count, date_added_ms, last_played_ms, comment, \
             colour_argb, beat_grid) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18);",
            params![
                track.path,
                track.content_hash,
                track.title,
                track.artist,
                track.album,
                track.genre,
                track.year,
                track.duration_sec,
                bpm,
                track.key,
                track.camelot,
                track.rating,
                track.play_count,
                added_or_now(track),
                track.last_played_ms,
                track.comment,
                i64::from(track.colour_argb),
                grid,
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Insert or refresh by path. File-derived fields are overwritten; id, rating, play count, last
    /// played, date added, colour and the library beat grid are kept. A kept grid supplies the
    /// BPM. Returns the row id.
    pub fn upsert_by_path(&self, track: &TrackRecord) -> Result<i64> {
        let tx = Transaction::begin(self.db)?;
        // A failed lookup propagates before anything is written.
        let id = match self.find_by_path(&track.path)? {
            Some(existing) => {
                let merged = TrackRecord {
                    id: existing.id,
                    ..track.clone()
                };
                self.update(&merged)?;
                existing.id
            }
            None => self.insert(track)?,
        };
        tx.commit()?;
        Ok(id)
    }

    /// Rewrites the file-derived fields of an existing row (by `id`). Column BPM follows a stored
    /// beat grid, kept across scans, rather than the incoming tag value.
    pub fn update(&self, t: &TrackRecord) -> Result<()> {
        let bpm = match t.beat_grid.as_ref().and_then(grid_bpm) {
            Some(bpm) => Some(bpm),
            None => {
                let stored = self.find_by_id(t.id)?;
                stored
                    .and_then(|row| row.beat_grid)
                    .and_then(|grid| grid_bpm(&grid))
                    .or(t.bpm)
            }
        };
        self.run_checked(
            "UPDATE tracks SET content_hash=?2, title=?3, artist=?4, album=?5, genre=?6, year=?7, \
             duration_sec=?8, bpm=?9, musical_key=?10, camelot=?11, comment=?12 WHERE id=?1;",
            params![
                t.id,
                t.content_hash,
                t.title,
                t.artist,
                t.album,
                t.genre,
                t.year,
                t.duration_sec,
                bpm,
                t.key,
                t.camelot,
                t.comment,
            ],
        )
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        self.run_checked("DELETE FROM tracks WHERE id=?1;", params![id])
    }

    pub fn find_by_id(&self, id: i64) -> Result<Option<TrackRecord>> {
        self.first("WHERE id = ?1", params![id])
    }

    pub fn find_by_path(&self, path: &str) -> Result<Option<TrackRecord>> {
        self.first("WHERE path = ?1", params![path])
    }

    /// Every track with this content hash, ordered by id.
    pub fn find_by_content_hash(&self, hash: &str) -> Result<Vec<TrackRecord>> {
        self.query("WHERE content_hash = ?1 ORDER BY id", params![hash])
    }

    /// Every track, ordered by id.
    pub fn all(&self) -> Result<Vec<TrackRecord>> {
        self.query("ORDER BY id", [])
    }

    pub fn count(&self) -> Result<i64> {
        Ok(self
            .db
            .connection()
            .query_row("SELECT COUNT(*) FROM tracks;", [], |row| row.get(0))?)
    }

    /// Narrow writer so analysis does not rewrite whole rows. A stored beat grid keeps its BPM.
    pub fn set_analysis(&self, id: i64, bpm: f64, key: &str, camelot: &str) -> Result<()> {
        let bpm = self.stored_grid_bpm(id)?.unwrap_or(bpm);
        self.run_checked(
            "UPDATE tracks SET bpm=?2, musical_key=?3, camelot=?4 WHERE id=?1;",
            params![id, bpm, key, camelot],
        )
    }

    /// Writes only the values that are set, leaving the rest of the row alone. `COALESCE` keeps an
    /// unset column's value in one atomic statement. A stored beat grid keeps its BPM.
    pub fn update_analysis(
        &self,
        id: i64,
        bpm: Option<f64>,
        key: Option<&MusicalKey>,
    ) -> Result<()> {
        let (name, camelot) = match key {
            Some(k) => {
                let mut scratch = TrackRecord::default();
                set_key(&mut scratch, k);
                (Some(scratch.key), Some(scratch.camelot))
            }
            None => (None, None),
        };
        let bpm = if self.stored_grid_bpm(id)?.is_some() {
            None
        } else {
            bpm
        };
        self.run_checked(
            "UPDATE tracks SET bpm=COALESCE(?2, bpm), musical_key=COALESCE(?3, musical_key), \
             camelot=COALESCE(?4, camelot) WHERE id=?1;",
            params![id, bpm, name, camelot],
        )
    }

    pub fn set_rating(&self, id: i64, rating: i32) -> Result<()> {
        self.run_checked(
            "UPDATE tracks SET rating=?2 WHERE id=?1;",
            params![id, rating],
        )
    }

    /// Writes the fields that are neither file tags nor analysis: colour and library beat grid.
    /// Kept separate from [`Self::update`] so a folder scan never clears imported data. Setting a
    /// grid also stores its tempo in the BPM column; clearing the grid leaves BPM alone.
    pub fn set_colour_and_grid(
        &self,
        id: i64,
        colour_argb: u32,
        beat_grid: Option<&BeatGridModel>,
    ) -> Result<()> {
        let grid_model = beat_grid.filter(|g| g.is_valid());
        let grid = grid_model.map(format_grid);
        let bpm = grid_model.and_then(grid_bpm);
        self.run_checked(
            "UPDATE tracks SET colour_argb=?2, beat_grid=?3, \
             bpm=CASE WHEN ?3 IS NULL THEN bpm ELSE ?4 END WHERE id=?1;",
            params![id, i64::from(colour_argb), grid, bpm],
        )
    }

    fn stored_grid_bpm(&self, id: i64) -> Result<Option<f64>> {
        let grid = self.db.query_optional(
            "SELECT beat_grid FROM tracks WHERE id = ?1;",
            params![id],
            |row| row.get::<_, Option<String>>(0),
        )?;
        Ok(grid
            .flatten()
            .as_deref()
            .and_then(parse_grid)
            .and_then(|grid| grid_bpm(&grid)))
    }

    /// Records one play: appends a `play_history` row and bumps the play count and last-played
    /// time on the track. `deck` is the deck it played on, if known. Atomic; an unknown track
    /// changes nothing.
    pub fn record_play(&self, track_id: i64, deck: Option<u8>, played_ms: i64) -> Result<()> {
        let tx = Transaction::begin(self.db)?;
        self.run_checked(
            "UPDATE tracks SET play_count = play_count + 1, last_played_ms=?2 WHERE id=?1;",
            params![track_id, played_ms],
        )?;
        self.db.connection().execute(
            "INSERT INTO play_history (track_id, played_ms, deck) VALUES (?1, ?2, ?3);",
            params![track_id, played_ms, deck.map(i64::from)],
        )?;
        tx.commit()
    }

    /// The most recent plays across the library, newest first.
    pub fn recent_plays(&self, limit: usize) -> Result<Vec<PlayEntry>> {
        self.db.query_rows(
            "SELECT id, track_id, played_ms, deck FROM play_history \
             ORDER BY played_ms DESC, id DESC LIMIT ?1;",
            params![i64::try_from(limit).unwrap_or(i64::MAX)],
            read_play,
        )
    }

    /// Every recorded play of one track, newest first.
    pub fn plays_for(&self, track_id: i64) -> Result<Vec<PlayEntry>> {
        self.db.query_rows(
            "SELECT id, track_id, played_ms, deck FROM play_history WHERE track_id = ?1 \
             ORDER BY played_ms DESC, id DESC;",
            params![track_id],
            read_play,
        )
    }

    /// Absolute play history, for library import. `record_play` is the playback increment.
    pub fn set_play_stats(
        &self,
        id: i64,
        play_count: i32,
        last_played_ms: Option<i64>,
    ) -> Result<()> {
        self.run_checked(
            "UPDATE tracks SET play_count=?2, last_played_ms=?3 WHERE id=?1;",
            params![id, play_count, last_played_ms],
        )
    }

    fn run_checked(&self, sql: &str, params: impl Params) -> Result<()> {
        let changed = self.db.connection().execute(sql, params)?;
        if changed > 0 {
            Ok(())
        } else {
            Err(LibraryError::NotFound("no such track"))
        }
    }

    fn query(&self, tail: &str, params: impl Params) -> Result<Vec<TrackRecord>> {
        self.db.query_rows(
            &format!("SELECT {SELECT_COLUMNS} FROM tracks {tail};"),
            params,
            read_row,
        )
    }

    fn first(&self, tail: &str, params: impl Params) -> Result<Option<TrackRecord>> {
        Ok(self.query(tail, params)?.into_iter().next())
    }
}

/// One row of `play_history`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayEntry {
    pub id: i64,
    pub track_id: i64,
    pub played_ms: i64,
    /// Deck the track played on, when it was known when the play was recorded.
    pub deck: Option<u8>,
}

fn read_play(row: &Row<'_>) -> rusqlite::Result<PlayEntry> {
    Ok(PlayEntry {
        id: row.get(0)?,
        track_id: row.get(1)?,
        played_ms: row.get(2)?,
        deck: row
            .get::<_, Option<i64>>(3)?
            .and_then(|d| u8::try_from(d).ok()),
    })
}

fn added_or_now(t: &TrackRecord) -> i64 {
    if t.date_added_ms != 0 {
        t.date_added_ms
    } else {
        now_ms()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn format_grid(grid: &BeatGridModel) -> String {
    grid.to_json().to_string()
}

/// A malformed stored grid behaves like no grid instead of failing a whole query.
fn parse_grid(text: &str) -> Option<BeatGridModel> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    BeatGridModel::from_json(&value).filter(BeatGridModel::is_valid)
}
