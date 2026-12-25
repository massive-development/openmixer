//! Where automix stopped in each playlist, so a restart or a change of source carries on there.

use crate::database::Database;
use crate::error::Result;
use rusqlite::params;

/// The last track picked from a playlist and the index after it (used when the track has gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuePosition {
    pub last_track_id: i64,
    pub next_index: i64,
}

pub struct QueuePositionDao<'a> {
    db: &'a Database,
}

impl<'a> QueuePositionDao<'a> {
    pub(crate) fn new(db: &'a Database) -> Self {
        Self { db }
    }

    pub fn find(&self, playlist_id: i64) -> Result<Option<QueuePosition>> {
        self.db.query_optional(
            "SELECT last_track_id, next_index FROM queue_positions WHERE playlist_id=?1;",
            params![playlist_id],
            |row| {
                Ok(QueuePosition {
                    last_track_id: row.get(0)?,
                    next_index: row.get(1)?,
                })
            },
        )
    }

    pub fn save(&self, playlist_id: i64, at: QueuePosition) -> Result<()> {
        self.db.connection().execute(
            "INSERT INTO queue_positions (playlist_id, last_track_id, next_index) \
             VALUES (?1, ?2, ?3) ON CONFLICT(playlist_id) DO UPDATE SET \
             last_track_id=excluded.last_track_id, next_index=excluded.next_index;",
            params![playlist_id, at.last_track_id, at.next_index],
        )?;
        Ok(())
    }
}
