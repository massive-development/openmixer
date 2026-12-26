//! Engine DJ library folder (`Engine Library`): tracks and playlists from `Database2/m.db`, play
//! history from `Database2/hm.db`.
//! Written from public prose descriptions only (ADR 0001); docs/features/engine-import.md names
//! the source of every field. Cues, loops, beat grids, keys, the date added and smart lists are not
//! read: no usable description of their encoding was found. The format has no track colour.

use crate::engine_database::EngineDatabase;
use crate::engine_folder::{find_database, library_folder};
use crate::engine_history::add_history;
use crate::engine_playlists::read_playlists;
use crate::engine_tracks::read_tracks;
use crate::error::ImportError;
use crate::import_model::{ImportReport, ImportedLibrary};
use crate::import_source::ImportSource;
use crate::library_importer::LibraryImporter;

pub struct EngineImporter;

impl LibraryImporter for EngineImporter {
    fn name(&self) -> &str {
        "Engine DJ library folder"
    }

    fn recognises(&self, source: &ImportSource) -> bool {
        library_folder(source.path()).is_some()
    }

    fn parse(
        &self,
        source: &ImportSource,
        out: &mut ImportedLibrary,
        report: &mut ImportReport,
    ) -> Result<(), ImportError> {
        let library = library_folder(source.path()).ok_or(ImportError::Format {
            what: "not an Engine DJ library folder",
        })?;
        let path = find_database(&library)?;
        let database = EngineDatabase::open(&path)?;
        // First, so that a damaged library cannot push it out of the capped message list.
        note_unread(&database, report);
        let (mut tracks, index) = read_tracks(&database, &library, report)?;
        out.playlists = read_playlists(&database, &index, report)?;
        out.playlists
            .extend(add_history(&path, &index, &mut tracks, report));
        out.tracks = tracks;
        Ok(())
    }
}

fn note_unread(database: &EngineDatabase, report: &mut ImportReport) {
    // Older databases keep these columns in `Track`. Only their lengths are checked; the blobs
    // themselves are never copied or decompressed.
    let cues = |table| database.count_filled(table, &["quickCues", "loops"]);
    let cues = cues("PerformanceData").max(cues("Track"));
    if cues > 0 {
        report.note(format!("cues and loops of {cues} tracks were not imported"));
    }
    let smart = database.count_rows("Smartlist");
    if smart > 0 {
        report.note(format!("{smart} smart playlists were not imported"));
    }
}
