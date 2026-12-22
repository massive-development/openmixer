//! VirtualDJ `database.xml` (`VirtualDJ_Database`): `Song` tracks here, their cues and loops in
//! `virtualdj_pois`. Playlists live in other files and are not part of this document. Written from
//! the public VirtualDJ wiki and community format notes only (ADR 0001).

use crate::error::ImportError;
use crate::file_url::local_path;
use crate::import_fields::{
    clamp_stars, count, duration, integer, number, plausible_bpm, plausible_year, unix_ms,
};
use crate::import_model::{ImportReport, ImportedLibrary, ImportedTrack};
use crate::import_source::ImportSource;
use crate::library_importer::LibraryImporter;
use crate::track_key::normalise_key;
use crate::track_record::TrackRecord;
use crate::virtualdj_pois::read_pois;
use crate::xml::XmlElement;

const SECONDS_PER_MINUTE: f64 = 60.0;

pub struct VirtualDjImporter;

impl LibraryImporter for VirtualDjImporter {
    fn name(&self) -> &str {
        "VirtualDJ database.xml"
    }

    fn recognises(&self, source: &ImportSource) -> bool {
        source
            .xml()
            .is_some_and(|r| r.has_tag_name("VirtualDJ_Database"))
    }

    fn parse(
        &self,
        source: &ImportSource,
        out: &mut ImportedLibrary,
        report: &mut ImportReport,
    ) -> Result<(), ImportError> {
        let root = source.require_xml()?;
        for song in root.children_named("Song") {
            read_song(song, out, report);
        }
        Ok(())
    }
}

fn read_song(song: &XmlElement, out: &mut ImportedLibrary, report: &mut ImportReport) {
    let source = song.string_attribute("FilePath");
    let Some(path) = local_path(&source) else {
        report.tracks_skipped += 1;
        report.note(format!("skipped track {source}: not a local file path"));
        return;
    };
    let mut track = ImportedTrack {
        key: source,
        ..ImportedTrack::default()
    };
    track.record.path = path;
    fill_record(song, &mut track.record);
    track.cues = read_pois(song, &track.record, report);
    out.tracks.push(track);
}

fn fill_record(song: &XmlElement, r: &mut TrackRecord) {
    if let Some(tags) = song.child_by_name("Tags") {
        fill_tags(tags, r);
    }
    if let Some(infos) = song.child_by_name("Infos") {
        fill_infos(infos, r);
    }
    if let Some(comment) = song.child_by_name("Comment") {
        r.comment = comment.all_text().trim().to_owned();
    }
    let scan = song.child_by_name("Scan");
    if r.key.trim().is_empty() {
        r.key = scan.map(|s| s.string_attribute("Key")).unwrap_or_default();
    }
    r.bpm = scan
        .and_then(bpm_of)
        .or_else(|| song.child_by_name("Tags").and_then(bpm_of));
    normalise_key(r);
}

fn fill_tags(tags: &XmlElement, r: &mut TrackRecord) {
    r.title = tags.string_attribute("Title");
    r.artist = tags.string_attribute("Author");
    r.album = tags.string_attribute("Album");
    r.genre = tags.string_attribute("Genre");
    r.key = tags.string_attribute("Key");
    r.year = plausible_year(integer(tags, "Year").unwrap_or(0));
    r.rating = clamp_stars(integer(tags, "Stars").unwrap_or(0));
}

fn fill_infos(infos: &XmlElement, r: &mut TrackRecord) {
    r.duration_sec = duration(infos, "SongLength");
    r.play_count = count(infos, "PlayCount");
    r.date_added_ms = unix_ms(infos, "FirstSeen").unwrap_or(0);
    r.last_played_ms = unix_ms(infos, "LastPlay");
}

/// The attribute named `Bpm` is the time in seconds between two beats.
fn bpm_of(e: &XmlElement) -> Option<f64> {
    plausible_bpm(SECONDS_PER_MINUTE / number(e, "Bpm")?)
}
