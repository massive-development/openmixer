//! Serato library folder (`_Serato_`): tracks from `database V2`, crates from `Subcrates`, cues,
//! saved loops, track colour and beat grid from the tags inside the audio files. Written from
//! public prose descriptions only (ADR 0001); docs/features/serato-import.md names the source of
//! every field.

use crate::error::ImportError;
use crate::import_fields::reject_cue;
use crate::import_model::{
    ImportReport, ImportedBeatGrid, ImportedCue, ImportedLibrary, ImportedTrack,
};
use crate::import_source::ImportSource;
use crate::library_importer::LibraryImporter;
use crate::serato_beatgrid::read_beatgrid;
use crate::serato_crates::read_crates;
use crate::serato_database::{read_database, DatabaseTrack};
use crate::serato_drive::DriveRoot;
use crate::serato_folder::{library_folder, read_database_file};
use crate::serato_markers::read_markers;
use crate::serato_tags::{read_marker_tags, FileMarkers};
use std::path::Path;

pub struct SeratoImporter;

impl LibraryImporter for SeratoImporter {
    fn name(&self) -> &str {
        "Serato library folder"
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
        let folder = library_folder(source.path()).ok_or(ImportError::Format {
            what: "not a Serato library folder",
        })?;
        let tracks = read_database(&read_database_file(&folder)?, report)?;
        let drive = find_drive(&folder, &tracks, report)?;
        out.tracks = read_tracks(tracks, &drive, report);
        out.playlists = read_crates(&folder, report);
        Ok(())
    }
}

fn find_drive(
    folder: &Path,
    tracks: &[DatabaseTrack],
    report: &mut ImportReport,
) -> Result<DriveRoot, ImportError> {
    let folder = std::path::absolute(folder).map_err(|source| ImportError::Io {
        path: folder.to_path_buf(),
        source,
    })?;
    let paths: Vec<&str> = tracks.iter().map(|t| t.relative.as_str()).collect();
    let drive = DriveRoot::find(&folder, &paths);
    if !drive.confirmed {
        report.errors += 1;
        let root = drive.display();
        report.note(format!("none of the checked files is on the drive {root}"));
    }
    Ok(drive)
}

/// Audio files whose cues could not be read, reported once instead of per file.
#[derive(Default)]
struct Unread {
    missing: usize,
    undocumented: usize,
}

fn read_tracks(
    tracks: Vec<DatabaseTrack>,
    drive: &DriveRoot,
    report: &mut ImportReport,
) -> Vec<ImportedTrack> {
    let mut unread = Unread::default();
    let mut out = Vec::with_capacity(tracks.len());
    for DatabaseTrack { relative, record } in tracks {
        let Some(path) = drive.local_path(&relative) else {
            report.tracks_skipped += 1;
            continue;
        };
        let (cues, colour, beat_grid) = read_file_tags(&path, &mut unread, report);
        let mut track = ImportedTrack {
            cues,
            beat_grid,
            key: relative,
            record,
            ..ImportedTrack::default()
        };
        if colour != 0 {
            track.record.colour_argb = colour;
        }
        track.record.path = path;
        out.push(track);
    }
    unread.note(report);
    out
}

fn read_file_tags(
    path: &str,
    unread: &mut Unread,
    report: &mut ImportReport,
) -> (Vec<ImportedCue>, u32, Option<ImportedBeatGrid>) {
    match read_marker_tags(Path::new(path)) {
        FileMarkers::Tags(tags) => {
            let (cues, colour, bad) = read_markers(&tags);
            (0..bad).for_each(|_| reject_cue(report, path));
            let beat_grid = match tags.beat_grid.as_deref() {
                Some(data) => read_beatgrid(data),
                None => None,
            };
            if tags.beat_grid.is_some() && beat_grid.is_none() {
                report.errors += 1;
                report.note(format!("unusable beat grid in {path}"));
            }
            return (cues, colour, beat_grid);
        }
        FileMarkers::Missing => unread.missing += 1,
        FileMarkers::Undocumented => unread.undocumented += 1,
        FileMarkers::Unreadable => {
            report.errors += 1;
            report.note(format!("cannot read the tags of {path}"));
        }
    }
    (Vec::new(), 0, None)
}

impl Unread {
    fn note(&self, report: &mut ImportReport) {
        if self.missing > 0 {
            report.note(format!(
                "{} audio files not found, so no cues",
                self.missing
            ));
        }
        if self.undocumented > 0 {
            let count = self.undocumented;
            report.note(format!("{count} files of a type whose cues cannot be read"));
        }
    }
}
