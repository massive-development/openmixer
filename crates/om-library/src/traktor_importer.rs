//! Traktor `collection.nml` (`NML`): `COLLECTION/ENTRY` tracks here, `CUE_V2` marks in
//! `traktor_cues`, the `PLAYLISTS` tree in `traktor_playlists`. Written from public format
//! descriptions and published sample entries only (ADR 0001).

use crate::error::ImportError;
use crate::file_url::local_path;
use crate::import_fields::{
    clamp_stars, count, duration, integer, number, plausible_bpm, plausible_year,
};
use crate::import_model::{ImportReport, ImportedLibrary, ImportedTrack};
use crate::import_source::ImportSource;
use crate::lenient::iso8601_ms;
use crate::library_importer::LibraryImporter;
use crate::track_key::normalise_key;
use crate::track_record::TrackRecord;
use crate::traktor_cues::read_cues;
use crate::traktor_grid::read_grid;
use crate::traktor_playlists::read_playlists;
use crate::xml::XmlElement;

/// Stars are stored as 0, 51, 102, 153, 204, 255.
const RATING_STEP: i64 = 51;
const BOOT_VOLUME: &str = "Macintosh HD";

pub struct TraktorImporter;

impl LibraryImporter for TraktorImporter {
    fn name(&self) -> &str {
        "Traktor collection.nml"
    }

    fn recognises(&self, source: &ImportSource) -> bool {
        source.xml().is_some_and(|r| r.has_tag_name("NML"))
    }

    fn parse(
        &self,
        source: &ImportSource,
        out: &mut ImportedLibrary,
        report: &mut ImportReport,
    ) -> Result<(), ImportError> {
        let root = source.require_xml()?;
        if let Some(collection) = root.child_by_name("COLLECTION") {
            for entry in collection.children_named("ENTRY") {
                read_track(entry, out, report);
            }
        }
        if let Some(playlists) = root.child_by_name("PLAYLISTS") {
            out.playlists = read_playlists(playlists, report);
        }
        Ok(())
    }
}

fn read_track(entry: &XmlElement, out: &mut ImportedLibrary, report: &mut ImportReport) {
    let location = entry.child_by_name("LOCATION");
    let Some(path) = location.and_then(location_path) else {
        report.tracks_skipped += 1;
        let title = entry.string_attribute("TITLE");
        report.note(format!("skipped track {title}: no local file location"));
        return;
    };
    let mut track = ImportedTrack {
        key: location.map(location_key).unwrap_or_default(),
        cues: read_cues(entry, &path, report),
        beat_grid: read_grid(entry),
        ..ImportedTrack::default()
    };
    track.record.path = path;
    fill_record(entry, &mut track.record);
    out.tracks.push(track);
}

/// The text playlists use to name a track: volume, directory and file joined as stored.
fn location_key(location: &XmlElement) -> String {
    ["VOLUME", "DIR", "FILE"]
        .iter()
        .filter_map(|part| location.attribute(part))
        .collect()
}

fn location_path(location: &XmlElement) -> Option<String> {
    let file = location.attribute("FILE").filter(|f| !f.is_empty())?;
    let dir = location.attribute("DIR").filter(|d| !d.is_empty())?;
    let volume = location.attribute("VOLUME").unwrap_or_default();
    let path = format!("{}{file}", dir.replace("/:", "/"));
    local_path(&format!("{}{path}", volume_root(volume, &path)?))
}

/// What goes before the directory: `C:` on Windows, a mount point for another macOS drive.
fn volume_root(volume: &str, path: &str) -> Option<String> {
    if volume.contains(['/', '\\']) {
        return None; // a network share; how Traktor writes those is not documented
    }
    let is_drive = volume.len() == 2 && volume.ends_with(':');
    if is_drive {
        return Some(volume.to_owned());
    }
    if volume.is_empty() || volume == BOOT_VOLUME || is_on_boot_volume(path) {
        return Some(String::new());
    }
    Some(format!("/Volumes/{volume}"))
}

/// Why: the boot volume can be renamed, but home folders live only there.
fn is_on_boot_volume(path: &str) -> bool {
    path.starts_with("/Users/") || path.starts_with("/Volumes/")
}

fn fill_record(entry: &XmlElement, r: &mut TrackRecord) {
    r.title = entry.string_attribute("TITLE");
    r.artist = entry.string_attribute("ARTIST");
    if let Some(album) = entry.child_by_name("ALBUM") {
        r.album = album.string_attribute("TITLE");
    }
    r.bpm = entry
        .child_by_name("TEMPO")
        .and_then(|tempo| number(tempo, "BPM"))
        .and_then(plausible_bpm);
    if let Some(info) = entry.child_by_name("INFO") {
        fill_info(info, r);
    }
}

fn fill_info(info: &XmlElement, r: &mut TrackRecord) {
    r.genre = info.string_attribute("GENRE");
    r.comment = info.string_attribute("COMMENT");
    r.duration_sec = duration(info, "PLAYTIME");
    r.play_count = count(info, "PLAYCOUNT");
    let ranking = integer(info, "RANKING").unwrap_or(0);
    r.rating = clamp_stars(ranking.saturating_add(RATING_STEP / 2) / RATING_STEP);
    r.year = date_parts(info, "RELEASE_DATE").map_or(0, |(year, ..)| plausible_year(year));
    r.date_added_ms = date_ms(info, "IMPORT_DATE").unwrap_or(0);
    r.last_played_ms = date_ms(info, "LAST_PLAYED");
    r.key = key_name(&info.string_attribute("KEY"));
    normalise_key(r);
}

/// Dates are `2010/5/1`: slashes, no zero padding.
fn date_parts(e: &XmlElement, name: &str) -> Option<(i64, i64, i64)> {
    let mut parts = e.attribute(name)?.trim().split('/').map(str::parse::<i64>);
    let date = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some(date)
}

fn date_ms(e: &XmlElement, name: &str) -> Option<i64> {
    let (year, month, day) = date_parts(e, name)?;
    Some(iso8601_ms(&format!("{year:04}-{month:02}-{day:02}"))).filter(|ms| *ms > 0)
}

/// The key text can be a note name or Open Key (`10m`, `1d`); the library knows Camelot codes, so
/// Open Key is rewritten: seven steps on, `m` is A and `d` is B.
fn key_name(text: &str) -> String {
    open_key_to_camelot(text.trim()).unwrap_or_else(|| text.to_owned())
}

fn open_key_to_camelot(text: &str) -> Option<String> {
    let (digits, letter) = match text.strip_suffix('m') {
        Some(digits) => (digits, 'A'),
        None => (text.strip_suffix('d')?, 'B'),
    };
    let number = digits
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=12).contains(n))?;
    Some(format!("{}{letter}", (number + 6) % 12 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::parse_xml;

    fn path_of(volume: &str, dir: &str) -> Option<String> {
        let xml = format!("<LOCATION VOLUME=\"{volume}\" DIR=\"{dir}\" FILE=\"a.mp3\"/>");
        location_path(&parse_xml(&xml).unwrap()).map(|p| p.replace('\\', "/"))
    }

    #[test]
    fn volumes_become_local_paths() {
        let cases = [
            ("C:", "/:Music/:Sets/:", "C:/Music/Sets/a.mp3"),
            ("Macintosh HD", "/:Music/:", "/Music/a.mp3"),
            ("Renamed", "/:Users/:dj/:", "/Users/dj/a.mp3"),
            ("USB", "/:Music/:", "/Volumes/USB/Music/a.mp3"),
            ("", "/:", "/a.mp3"),
        ];
        for (volume, dir, want) in cases {
            assert_eq!(path_of(volume, dir).as_deref(), Some(want));
        }
        assert_eq!(path_of("C:", ""), None);
        assert_eq!(path_of("//nas/share", "/:Music/:"), None);
    }

    #[test]
    fn open_key_becomes_camelot() {
        let cases = [("1m", "8A"), ("10m", "5A"), ("6m", "1A"), ("5m", "12A")];
        for (open, camelot) in cases {
            assert_eq!(key_name(open), camelot);
        }
        assert_eq!(key_name("1d"), "8B");
        assert_eq!(key_name("13m"), "13m");
        assert_eq!(key_name("C#m"), "C#m");
        assert_eq!(key_name("\u{e9}"), "\u{e9}");
    }

    #[test]
    fn broken_dates_are_ignored() {
        for junk in ["", "2020", "2020/13/1", "2020/1/1/1", "x/y/z", "99999/1/1"] {
            let e = parse_xml(&format!("<INFO D=\"{junk}\"/>")).unwrap();
            assert_eq!(date_ms(&e, "D"), None, "{junk}");
        }
    }
}
