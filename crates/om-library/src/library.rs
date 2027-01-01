//! Composition root for the library database: opens, migrates and hands out the DAOs.
//! Threading: a read-write `Library` belongs to one thread. A read-only open (for the UI) needs a
//! writer to have opened and migrated the file first.

use crate::artwork_dao::ArtworkDao;
use crate::cue_dao::CueDao;
use crate::database::{fts5_module_available, Database, OpenMode, Transaction};
use crate::error::{LibraryError, Result};
use crate::migrations::{migrate_with, Migration};
use crate::playlist_dao::PlaylistDao;
use crate::prep_queue_dao::PrepQueueDao;
use crate::queue_position_dao::QueuePositionDao;
use crate::track_dao::TrackDao;
use crate::track_file_dao::TrackFileDao;
use crate::track_stems_dao::TrackStemsDao;
use crate::watch_folder_dao::WatchFolderDao;
use std::sync::Arc;

/// An open library database. DAOs are cheap views created on demand.
pub struct Library {
    db: Arc<Database>,
}

impl Library {
    /// Opens `path` and, for a read-write open, applies `migrations` newer than the schema.
    /// Pass [`crate::core_migrations`] for the library's own schema.
    ///
    /// Fails with [`LibraryError::Fts5Required`] when the schema has the FTS5 triggers but this
    /// SQLite build has no FTS5 (see the migration 7 note in the crate docs).
    pub fn open(path: &str, mode: OpenMode, migrations: &[Migration]) -> Result<Self> {
        let db = Database::open(path, mode)?;
        let fts5_module = fts5_module_available(&db);
        Self::finish_open(db, mode, migrations, fts5_module)
    }

    /// The part of [`Library::open`] after the connection exists. `fts5_module` says whether this
    /// SQLite build has FTS5; tests pass `false` to exercise the no-FTS5 build.
    fn finish_open(
        db: Database,
        mode: OpenMode,
        migrations: &[Migration],
        fts5_module: bool,
    ) -> Result<Self> {
        // Checked before migrating: a no-FTS5 build cannot run the triggers, so refuse early.
        require_fts5_for_schema(&db, fts5_module)?;
        // A read-only connection cannot migrate; the writer already did.
        if mode == OpenMode::ReadWrite {
            migrate_with(&db, migrations, fts5_module)?;
        }
        // Shared only by handles on the owner thread (a Database is Send but not Sync, and Rc would
        // make the Library itself non-Send).
        #[allow(clippy::arc_with_non_send_sync)]
        Ok(Self { db: Arc::new(db) })
    }

    /// Fails when the library can be read but not written (a read-only file or folder, a full
    /// disk), which opening alone does not show.
    pub fn check_writable(&self) -> Result<()> {
        let tx = Transaction::begin(&self.db)?;
        self.db
            .exec("UPDATE history_revision SET revision = revision + 1 WHERE id = 1;")?;
        tx.commit()
    }

    pub fn database(&self) -> &Database {
        &self.db
    }

    /// A second handle on the same connection, for readers that must own their database (the UI
    /// search source and the prep queue views).
    pub fn shared_database(&self) -> Arc<Database> {
        Arc::clone(&self.db)
    }

    pub fn tracks(&self) -> TrackDao<'_> {
        TrackDao::new(&self.db)
    }

    pub fn cues(&self) -> CueDao<'_> {
        CueDao::new(&self.db)
    }

    /// Counts cue writes on this library's connection; cached cue presentation refreshes when it moves.
    pub fn cue_revision(&self) -> u64 {
        self.db.cue_revision()
    }

    pub fn artwork(&self) -> ArtworkDao<'_> {
        ArtworkDao::new(&self.db)
    }

    pub fn playlists(&self) -> PlaylistDao<'_> {
        PlaylistDao::new(&self.db)
    }

    pub fn track_files(&self) -> TrackFileDao<'_> {
        TrackFileDao::new(&self.db)
    }

    pub fn watch_folders(&self) -> WatchFolderDao<'_> {
        WatchFolderDao::new(&self.db)
    }

    pub fn queue_positions(&self) -> QueuePositionDao<'_> {
        QueuePositionDao::new(&self.db)
    }

    pub fn prep_queue(&self) -> PrepQueueDao<'_> {
        PrepQueueDao::new(&self.db)
    }

    pub fn track_stems(&self) -> TrackStemsDao<'_> {
        TrackStemsDao::new(&self.db)
    }
}

/// Refuses a schema whose `tracks` triggers write to `tracks_fts` when this build has no FTS5: every
/// insert, update or delete of a track would fail. A schema without the triggers is fine.
fn require_fts5_for_schema(db: &Database, fts5_module: bool) -> Result<()> {
    if fts5_module {
        return Ok(());
    }
    let has_fts_triggers = db
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'trigger' \
             AND name IN ('tracks_fts_ai', 'tracks_fts_ad', 'tracks_fts_au');",
            [],
            |_| Ok(()),
        )?
        .is_some();
    if has_fts_triggers {
        Err(LibraryError::Fts5Required)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations::{core_migrations, current_schema_version};
    use tempfile::TempDir;

    fn db_path(dir: &TempDir) -> String {
        dir.path()
            .join("library.db")
            .to_str()
            .expect("utf-8 path")
            .to_string()
    }

    #[test]
    fn schema_with_fts_triggers_is_refused_without_fts5() {
        let dir = TempDir::new().expect("temp dir");
        let path = db_path(&dir);
        Library::open(&path, OpenMode::ReadWrite, core_migrations()).expect("create v7");

        let db = Database::open(&path, OpenMode::ReadWrite).expect("raw open");
        let err = Library::finish_open(db, OpenMode::ReadWrite, core_migrations(), false)
            .err()
            .expect("no-FTS5 build must refuse the FTS5 schema");
        assert!(matches!(err, LibraryError::Fts5Required), "got {err:?}");

        let read_only = Database::open(&path, OpenMode::ReadOnly).expect("raw read-only");
        assert!(
            matches!(
                Library::finish_open(read_only, OpenMode::ReadOnly, core_migrations(), false),
                Err(LibraryError::Fts5Required)
            ),
            "read-only opens are refused too"
        );

        let db = Database::open(&path, OpenMode::ReadWrite).expect("raw open");
        Library::finish_open(db, OpenMode::ReadWrite, core_migrations(), true)
            .expect("an FTS5 build opens the same file");
    }

    #[test]
    fn fresh_database_without_fts5_gets_all_non_fts5_steps_and_reads_tracks() {
        let dir = TempDir::new().expect("temp dir");
        let path = db_path(&dir);
        let db = Database::open(&path, OpenMode::ReadWrite).expect("raw open");
        let lib = Library::finish_open(db, OpenMode::ReadWrite, core_migrations(), false)
            .expect("fresh no-FTS5 upgrade");
        let latest = core_migrations().last().expect("steps").version;
        assert_eq!(
            current_schema_version(lib.database()).unwrap(),
            i64::from(latest)
        );
        let has_fts = lib
            .database()
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'tracks_fts';",
                [],
                |_| Ok(()),
            )
            .unwrap()
            .is_some();
        assert!(!has_fts, "FTS5 step is skipped");
        let track = crate::TrackRecord {
            path: "/music/a.wav".into(),
            title: "No FTS".into(),
            colour_argb: 0xffff_0000,
            beat_grid: Some(om_analysis::BeatGridModel::constant(
                120.0, 44_100.0, 0.0, 4,
            )),
            ..Default::default()
        };
        let id = lib.tracks().insert(&track).expect("insert without FTS5");
        let got = lib.tracks().find_by_id(id).expect("read").expect("found");
        assert_eq!(got.title, "No FTS");
        assert_eq!(got.colour_argb, 0xffff_0000);
        assert_eq!(got.bpm, Some(120.0));
        assert!(got.beat_grid.is_some());

        // A later FTS5 build applies the skipped step by version, not only steps above the max.
        drop(lib);
        let db = Database::open(&path, OpenMode::ReadWrite).expect("raw open again");
        let lib = Library::finish_open(db, OpenMode::ReadWrite, core_migrations(), true)
            .expect("FTS5 build upgrades");
        assert_eq!(
            current_schema_version(lib.database()).unwrap(),
            i64::from(latest)
        );
        let has_fts = lib
            .database()
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'tracks_fts';",
                [],
                |_| Ok(()),
            )
            .unwrap()
            .is_some();
        assert!(has_fts, "the skipped FTS5 step applied later");
        assert_eq!(lib.tracks().count().unwrap(), 1);
    }

    #[test]
    fn schema_before_migration_seven_opens_without_fts5() {
        let dir = TempDir::new().expect("temp dir");
        let path = db_path(&dir);
        Library::open(&path, OpenMode::ReadWrite, &core_migrations()[..6]).expect("create v6");

        // Read-only, so this exercises only the check: a read-write open would run migration 7 with
        // the real FTS5 module present.
        let db = Database::open(&path, OpenMode::ReadOnly).expect("raw read-only open");
        Library::finish_open(db, OpenMode::ReadOnly, core_migrations(), false)
            .expect("no FTS triggers, so a no-FTS5 build may open it");
    }
}
