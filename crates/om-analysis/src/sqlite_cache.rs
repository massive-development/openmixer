//! [`ResultCache`] on SQLite (one table). Use `":memory:"` for tests.
//! The table, columns, primary key and `user_version` are kept stable so existing caches stay valid.
//! The connection sits behind a mutex, so any thread may call it.

use crate::ResultCache;
use om_core::sync::LockExt;
use rusqlite::{params, Connection};
use std::sync::{Mutex, MutexGuard};

/// Value of `PRAGMA user_version` written by this build.
pub const SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS analysis_results (
    content_hash TEXT NOT NULL,
    analyzer TEXT NOT NULL,
    version INTEGER NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (content_hash, analyzer));";

/// Where the cache keeps the BPM result that a newer analyser version replaced. Its grid is what
/// saved cues were placed against, so they can be moved off it later.
pub const PREVIOUS_BPM_ID: &str = "bpm-previous";

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cannot open analysis cache {path}: {source}")]
    Open {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("cannot create analysis cache schema: {0}")]
    Schema(#[source] rusqlite::Error),
}

#[derive(Debug)]
pub struct SqliteResultCache {
    db: Mutex<Connection>,
}

impl SqliteResultCache {
    /// Opens (creating if needed) the cache at `path`. The error says why it failed.
    pub fn open(path: &str) -> Result<Self, CacheError> {
        let db = Connection::open(path).map_err(|source| CacheError::Open {
            path: path.to_owned(),
            source,
        })?;
        // why: a rollback journal with FULL syncing costs several fsyncs per stored result. The
        // cache is derived data (a lost row is recomputed), so WAL with NORMAL syncing is enough.
        // NORMAL goes first so the switch to WAL itself syncs less. The journal_mode pragma
        // returns the resulting mode as a row, so it goes through a query.
        db.pragma_update(None, "synchronous", "NORMAL")
            .map_err(CacheError::Schema)?;
        db.query_row("PRAGMA journal_mode = WAL;", [], |_| Ok(()))
            .map_err(CacheError::Schema)?;
        db.execute_batch(SCHEMA).map_err(CacheError::Schema)?;
        db.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(CacheError::Schema)?;
        Ok(Self { db: Mutex::new(db) })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.db.lock_unpoisoned()
    }
}

impl ResultCache for SqliteResultCache {
    fn find(&self, content_hash: &str, analyzer_id: &str, version: i32) -> Option<String> {
        let db = self.lock();
        let mut statement = db
            .prepare_cached(
                "SELECT payload FROM analysis_results
                 WHERE content_hash = ?1 AND analyzer = ?2 AND version = ?3;",
            )
            .ok()?;
        statement
            .query_row(params![content_hash, analyzer_id, version], |row| {
                row.get::<_, String>(0)
            })
            .ok()
    }

    fn store(&self, content_hash: &str, analyzer_id: &str, version: i32, payload: &str) -> bool {
        let db = self.lock();
        if analyzer_id == "bpm" {
            // Kept before the replace below drops it; the first one kept is the oldest.
            let kept = db.execute(
                "INSERT OR IGNORE INTO analysis_results (content_hash, analyzer, version, payload)
                 SELECT content_hash, ?3, version, payload FROM analysis_results
                 WHERE content_hash = ?1 AND analyzer = 'bpm' AND version < ?2;",
                params![content_hash, version, PREVIOUS_BPM_ID],
            );
            if kept.is_err() {
                return false;
            }
        }
        db.execute(
            "INSERT OR REPLACE INTO analysis_results
             (content_hash, analyzer, version, payload) VALUES (?1, ?2, ?3, ?4);",
            params![content_hash, analyzer_id, version, payload],
        )
        .is_ok()
    }

    fn erase(&self, content_hash: &str) -> usize {
        self.lock()
            .execute(
                "DELETE FROM analysis_results WHERE content_hash = ?1;",
                params![content_hash],
            )
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests;
