//! Import in two steps: read a foreign library with a registered importer, then merge it into the
//! `Library` in one transaction. Reading needs no library, so it can run while others write to it.

use crate::error::Result;
use crate::import_fields::plausible_sample_rate;
use crate::import_model::{ImportReport, ImportedLibrary, ImportedTrack};
use crate::import_source::ImportSource;
use crate::import_writer::ImportWriter;
use crate::library::Library;
use crate::library_importer::LibraryImporterRegistry;
use crate::metadata::file_sample_rate;
use std::path::Path;

/// `path` is a library file, or the folder of a format that keeps its library in one. Fails
/// (library untouched) when it is unreadable, not recognised, or a database write fails.
pub fn import_library_file(
    library: &Library,
    importers: &LibraryImporterRegistry,
    path: &Path,
    report: &mut ImportReport,
) -> Result<()> {
    let data = read_library_file(importers, path, report)?;
    write_library(library, &data, report)
}

/// Parses the library at `path` and looks up what its audio files must tell. Slow on a large
/// library or a slow disk; no database is touched.
pub fn read_library_file(
    importers: &LibraryImporterRegistry,
    path: &Path,
    report: &mut ImportReport,
) -> Result<ImportedLibrary> {
    let source = ImportSource::new(path);
    let Some(importer) = importers.find(&source) else {
        return Err(source.into_error().into());
    };
    let mut data = ImportedLibrary::default();
    importer.parse(&source, &mut data, report)?;
    fill_sample_rates(&mut data.tracks);
    Ok(data)
}

/// Merges what [`read_library_file`] read into `library`, in one transaction.
pub fn write_library(
    library: &Library,
    data: &ImportedLibrary,
    report: &mut ImportReport,
) -> Result<()> {
    ImportWriter::new(library, report).write(data)
}

/// Why: cues are stored in the file's own frames, and most formats give only seconds. A file that
/// cannot be read stays at 0 (unknown).
fn fill_sample_rates(tracks: &mut [ImportedTrack]) {
    for track in tracks {
        if plausible_sample_rate(track.sample_rate).is_none() {
            track.sample_rate = 0.0;
        }
        if track.sample_rate == 0.0 && (!track.cues.is_empty() || track.beat_grid.is_some()) {
            track.sample_rate = file_sample_rate(Path::new(&track.record.path)).unwrap_or(0.0);
        }
    }
}
