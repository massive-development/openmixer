//! VirtualDJ `Poi` points: cues (`Num`, pad from 1) and saved loops (`Slot`, from 1). `Pos` is in
//! seconds and is left out at 0; `Color` is a decimal ARGB number.

use crate::import_fields::{integer, number, pad_slot, plausible_seconds, reject_cue};
use crate::import_model::{CueKind, ImportReport, ImportedCue};
use crate::track_record::TrackRecord;
use crate::xml::XmlElement;

/// Analysis and script points that are neither a cue nor a loop.
const OTHER_TYPES: [&str; 4] = ["automix", "beatgrid", "remix", "action"];
const FIRST_PAD: i64 = 1;
const SECONDS_PER_MINUTE: f64 = 60.0;

/// Cues and loops of one `Song`; unusable ones are counted in `report`.
pub fn read_pois(
    song: &XmlElement,
    track: &TrackRecord,
    report: &mut ImportReport,
) -> Vec<ImportedCue> {
    let mut cues = Vec::new();
    for poi in song.children_named("Poi") {
        let poi_type = poi.attribute("Type").unwrap_or_default();
        if OTHER_TYPES.contains(&poi_type) {
            continue;
        }
        match read_poi(poi, poi_type, track.bpm) {
            Some(cue) => cues.push(cue),
            None => reject_cue(report, &track.path),
        }
    }
    cues
}

fn read_poi(poi: &XmlElement, poi_type: &str, bpm: Option<f64>) -> Option<ImportedCue> {
    let start_sec = position(poi)?;
    let (kind, pad, end_sec) = match poi_type {
        "cue" => (CueKind::Cue, "Num", 0.0),
        "loop" => (CueKind::Loop, "Slot", start_sec + loop_length(poi, bpm)?),
        _ => return None,
    };
    Some(ImportedCue {
        kind,
        num: pad_slot(integer(poi, pad), FIRST_PAD),
        start_sec,
        end_sec,
        label: poi.string_attribute("Name"),
        colour_argb: colour_of(poi),
    })
}

/// 0 when `Pos` is left out; `None` when it is there but unusable.
fn position(poi: &XmlElement) -> Option<f64> {
    if !poi.has_attribute("Pos") {
        return Some(0.0);
    }
    number(poi, "Pos").and_then(plausible_seconds)
}

/// `Seconds` when given, else `Size` in beats at the track's tempo.
fn loop_length(poi: &XmlElement, bpm: Option<f64>) -> Option<f64> {
    let length = match number(poi, "Seconds") {
        Some(seconds) => seconds,
        None => number(poi, "Size")? * SECONDS_PER_MINUTE / bpm?,
    };
    plausible_seconds(length).filter(|l| *l > 0.0)
}

fn colour_of(poi: &XmlElement) -> u32 {
    integer(poi, "Color")
        .and_then(|c| u32::try_from(c).ok())
        .unwrap_or(0)
}
