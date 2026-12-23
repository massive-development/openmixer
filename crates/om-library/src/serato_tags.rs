//! Takes Serato's marker tags out of an audio file, read-only. Covers the containers whose tag
//! layout is described: ID3v2 in MP3 and AIFF, FLAC comments and MP4 atoms.

use crate::base64_text::decode_base64;
use crate::serato_markers::MarkerTags;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType};
use lofty::flac::FlacFile;
use lofty::id3::v2::{Frame, GeneralEncapsulatedObject, Id3v2Tag};
use lofty::iff::aiff::AiffFile;
use lofty::mp4::{AtomData, AtomIdent, Ilst, Mp4File};
use lofty::mpeg::MpegFile;
use lofty::ogg::tag::VorbisComments;
use lofty::probe::Probe;
use std::borrow::Cow;
use std::path::Path;

const MARKERS1: &str = "Serato Markers_";
const MARKERS2: &str = "Serato Markers2";
const BEATGRID: &str = "Serato BeatGrid";
const MP4_MEAN: &str = "com.serato.dj";
/// Marker tags are a few hundred bytes to a few kilobytes.
const MAX_TAG_BYTES: usize = 1024 * 1024;

pub enum FileMarkers {
    /// Empty when Serato left no markers in the file.
    Tags(MarkerTags),
    Missing,
    /// Serato's tags for this kind of file are not described anywhere usable.
    Undocumented,
    Unreadable,
}

pub fn read_marker_tags(path: &Path) -> FileMarkers {
    // Also keeps pipes and folders from being opened.
    if !path.is_file() {
        return FileMarkers::Missing;
    }
    match read_file(path) {
        Ok(Some(tags)) => FileMarkers::Tags(tags),
        Ok(None) => FileMarkers::Undocumented,
        Err(_) => FileMarkers::Unreadable,
    }
}

/// `Ok(None)` for a container without a described layout. Only the fact of an error is used.
fn read_file(path: &Path) -> Result<Option<MarkerTags>, Box<dyn std::error::Error>> {
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let probe = Probe::open(path)?.guess_file_type()?;
    let kind = probe.file_type();
    let mut file = probe.into_inner();
    let tags = match kind {
        Some(FileType::Mpeg) => from_id3(MpegFile::read_from(&mut file, options)?.id3v2()),
        Some(FileType::Aiff) => from_id3(AiffFile::read_from(&mut file, options)?.id3v2()),
        Some(FileType::Flac) => {
            from_comments(FlacFile::read_from(&mut file, options)?.vorbis_comments())
        }
        Some(FileType::Mp4) => from_atoms(Mp4File::read_from(&mut file, options)?.ilst()),
        _ => return Ok(None),
    };
    Ok(Some(tags))
}

fn from_id3(tag: Option<&Id3v2Tag>) -> MarkerTags {
    let mut tags = MarkerTags::default();
    for object in tag.into_iter().flatten().filter_map(marker_object) {
        match object.descriptor.as_deref() {
            Some(MARKERS1) => tags.markers1 = Some(object.data),
            Some(MARKERS2) => tags.markers2 = Some(object.data),
            Some(BEATGRID) => tags.beat_grid = Some(object.data),
            _ => {}
        }
    }
    tags
}

/// lofty leaves GEOB frames unparsed.
fn marker_object<'a>(frame: &'a Frame<'_>) -> Option<GeneralEncapsulatedObject<'a>> {
    let Frame::Binary(binary) = frame else {
        return None;
    };
    if frame.id_str() != "GEOB" || binary.data.len() > MAX_TAG_BYTES {
        return None;
    }
    GeneralEncapsulatedObject::parse(&binary.data, frame.flags()).ok()
}

/// FLAC has no field for the older marker tag.
fn from_comments(comments: Option<&VorbisComments>) -> MarkerTags {
    let read = |field: &str, name: &str| {
        comments
            .and_then(|c| c.get(field))
            .map(|f| unwrap_text(f.as_bytes(), name))
    };
    MarkerTags {
        markers1: None,
        markers2: read("SERATO_MARKERS_V2", MARKERS2),
        beat_grid: read("SERATO_BEATGRID", BEATGRID),
    }
}

fn from_atoms(atoms: Option<&Ilst>) -> MarkerTags {
    let read = |name, inner| Some(unwrap_text(atom_bytes(atoms?, name)?, inner));
    MarkerTags {
        markers1: read("markers", MARKERS1),
        markers2: read("markersv2", MARKERS2),
        beat_grid: read("beatgrid", BEATGRID),
    }
}

fn atom_bytes<'a>(atoms: &'a Ilst, name: &'static str) -> Option<&'a [u8]> {
    let ident = AtomIdent::Freeform {
        mean: Cow::Borrowed(MP4_MEAN),
        name: Cow::Borrowed(name),
    };
    match atoms.get(&ident)?.data().next()? {
        AtomData::UTF8(text) => Some(text.as_bytes()),
        AtomData::Unknown { data, .. } => Some(data),
        _ => None,
    }
}

/// The tag inside its base64 wrapper; empty (an unusable tag, which is counted) when damaged.
fn unwrap_text(text: &[u8], name: &str) -> Vec<u8> {
    if text.len() > MAX_TAG_BYTES {
        return Vec::new();
    }
    let unwrapped = decode_base64(text).and_then(|d| strip_wrapper(&d, name).map(<[u8]>::to_vec));
    unwrapped.unwrap_or_default()
}

/// The wrapper is a MIME type, an empty file name and the tag name, each ending in NUL.
fn strip_wrapper<'a>(data: &'a [u8], name: &str) -> Option<&'a [u8]> {
    data.strip_prefix(b"application/octet-stream\0\0")?
        .strip_prefix(name.as_bytes())?
        .strip_prefix(b"\0")
}
