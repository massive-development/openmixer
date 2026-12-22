//! The tracks of Serato's `database V2`: one `otrk` record per track, holding one record per field.

use crate::error::ImportError;
use crate::import_fields::{plausible_bpm, plausible_seconds, unix_seconds_ms};
use crate::import_model::ImportReport;
use crate::serato_drive::relative_path;
use crate::serato_records::{records, utf16_text, Record, Truncated};
use crate::track_key::normalise_key;
use crate::track_record::TrackRecord;
use std::collections::BTreeSet;

const SECONDS_PER_UNIT: f64 = 60.0;
/// Why: a tiny record costs far more memory once parsed than it does in the file.
const MAX_TRACKS: usize = 1_000_000;

pub struct DatabaseTrack {
    /// Drive-relative; crates name tracks by it.
    pub relative: String,
    /// `path` is still empty.
    pub record: TrackRecord,
}

/// Tracks in file order, the first of any that repeat. Fails when `data` is not a Serato database.
pub fn read_database(
    data: &[u8],
    report: &mut ImportReport,
) -> Result<Vec<DatabaseTrack>, ImportError> {
    check_header(data)?;
    let mut tracks = Vec::new();
    let mut seen = BTreeSet::new();
    for record in records(data) {
        match record {
            Ok(r) if r.tag == *b"otrk" => match read_track(r.data) {
                Some(track) if tracks.len() < MAX_TRACKS => {
                    if seen.insert(track.relative.clone()) {
                        tracks.push(track);
                    }
                }
                _ => skip_track(report),
            },
            Ok(_) => {}
            Err(Truncated) => note_truncated(report, "database V2"),
        }
    }
    Ok(tracks)
}

pub fn note_truncated(report: &mut ImportReport, file: &str) {
    report.errors += 1;
    report.note(format!("{file} is damaged or cut off; read up to there"));
}

fn check_header(data: &[u8]) -> Result<(), ImportError> {
    match records(data).next() {
        Some(Ok(first)) if first.tag == *b"vrsn" => Ok(()),
        _ => Err(ImportError::Format {
            what: "not a Serato database V2 file",
        }),
    }
}

fn skip_track(report: &mut ImportReport) {
    report.tracks_skipped += 1;
    report.note("skipped a Serato track without a usable path");
}

/// `None` without a usable path. A damaged field ends the track but keeps what came before it.
fn read_track(data: &[u8]) -> Option<DatabaseTrack> {
    let mut relative = None;
    let mut record = TrackRecord::default();
    for field in records(data).map_while(Result::ok) {
        if field.tag == *b"pfil" {
            relative = utf16_text(field.data).and_then(|p| relative_path(&p));
        } else {
            fill_field(&field, &mut record);
        }
    }
    normalise_key(&mut record);
    Some(DatabaseTrack {
        relative: relative?,
        record,
    })
}

fn fill_field(field: &Record<'_>, r: &mut TrackRecord) {
    let text = || utf16_text(field.data).unwrap_or_default().trim().to_owned();
    match &field.tag {
        b"tsng" => r.title = text(),
        b"tart" => r.artist = text(),
        b"talb" => r.album = text(),
        b"tkey" => r.key = text(),
        b"tbpm" => r.bpm = text().parse().ok().and_then(plausible_bpm),
        b"tlen" => r.duration_sec = clock_seconds(&text()).unwrap_or(0.0),
        b"tadd" if r.date_added_ms == 0 => r.date_added_ms = added_ms(text().parse().ok()),
        b"uadd" => r.date_added_ms = added_ms(number(field.data)).max(r.date_added_ms),
        _ => {}
    }
}

fn number(data: &[u8]) -> Option<i64> {
    Some(u32::from_be_bytes(data.try_into().ok()?).into())
}

fn added_ms(seconds: Option<i64>) -> i64 {
    seconds.and_then(unix_seconds_ms).unwrap_or(0)
}

/// `MM:SS.TT`, or with hours in front.
fn clock_seconds(text: &str) -> Option<f64> {
    let mut total = 0.0;
    for part in text.split(':') {
        let value = part.parse::<f64>().ok().and_then(plausible_seconds)?;
        total = total * SECONDS_PER_UNIT + value;
    }
    plausible_seconds(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_minutes_and_seconds() {
        assert_eq!(clock_seconds("03:45.50"), Some(225.5));
        assert_eq!(clock_seconds("1:00:01"), Some(3601.0));
        for junk in ["", "a:b", "-1:00", "NaN", "9:9:9:9:9:9:9:9"] {
            assert_eq!(clock_seconds(junk), None, "{junk}");
        }
    }

    #[test]
    fn a_file_without_the_version_record_is_refused() {
        let mut report = ImportReport::default();
        for data in [&b""[..], b"otrk\0\0\0\0", b"SQLite format 3\0"] {
            assert!(read_database(data, &mut report).is_err());
        }
    }
}
