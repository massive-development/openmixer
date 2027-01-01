//! Forward-only schema migrations. The table and column names are kept from the original schema, so databases
//! written by earlier builds open unchanged. Later subsystems append their own entries.

use crate::database::{fts5_module_available, Database, Transaction};
use crate::error::{LibraryError, Result};
use std::path::{Path, PathBuf};

/// One numbered schema step. Versions are strictly increasing and start at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    pub version: i32,
    pub name: &'static str,
    /// One or more statements.
    pub sql: &'static str,
    /// The SQL creates FTS5 objects. On a SQLite build without FTS5 the migration is left
    /// unapplied and retried when an FTS5 build opens the database; later migrations that do not
    /// need FTS5 still apply, and the library searches with LIKE meanwhile.
    pub needs_fts5: bool,
}

const VERSION_TABLE: &str = "CREATE TABLE IF NOT EXISTS schema_version (
 version INTEGER PRIMARY KEY,
 name TEXT NOT NULL,
 applied_at INTEGER NOT NULL);";

const SCHEMA_V1: &str = r#"
CREATE TABLE tracks (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE,
  content_hash TEXT NOT NULL DEFAULT '',
  title TEXT NOT NULL DEFAULT '',
  artist TEXT NOT NULL DEFAULT '',
  album TEXT NOT NULL DEFAULT '',
  genre TEXT NOT NULL DEFAULT '',
  year INTEGER NOT NULL DEFAULT 0,
  duration_sec REAL NOT NULL DEFAULT 0,
  bpm REAL,
  musical_key TEXT NOT NULL DEFAULT '',
  camelot TEXT NOT NULL DEFAULT '',
  rating INTEGER NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
  play_count INTEGER NOT NULL DEFAULT 0,
  date_added_ms INTEGER NOT NULL DEFAULT 0,
  last_played_ms INTEGER,
  comment TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_tracks_hash ON tracks (content_hash);
CREATE INDEX idx_tracks_artist ON tracks (artist);

CREATE TABLE cues (
  id INTEGER PRIMARY KEY,
  track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
  slot INTEGER NOT NULL CHECK (slot >= 0),
  position_frames INTEGER NOT NULL CHECK (position_frames >= 0),
  colour_argb INTEGER NOT NULL DEFAULT 0,
  label TEXT NOT NULL DEFAULT '',
  UNIQUE (track_id, slot)
);

CREATE TABLE loops (
  id INTEGER PRIMARY KEY,
  track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
  slot INTEGER NOT NULL CHECK (slot >= 0),
  start_frames INTEGER NOT NULL CHECK (start_frames >= 0),
  end_frames INTEGER NOT NULL,
  colour_argb INTEGER NOT NULL DEFAULT 0,
  label TEXT NOT NULL DEFAULT '',
  CHECK (end_frames > start_frames),
  UNIQUE (track_id, slot)
);

CREATE TABLE playlists (
  id INTEGER PRIMARY KEY,
  parent_id INTEGER REFERENCES playlists (id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  is_folder INTEGER NOT NULL DEFAULT 0,
  position INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_playlists_parent ON playlists (parent_id, position);

CREATE TABLE playlist_entries (
  id INTEGER PRIMARY KEY,
  playlist_id INTEGER NOT NULL REFERENCES playlists (id) ON DELETE CASCADE,
  track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
  position INTEGER NOT NULL
);
CREATE INDEX idx_entries_playlist ON playlist_entries (playlist_id, position);
CREATE INDEX idx_entries_track ON playlist_entries (track_id);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE track_files (
  track_id INTEGER PRIMARY KEY REFERENCES tracks (id) ON DELETE CASCADE,
  mtime_ms INTEGER NOT NULL,
  size_bytes INTEGER NOT NULL,
  missing INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_track_files_missing ON track_files (missing);

CREATE TABLE watch_folders (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE
);
"#;

const SCHEMA_V3: &str = r#"
CREATE INDEX idx_tracks_bpm ON tracks (bpm);
CREATE INDEX idx_tracks_rating ON tracks (rating);
CREATE INDEX idx_tracks_added ON tracks (date_added_ms);
CREATE INDEX idx_tracks_genre ON tracks (genre);
CREATE INDEX idx_tracks_camelot ON tracks (camelot);
"#;

const SCHEMA_V4: &str = r#"
CREATE TABLE prep_queue (
  id INTEGER PRIMARY KEY,
  track_id INTEGER NOT NULL UNIQUE REFERENCES tracks (id) ON DELETE CASCADE,
  position INTEGER NOT NULL,
  priority INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'queued'
    CHECK (status IN ('queued', 'running', 'done', 'failed', 'cancelled')),
  error TEXT NOT NULL DEFAULT ''
);
CREATE INDEX idx_prep_queue_order ON prep_queue (status, priority DESC, position);
"#;

const SCHEMA_V5: &str = r#"
CREATE TABLE play_history (
  id INTEGER PRIMARY KEY,
  track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
  played_ms INTEGER NOT NULL,
  deck INTEGER
);
CREATE INDEX idx_play_history_track ON play_history (track_id, played_ms);
"#;

const SCHEMA_V6: &str = r#"
CREATE TABLE artwork (
  track_id INTEGER PRIMARY KEY REFERENCES tracks (id) ON DELETE CASCADE,
  mime TEXT NOT NULL,
  width INTEGER,
  height INTEGER,
  data BLOB NOT NULL
);
"#;

/// Free-text search index. External-content FTS5 over the text columns free-text search covers
/// (`title artist album genre comment`), kept in step with `tracks` by triggers. Diacritics are
/// folded (`emile` finds `Émile`); prefixes of 2 and 3 characters are indexed so `*` queries are
/// fast. Existing rows are indexed by the final `rebuild`. Forward-only.
///
/// Caveat: the triggers write to `tracks_fts`, so a SQLite build without FTS5 cannot write to a
/// database that has this migration applied. `Library::open` refuses such a database with
/// `Fts5Required` (see the crate docs). A build without FTS5 still migrates newer steps that do
/// not need FTS5; this step stays unapplied and is retried when an FTS5 build opens the file.
const SCHEMA_V7: &str = r#"
CREATE VIRTUAL TABLE tracks_fts USING fts5(
  title, artist, album, genre, comment,
  content = 'tracks', content_rowid = 'id',
  tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3'
);

CREATE TRIGGER tracks_fts_ai AFTER INSERT ON tracks BEGIN
  INSERT INTO tracks_fts (rowid, title, artist, album, genre, comment)
  VALUES (new.id, new.title, new.artist, new.album, new.genre, new.comment);
END;

CREATE TRIGGER tracks_fts_ad AFTER DELETE ON tracks BEGIN
  INSERT INTO tracks_fts (tracks_fts, rowid, title, artist, album, genre, comment)
  VALUES ('delete', old.id, old.title, old.artist, old.album, old.genre, old.comment);
END;

CREATE TRIGGER tracks_fts_au AFTER UPDATE OF title, artist, album, genre, comment ON tracks BEGIN
  INSERT INTO tracks_fts (tracks_fts, rowid, title, artist, album, genre, comment)
  VALUES ('delete', old.id, old.title, old.artist, old.album, old.genre, old.comment);
  INSERT INTO tracks_fts (rowid, title, artist, album, genre, comment)
  VALUES (new.id, new.title, new.artist, new.album, new.genre, new.comment);
END;

INSERT INTO tracks_fts (tracks_fts) VALUES ('rebuild');
"#;

/// Stem cache index. One row per cached separation of a track; the audio lives in
/// `<data>/stems/<dir>/` and is owned by `om-stems`. Cascade-deleted with the track; the directory
/// is removed by the stem service, not by SQLite.
const SCHEMA_V8: &str = r#"
CREATE TABLE track_stems (
  track_id INTEGER NOT NULL REFERENCES tracks (id) ON DELETE CASCADE,
  sep_id TEXT NOT NULL,
  version INTEGER NOT NULL,
  dir TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  created_ms INTEGER NOT NULL,
  PRIMARY KEY (track_id, sep_id, version)
);
CREATE INDEX idx_track_stems_dir ON track_stems (dir);
"#;

/// Track colour (ARGB, 0 = none) and the optional library beat grid as JSON (`BeatGridModel`).
/// A stored grid is imported or user-corrected and wins over automatic analysis. Existing rows
/// get defaults (no colour, no grid), so older libraries open unchanged.
const SCHEMA_V9: &str = r#"
ALTER TABLE tracks ADD COLUMN colour_argb INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tracks ADD COLUMN beat_grid TEXT;
"#;

const SCHEMA_V10: &str = r#"
CREATE INDEX idx_play_history_recent ON play_history (played_ms DESC, id DESC);
"#;

/// A single-row counter bumped by triggers on `tracks` and `play_history`. The history cache keys
/// off it so track metadata/analysis edits and play changes invalidate, while unrelated writes
/// (playlists, cues, ...) leave the cached history rows alone.
const SCHEMA_V11: &str = r#"
CREATE TABLE history_revision (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  revision INTEGER NOT NULL
);
INSERT INTO history_revision (id, revision) VALUES (1, 0);
CREATE TRIGGER history_revision_tracks_insert AFTER INSERT ON tracks
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER history_revision_tracks_update AFTER UPDATE ON tracks
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER history_revision_tracks_delete AFTER DELETE ON tracks
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER history_revision_plays_insert AFTER INSERT ON play_history
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER history_revision_plays_update AFTER UPDATE ON play_history
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
CREATE TRIGGER history_revision_plays_delete AFTER DELETE ON play_history
BEGIN UPDATE history_revision SET revision = revision + 1 WHERE id = 1; END;
"#;

const SCHEMA_V12: &str = r#"
CREATE TABLE queue_positions (
  playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
  last_track_id INTEGER NOT NULL,
  next_index INTEGER NOT NULL
);
"#;

const SCHEMA_V13: &str = r#"
CREATE TABLE dismissed_cue_suggestions (
  track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
  position_frames INTEGER NOT NULL,
  PRIMARY KEY (track_id, position_frames)
);
"#;

/// Which stored values came from another program (see [`crate::IMPORTED_BPM`]); analysis never
/// replaces those. Rows that were never hashed here, and rows with an imported grid, can only hold
/// imported values, so they are marked.
const SCHEMA_V14: &str = r#"
ALTER TABLE tracks ADD COLUMN imported_fields INTEGER NOT NULL DEFAULT 0;
UPDATE tracks SET imported_fields =
  (CASE WHEN bpm IS NOT NULL THEN 1 ELSE 0 END) |
  (CASE WHEN musical_key != '' OR camelot != '' THEN 2 ELSE 0 END)
  WHERE content_hash = '' OR beat_grid IS NOT NULL;
"#;

/// Indexes matching the case-insensitive ORDER BY of the text columns, so a page of a large
/// library is read in order instead of sorted.
const SCHEMA_V15: &str = r#"
CREATE INDEX idx_tracks_title_nocase ON tracks (title COLLATE NOCASE);
CREATE INDEX idx_tracks_artist_nocase ON tracks (artist COLLATE NOCASE);
CREATE INDEX idx_tracks_album_nocase ON tracks (album COLLATE NOCASE);
CREATE INDEX idx_tracks_genre_nocase ON tracks (genre COLLATE NOCASE);
"#;

/// Offline loudness and true peak from the loudness analyser, for auto gain.
const SCHEMA_V16: &str = r#"
ALTER TABLE tracks ADD COLUMN loudness_lufs REAL;
ALTER TABLE tracks ADD COLUMN true_peak_dbtp REAL;
"#;

const CORE_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "tracks, cues, loops, playlists",
        sql: SCHEMA_V1,
        needs_fts5: false,
    },
    Migration {
        version: 2,
        name: "track file state, watch folders",
        sql: SCHEMA_V2,
        needs_fts5: false,
    },
    Migration {
        version: 3,
        name: "search indexes",
        sql: SCHEMA_V3,
        needs_fts5: false,
    },
    Migration {
        version: 4,
        name: "track prep queue",
        sql: SCHEMA_V4,
        needs_fts5: false,
    },
    Migration {
        version: 5,
        name: "play history",
        sql: SCHEMA_V5,
        needs_fts5: false,
    },
    Migration {
        version: 6,
        name: "track artwork",
        sql: SCHEMA_V6,
        needs_fts5: false,
    },
    Migration {
        version: 7,
        name: "free-text search index (FTS5)",
        sql: SCHEMA_V7,
        needs_fts5: true,
    },
    Migration {
        version: 8,
        name: "track stem cache index",
        sql: SCHEMA_V8,
        needs_fts5: false,
    },
    Migration {
        version: 9,
        name: "track colour and beat grid",
        sql: SCHEMA_V9,
        needs_fts5: false,
    },
    Migration {
        version: 10,
        name: "recent play history index",
        sql: SCHEMA_V10,
        needs_fts5: false,
    },
    Migration {
        version: 11,
        name: "history revision triggers",
        sql: SCHEMA_V11,
        needs_fts5: false,
    },
    Migration {
        version: 12,
        name: "automix queue positions",
        sql: SCHEMA_V12,
        needs_fts5: false,
    },
    Migration {
        version: 13,
        name: "dismissed cue suggestions",
        sql: SCHEMA_V13,
        needs_fts5: false,
    },
    Migration {
        version: 14,
        name: "imported analysis values",
        sql: SCHEMA_V14,
        needs_fts5: false,
    },
    Migration {
        version: 15,
        name: "case-insensitive sort indexes",
        sql: SCHEMA_V15,
        needs_fts5: false,
    },
    Migration {
        version: 16,
        name: "track loudness and true peak",
        sql: SCHEMA_V16,
        needs_fts5: false,
    },
];

/// The library's own migrations, in order.
pub fn core_migrations() -> &'static [Migration] {
    CORE_MIGRATIONS
}

/// Applies every migration not yet applied, each in its own savepoint. Fails if the list is not
/// strictly increasing or the database is newer than the list (no downgrades).
pub fn migrate(db: &Database, migrations: &[Migration]) -> Result<()> {
    migrate_with(db, migrations, fts5_module_available(db))
}

/// [`migrate`] with the SQLite FTS5 availability supplied, so the library open path and tests use
/// the same decision for `needs_fts5` steps.
pub(crate) fn migrate_with(db: &Database, migrations: &[Migration], fts5: bool) -> Result<()> {
    if !is_strictly_increasing(migrations) {
        return Err(LibraryError::Migration(
            "migration versions must be strictly increasing".into(),
        ));
    }
    let current = current_schema_version(db)?;
    if let Some(last) = migrations.last() {
        if current > i64::from(last.version) {
            return Err(LibraryError::Migration(format!(
                "library database is newer than this app (schema {current})"
            )));
        }
    }
    back_up_before(db, migrations, fts5, current)?;
    for m in migrations {
        if migration_applied(db, m.version)? {
            continue;
        }
        if m.needs_fts5 && !fts5 {
            tracing::warn!(
                "SQLite has no FTS5: migration {} ({}) is not applied yet; search uses LIKE",
                m.version,
                m.name
            );
            continue;
        }
        apply(db, m)?;
    }
    Ok(())
}

/// True when this numbered step is recorded in `schema_version`. Later non-FTS5 steps can be
/// applied while an FTS5 step is skipped, so checking the highest version alone is not enough.
fn migration_applied(db: &Database, version: i32) -> Result<bool> {
    Ok(db
        .query_optional(
            "SELECT 1 FROM schema_version WHERE version = ?1;",
            rusqlite::params![version],
            |_| Ok(()),
        )?
        .is_some())
}

/// 0 for a database that has never been migrated.
pub fn current_schema_version(db: &Database) -> Result<i64> {
    db.exec(VERSION_TABLE)?;
    Ok(db.connection().query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_version;",
        [],
        |row| row.get(0),
    )?)
}

fn is_strictly_increasing(list: &[Migration]) -> bool {
    list.windows(2)
        .all(|pair| pair[0].version < pair[1].version)
        && list.first().is_none_or(|m| m.version >= 1)
}

/// Backups kept beside the library file.
const KEPT_BACKUPS: usize = 2;

/// Copies a library that already has a schema to `<file>.v<N>.bak` before an upgrade changes it,
/// so an earlier build can be given back its library. Fails the upgrade when no copy can be made.
fn back_up_before(db: &Database, migrations: &[Migration], fts5: bool, current: i64) -> Result<()> {
    let file = match db.connection().path() {
        Some(path) if !path.is_empty() && current > 0 => PathBuf::from(path),
        _ => return Ok(()),
    };
    let mut pending = false;
    for m in migrations {
        pending |= (fts5 || !m.needs_fts5) && !migration_applied(db, m.version)?;
    }
    if !pending {
        return Ok(());
    }
    let failed = |e: String| LibraryError::Migration(format!("could not back up the library: {e}"));
    let target = sibling(&file, &format!(".v{current}.bak"));
    // Written aside first, so a full disk never destroys an earlier good copy.
    let partial = sibling(&file, ".bak.tmp");
    let _ = std::fs::remove_file(&partial);
    let text = partial
        .to_str()
        .ok_or_else(|| failed("the path is not valid UTF-8".into()))?;
    db.connection()
        .execute("VACUUM INTO ?1;", rusqlite::params![text])
        .map_err(|e| failed(e.to_string()))?;
    std::fs::rename(&partial, &target).map_err(|e| failed(e.to_string()))?;
    prune_backups(&file);
    Ok(())
}

fn sibling(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Removes all but the newest [`KEPT_BACKUPS`]; a copy that cannot be removed stays.
fn prune_backups(file: &Path) {
    let (Some(folder), Some(name)) = (file.parent(), file.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let prefix = format!("{name}.v");
    let mut versions: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name.to_str()?.strip_prefix(&prefix)?.strip_suffix(".bak")?;
            Some((version.parse().ok()?, entry.path()))
        })
        .collect();
    versions.sort_by_key(|(version, _)| std::cmp::Reverse(*version));
    for (_, path) in versions.into_iter().skip(KEPT_BACKUPS) {
        let _ = std::fs::remove_file(path);
    }
}

fn apply(db: &Database, m: &Migration) -> Result<()> {
    let tx = Transaction::begin(db)?;
    // why: another process may have applied it while this one waited for the write lock
    if migration_applied(db, m.version)? {
        return tx.commit();
    }
    db.exec(m.sql).map_err(|e| {
        LibraryError::Migration(format!("migration {} ({}): {e}", m.version, m.name))
    })?;
    db.connection().execute(
        "INSERT INTO schema_version (version, name, applied_at) VALUES (?1, ?2, ?3);",
        rusqlite::params![m.version, m.name, now_ms()],
    )?;
    tx.commit()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::OpenMode;

    fn open(path: &Path) -> Database {
        Database::open(path.to_str().expect("utf-8 path"), OpenMode::ReadWrite).expect("open")
    }

    fn upgrade(db: &Database, to: usize) {
        migrate(db, &CORE_MIGRATIONS[..to]).expect("migrate");
    }

    #[test]
    fn an_upgrade_copies_the_old_library_and_keeps_two_copies() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("library.db");
        let db = open(&file);
        upgrade(&db, 11);
        let baks = || {
            let mut names: Vec<String> = std::fs::read_dir(dir.path())
                .expect("list")
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| n.contains(".bak"))
                .collect();
            names.sort();
            names
        };
        assert!(baks().is_empty(), "a new library has nothing to keep");
        upgrade(&db, 12);
        assert_eq!(baks(), ["library.db.v11.bak"]);
        upgrade(&db, 12);
        assert_eq!(baks(), ["library.db.v11.bak"], "nothing pending, no copy");
        upgrade(&db, 13);
        upgrade(&db, 14);
        assert_eq!(baks(), ["library.db.v12.bak", "library.db.v13.bak"]);
        let old = open(&dir.path().join("library.db.v13.bak"));
        assert_eq!(current_schema_version(&old).expect("version"), 13);
    }

    #[test]
    fn a_step_another_process_applied_is_not_run_again() {
        let dir = tempfile::tempdir().expect("dir");
        let db = open(&dir.path().join("library.db"));
        upgrade(&db, CORE_MIGRATIONS.len());
        // Its ALTER TABLE would fail if it ran twice.
        apply(&db, &CORE_MIGRATIONS[13]).expect("already applied");
    }

    #[test]
    fn values_only_an_import_could_have_written_are_marked() {
        let dir = tempfile::tempdir().expect("dir");
        let db = open(&dir.path().join("library.db"));
        upgrade(&db, 13);
        db.exec(
            "INSERT INTO tracks (path, content_hash, bpm, musical_key) VALUES
             ('/imported', '', 120.0, 'Am'), ('/scanned', 'abc', 124.0, 'Cm');",
        )
        .expect("rows");
        upgrade(&db, 14);
        let flags: Vec<i64> = db
            .query_rows(
                "SELECT imported_fields FROM tracks ORDER BY id;",
                [],
                |row| row.get(0),
            )
            .expect("flags");
        assert_eq!(flags, [3, 0]);
    }
}
