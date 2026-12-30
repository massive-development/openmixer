//! Library database: SQLite schema and migrations, track/cue/playlist/watch-folder DAOs, and the
//! track record and key helpers. Metadata readers, folder ingest and watch folders, search and
//! filter, library import (iTunes, Rekordbox, Traktor, VirtualDJ, Serato, Engine DJ), and the track prep queue.
//!
//! Threading: one writer per database file. A `Database` is used by one thread at a time; the UI
//! opens its own read-only connection to the same file (WAL lets it read while the writer commits).
//! A writable file database runs in WAL mode with `synchronous=NORMAL`: a power loss can lose the
//! last commits (a rescan recovers them), an application crash loses nothing.
//!
//! ## Free-text search and FTS5 (migration 7)
//!
//! Free text (a term with no field, such as `moby` or `"deep house"`) matches when a text column
//! (title, artist, album, genre, comment) contains it as a substring, so `ove` finds `Love` and
//! `echno` finds `Techno`. With FTS5 it also matches the `tracks_fts` index, which folds diacritics
//! and matches token prefixes, so `emile` finds `Émile`. The two are OR-ed; negation covers both.
//! Field filters (`artist:`, `genre:`) keep their own LIKE predicates. Without FTS5 only the
//! substring branch runs.
//!
//! **Caveat for FTS5 databases.** Migration 7 adds triggers on `tracks` that write to `tracks_fts`.
//! A build of SQLite without FTS5 cannot run those triggers, so every insert, update or delete of a
//! track fails on it. Such a build therefore refuses to open a database that has the triggers
//! ([`LibraryError::Fts5Required`]), for read-only opens too, rather than failing later on a write.
//! Migration 7 is skipped on a no-FTS5 build, while later migrations that do not need FTS5 still
//! apply, so a fresh no-FTS5 library has every column and works with LIKE search; opening it again
//! with an FTS5 build applies the skipped index step. Use a build with FTS5 (the bundled SQLite has
//! it) for any library a no-FTS5 build might open.

#![forbid(unsafe_code)]

mod artwork_dao;
mod base64_text;
mod cue_dao;
mod cue_follow;
mod database;
mod disk_spelling;
mod engine_database;
mod engine_folder;
mod engine_history;
mod engine_importer;
mod engine_paths;
mod engine_playlists;
mod engine_snapshot;
mod engine_tracks;
mod error;
mod file_lock;
mod file_url;
mod import_cues;
mod import_fields;
mod import_grid;
mod import_merge;
mod import_model;
mod import_source;
mod import_writer;
mod ingest;
mod itunes_importer;
mod lenient;
mod library;
mod library_drive;
mod library_import;
mod library_importer;
mod metadata;
mod migrations;
mod ordered_list;
mod playlist_dao;
mod playlist_tree;
mod plist_reader;
mod prep_queue;
mod prep_queue_dao;
mod prep_results;
mod queue_position_dao;
mod rekordbox_importer;
mod search_compiler;
mod search_engine;
mod search_fields;
mod search_keys;
mod search_parser;
mod search_query;
mod serato_beatgrid;
mod serato_crates;
mod serato_database;
mod serato_drive;
mod serato_folder;
mod serato_importer;
mod serato_markers;
mod serato_records;
mod serato_tags;
mod track_dao;
mod track_file_dao;
mod track_key;
mod track_record;
mod track_stems_dao;
mod traktor_cues;
mod traktor_grid;
mod traktor_importer;
mod traktor_playlists;
mod virtualdj_importer;
mod virtualdj_pois;
mod watch_folder_dao;
mod watch_folders;
mod xml;

pub use artwork_dao::{image_size, ArtworkDao, ArtworkRecord, MAX_ARTWORK_BYTES};
pub use cue_dao::{CueDao, CuePoint, SavedLoop, MAIN_CUE_SLOT};
pub use cue_follow::follow_grid;
pub use database::{Database, LibraryCapabilities, OpenMode, Transaction};
pub use engine_importer::EngineImporter;
pub use error::{ImportError, LibraryError, Result};
pub use file_lock::FileLock;
pub use file_url::file_url_to_path;
pub use import_cues::{import_cues, ASSUMED_SAMPLE_RATE, FIRST_MEMORY_SLOT};
pub use import_merge::merge_track_record;
pub use import_model::{
    CueKind, ImportReport, ImportedBeatGrid, ImportedBeatMarker, ImportedCue, ImportedLibrary,
    ImportedPlaylist, ImportedTrack,
};
pub use import_source::ImportSource;
pub use import_writer::ImportWriter;
pub use ingest::{IngestSummary, Ingestor, ScanFailures, MAX_SCAN_PROBLEMS};
pub use itunes_importer::ItunesImporter;
pub use library::Library;
pub use library_import::{import_library_file, read_library_file, write_library};
pub use library_importer::{LibraryImporter, LibraryImporterRegistry};
pub use metadata::{
    Artwork, LoftyMetadataReader, MetadataReader, MetadataReaderRegistry, TrackMetadata,
};
pub use migrations::{core_migrations, current_schema_version, migrate, Migration};
pub use ordered_list::OrderedList;
pub use playlist_dao::{Playlist, PlaylistDao, PlaylistEntry};
pub use plist_reader::PlistDict;
pub use prep_queue::{ErrorHandler, Observer, PrepOptions, PrepQueue, SourceFactory};
pub use prep_queue_dao::{PrepEntry, PrepQueueDao, PrepStatus};
pub use prep_results::{apply_prep_results, PrepOutcome};
pub use queue_position_dao::{QueuePosition, QueuePositionDao};
pub use rekordbox_importer::RekordboxImporter;
pub use search_compiler::{compile_search, like_pattern, CompileContext, CompiledSearch};
pub use search_engine::SearchEngine;
pub use search_fields::{free_text_columns, FieldKind, SearchField, SearchFieldRegistry};
pub use search_keys::key_camelot_codes;
pub use search_parser::{parse_query, ParsedQuery};
pub use search_query::{FilterTerm, SearchQuery, SearchValue, SqlFragment};
pub use serato_importer::SeratoImporter;
pub use track_dao::{
    read_row, HistoryRevision, PlayEntry, PlayedTrack, TrackDao, IMPORTED_BPM, IMPORTED_KEY,
    SELECT_COLUMNS,
};
pub use track_file_dao::{TrackFileDao, TrackFileEntry, TrackFileState};
pub use track_key::{normalise_key, set_key};
pub use track_record::TrackRecord;
pub use track_stems_dao::{TrackStemsDao, TrackStemsRecord};
pub use traktor_importer::TraktorImporter;
pub use virtualdj_importer::VirtualDjImporter;
pub use watch_folder_dao::WatchFolderDao;
pub use watch_folders::{
    Clock, ErrorCallback, ScanDoneCallback, WatchBackend, WatchCallback, WatchErrorCallback,
    WatchFolderOptions, WatchFolders,
};
pub use xml::{parse_xml, read_xml_file, XmlElement};
