//! Hotcues, the main cue and saved loops per track. Positions are engine frames (same unit as the
//! deck's hotcue bank). Non-owning view of a `Database`; use from the thread that owns it.

use crate::database::Database;
use crate::error::{LibraryError, Result};
use rusqlite::params;

/// Reserved cue-table slot for a track's main cue; outside the hotcue and memory-cue ranges.
pub const MAIN_CUE_SLOT: i32 = i32::MAX;

/// A hotcue: one slot of a track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CuePoint {
    pub track_id: i64,
    /// Hotcue index, 0-based.
    pub slot: i32,
    pub position_frames: i64,
    pub colour_argb: u32,
    pub label: String,
}

/// A saved loop: one slot of a track. `end_frames` must be greater than `start_frames`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedLoop {
    pub track_id: i64,
    pub slot: i32,
    pub start_frames: i64,
    pub end_frames: i64,
    pub colour_argb: u32,
    pub label: String,
}

/// Hotcue and loop reads and writes.
pub struct CueDao<'a> {
    db: &'a Database,
}

fn reject_reserved_slot(slot: i32) -> Result<()> {
    if slot == MAIN_CUE_SLOT {
        Err(LibraryError::Rejected("reserved main cue slot"))
    } else {
        Ok(())
    }
}

impl<'a> CueDao<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Inserts or replaces a hotcue or memory cue in (track_id, slot). Fails for an unknown track
    /// or the reserved main-cue slot.
    pub fn set_cue(&self, cue: &CuePoint) -> Result<()> {
        reject_reserved_slot(cue.slot)?;
        self.write_cue(cue)
    }

    /// Deletes a hotcue or memory cue. Fails for the reserved main-cue slot.
    pub fn clear_cue(&self, track_id: i64, slot: i32) -> Result<()> {
        reject_reserved_slot(slot)?;
        self.delete_slot(track_id, slot)
    }

    /// Stores the track's main cue at the reserved slot, keeping any existing row's colour and label.
    pub fn set_main_cue(&self, track_id: i64, position_frames: i64) -> Result<()> {
        let existing = self
            .cues(track_id)?
            .into_iter()
            .find(|c| c.slot == MAIN_CUE_SLOT);
        let (colour_argb, label) = existing
            .map(|c| (c.colour_argb, c.label))
            .unwrap_or_default();
        self.write_cue(&CuePoint {
            track_id,
            slot: MAIN_CUE_SLOT,
            position_frames,
            colour_argb,
            label,
        })
    }

    /// Deletes the track's main cue row, if any.
    pub fn clear_main_cue(&self, track_id: i64) -> Result<()> {
        self.delete_slot(track_id, MAIN_CUE_SLOT)
    }

    fn write_cue(&self, cue: &CuePoint) -> Result<()> {
        self.db.connection().execute(
            "INSERT OR REPLACE INTO cues (track_id, slot, position_frames, colour_argb, label) \
             VALUES (?1,?2,?3,?4,?5);",
            params![
                cue.track_id,
                cue.slot,
                cue.position_frames,
                i64::from(cue.colour_argb),
                cue.label,
            ],
        )?;
        self.db.cue_written();
        Ok(())
    }

    fn delete_slot(&self, track_id: i64, slot: i32) -> Result<()> {
        self.db.connection().execute(
            "DELETE FROM cues WHERE track_id=?1 AND slot=?2;",
            params![track_id, slot],
        )?;
        self.db.cue_written();
        Ok(())
    }

    /// The track's cues (hotcues and memory cues; the main cue, when set, is the row at
    /// [`MAIN_CUE_SLOT`]), ordered by slot.
    pub fn cues(&self, track_id: i64) -> Result<Vec<CuePoint>> {
        self.db.query_rows(
            "SELECT slot, position_frames, colour_argb, label FROM cues WHERE track_id=?1 ORDER BY slot;",
            params![track_id],
            |row| {
                Ok(CuePoint {
                    track_id,
                    slot: row.get(0)?,
                    position_frames: row.get(1)?,
                    colour_argb: row.get::<_, i64>(2)? as u32,
                    label: row.get(3)?,
                })
            },
        )
    }

    /// Remembers that the user turned down a suggested cue at this position.
    pub fn dismiss_suggestion(&self, track_id: i64, position_frames: i64) -> Result<()> {
        self.db.connection().execute(
            "INSERT OR IGNORE INTO dismissed_cue_suggestions (track_id, position_frames) \
             VALUES (?1,?2);",
            params![track_id, position_frames],
        )?;
        // Cached cue presentation (suggestions included) refreshes on this count.
        self.db.cue_written();
        Ok(())
    }

    /// Positions of the track's dismissed suggestions, ascending.
    pub fn dismissed_suggestions(&self, track_id: i64) -> Result<Vec<i64>> {
        self.db.query_rows(
            "SELECT position_frames FROM dismissed_cue_suggestions WHERE track_id=?1 \
             ORDER BY position_frames;",
            params![track_id],
            |row| row.get(0),
        )
    }

    /// Inserts or replaces the loop in (track_id, slot). Fails for an unknown track or an inverted
    /// range.
    pub fn set_loop(&self, l: &SavedLoop) -> Result<()> {
        self.db.connection().execute(
            "INSERT OR REPLACE INTO loops (track_id, slot, start_frames, end_frames, colour_argb, label) \
             VALUES (?1,?2,?3,?4,?5,?6);",
            params![
                l.track_id,
                l.slot,
                l.start_frames,
                l.end_frames,
                i64::from(l.colour_argb),
                l.label,
            ],
        )?;
        Ok(())
    }

    pub fn clear_loop(&self, track_id: i64, slot: i32) -> Result<()> {
        self.db.connection().execute(
            "DELETE FROM loops WHERE track_id=?1 AND slot=?2;",
            params![track_id, slot],
        )?;
        Ok(())
    }

    /// The track's saved loops, ordered by slot.
    pub fn loops(&self, track_id: i64) -> Result<Vec<SavedLoop>> {
        self.db.query_rows(
            "SELECT slot, start_frames, end_frames, colour_argb, label FROM loops \
             WHERE track_id=?1 ORDER BY slot;",
            params![track_id],
            |row| {
                Ok(SavedLoop {
                    track_id,
                    slot: row.get(0)?,
                    start_frames: row.get(1)?,
                    end_frames: row.get(2)?,
                    colour_argb: row.get::<_, i64>(3)? as u32,
                    label: row.get(4)?,
                })
            },
        )
    }
}
