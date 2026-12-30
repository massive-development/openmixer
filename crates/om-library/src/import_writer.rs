//! Writes an [`ImportedLibrary`] into the database in one transaction, merging by path (see
//! `import_merge`). Any database failure rolls everything back, so a half-imported library never
//! exists. Playlists merge by name under the same parent, so re-importing adds no duplicates.
//! Runs on the thread that owns the `Library`.

use crate::disk_spelling::DiskSpelling;
use crate::error::Result;
use crate::import_cues::import_cues;
use crate::import_grid::build_beat_grid;
use crate::import_merge::merge_track_record;
use crate::import_model::{ImportReport, ImportedLibrary, ImportedPlaylist, ImportedTrack};
use crate::library::Library;
use crate::track_dao::{IMPORTED_BPM, IMPORTED_KEY};
use crate::track_record::TrackRecord;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub struct ImportWriter<'a> {
    library: &'a Library,
    report: &'a mut ImportReport,
    /// Source track key -> local track id, for resolving playlist entries.
    ids_by_key: BTreeMap<String, i64>,
    spelling: DiskSpelling,
}

impl<'a> ImportWriter<'a> {
    pub fn new(library: &'a Library, report: &'a mut ImportReport) -> Self {
        Self {
            library,
            report,
            ids_by_key: BTreeMap::new(),
            spelling: DiskSpelling::default(),
        }
    }

    /// On failure the library is unchanged; counts from this write are dropped and one error is
    /// added to the report.
    pub fn write(&mut self, data: &ImportedLibrary) -> Result<()> {
        let before = self.report.clone();
        match self.write_all(data) {
            Ok(()) => Ok(()),
            Err(e) => {
                *self.report = before;
                self.report.errors += 1;
                self.report.note(e.to_string());
                Err(e)
            }
        }
    }

    fn write_all(&mut self, data: &ImportedLibrary) -> Result<()> {
        // Dropped (rolled back) on any early return below.
        let tx = crate::database::Transaction::begin(self.library.database())?;
        for track in &data.tracks {
            self.write_track(track)?;
        }
        self.write_playlists(&data.playlists, None)?;
        tx.commit()
    }

    fn write_track(&mut self, track: &ImportedTrack) -> Result<()> {
        let mut record = track.record.clone();
        if let Some(imported) = track.beat_grid.as_ref() {
            match build_beat_grid(imported, track.sample_rate) {
                Some(grid) => {
                    // Why: a stored grid wins for playback, so its tempo is the row's BPM too.
                    record.bpm = Some(grid.bpm());
                    record.beat_grid = Some(grid);
                }
                None => {
                    self.report.errors += 1;
                    self.report
                        .note(format!("unusable beat grid in {}", track.record.path));
                }
            }
        }
        // why: the other program may spell an existing file differently from a folder scan
        let disk = self.spelling.of(Path::new(&record.path));
        let disk = disk
            .to_str()
            .map_or_else(|| record.path.clone(), str::to_owned);
        let written = std::mem::replace(&mut record.path, disk);
        let tracks = self.library.tracks();
        // A failed lookup propagates; it must not be read as "new".
        let found = match tracks.find_by_path(&record.path)? {
            Some(found) => Some(found),
            // A row an earlier import stored under the other program's spelling.
            None => tracks.find_by_path(&written)?,
        };
        let id = match found {
            Some(mut existing) => {
                self.update_existing(&mut existing, &record)?;
                self.report.tracks_merged += 1;
                existing.id
            }
            None => {
                let id = tracks.insert(&record)?;
                tracks.mark_imported(id, imported_values(&record))?;
                self.report.tracks_added += 1;
                id
            }
        };
        self.ids_by_key.insert(track.key.clone(), id);
        import_cues(&self.library.cues(), id, track, self.report)
    }

    fn update_existing(&self, local: &mut TrackRecord, imported: &TrackRecord) -> Result<()> {
        let had = imported_values(local);
        if !merge_track_record(local, imported) {
            return Ok(());
        }
        let dao = self.library.tracks();
        // Only what this merge filled: a value the row already had may be its analysis.
        dao.mark_imported(local.id, imported_values(local) & !had)?;
        // update() leaves user data alone, so colour/grid and the rating/play stats go separately.
        dao.update(local)?;
        dao.set_colour_and_grid(local.id, local.colour_argb, local.beat_grid.as_ref())?;
        dao.set_rating(local.id, local.rating)?;
        dao.set_play_stats(local.id, local.play_count, local.last_played_ms)
    }

    fn write_playlists(&mut self, nodes: &[ImportedPlaylist], parent: Option<i64>) -> Result<()> {
        for node in nodes {
            self.write_playlist(node, parent)?;
        }
        Ok(())
    }

    fn write_playlist(&mut self, node: &ImportedPlaylist, parent: Option<i64>) -> Result<()> {
        let playlists = self.library.playlists();
        // Last match wins.
        let existing = playlists
            .children(parent)?
            .into_iter()
            .rfind(|s| s.name == node.name && s.is_folder == node.is_folder);
        let id = match existing {
            Some(sibling) => sibling.id,
            None => {
                let id = playlists.create(&node.name, parent, node.is_folder)?;
                self.report.playlists_created += 1;
                id
            }
        };
        if node.is_folder {
            self.write_playlists(&node.children, Some(id))
        } else {
            self.fill_playlist(id, node)
        }
    }

    fn fill_playlist(&mut self, playlist_id: i64, node: &ImportedPlaylist) -> Result<()> {
        let playlists = self.library.playlists();
        let mut present: BTreeSet<i64> = playlists
            .entries(playlist_id)?
            .iter()
            .map(|e| e.track_id)
            .collect();
        for key in &node.track_keys {
            let Some(&track_id) = self.ids_by_key.get(key) else {
                self.report.entries_skipped += 1;
                continue;
            };
            // Already there from an earlier import.
            if !present.insert(track_id) {
                continue;
            }
            playlists.add_track(playlist_id, track_id, -1)?;
            self.report.entries_added += 1;
        }
        Ok(())
    }
}

/// The mask of the values `record` holds that analysis must keep when an import supplied them.
fn imported_values(record: &TrackRecord) -> i64 {
    let mut fields = 0;
    if record.bpm.is_some() || record.beat_grid.is_some() {
        fields |= IMPORTED_BPM;
    }
    if !record.key.is_empty() || !record.camelot.is_empty() {
        fields |= IMPORTED_KEY;
    }
    fields
}
