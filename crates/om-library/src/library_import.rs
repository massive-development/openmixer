//! One-call import: parse a foreign library XML with a registered importer and merge it into the
//! `Library` in one transaction.

use crate::error::{ImportError, Result};
use crate::import_model::{ImportReport, ImportedLibrary, ImportedTrack};
use crate::import_writer::ImportWriter;
use crate::library::Library;
use crate::library_importer::LibraryImporterRegistry;
use crate::metadata::file_sample_rate;
use crate::xml::read_xml_file;
use std::path::Path;

/// Fails (library untouched) when the file is unreadable, not recognised, or a database write
/// fails.
pub fn import_library_file(
    library: &Library,
    importers: &LibraryImporterRegistry,
    xml_file: &Path,
    report: &mut ImportReport,
) -> Result<()> {
    let root = read_xml_file(xml_file)?;
    let importer = importers
        .find(&root)
        .ok_or_else(|| ImportError::Unrecognised {
            file: xml_file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        })?;
    let mut data = ImportedLibrary::default();
    importer.parse(&root, &mut data, report)?;
    // Before the write, so slow disks do not hold the transaction open.
    fill_sample_rates(&mut data.tracks);
    ImportWriter::new(library, report).write(&data)
}

/// Why: cues are stored in the file's own frames, and most formats give only seconds. A file that
/// cannot be read stays at 0 (unknown).
fn fill_sample_rates(tracks: &mut [ImportedTrack]) {
    for track in tracks {
        if track.sample_rate <= 0.0 && !track.cues.is_empty() {
            track.sample_rate = file_sample_rate(Path::new(&track.record.path)).unwrap_or(0.0);
        }
    }
}
