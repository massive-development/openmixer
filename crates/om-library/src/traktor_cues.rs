//! Traktor `CUE_V2` marks: `START` and `LEN` are milliseconds, `HOTCUE` is the pad 0..7 or -1.

use crate::import_fields::{integer, number, pad_slot, plausible_seconds, reject_cue};
use crate::import_model::{CueKind, ImportReport, ImportedCue};
use crate::xml::XmlElement;

const TYPE_CUE: i64 = 0;
const TYPE_LOOP: i64 = 5;
/// Fade in, fade out, load and grid markers.
const TYPE_MARKERS: std::ops::RangeInclusive<i64> = 1..=4;
/// The name Traktor gives a cue the user has not named.
const UNNAMED: &str = "n.n.";
const MS_PER_SECOND: f64 = 1000.0;

/// Cues and loops of one `ENTRY`; unusable ones are counted in `report`.
pub fn read_cues(entry: &XmlElement, path: &str, report: &mut ImportReport) -> Vec<ImportedCue> {
    let mut cues = Vec::new();
    for mark in entry.children_named("CUE_V2") {
        if is_bare_marker(mark) {
            continue;
        }
        match read_cue(mark) {
            Some(cue) => cues.push(cue),
            None => reject_cue(report, path),
        }
    }
    cues
}

fn slot_of(mark: &XmlElement) -> i32 {
    pad_slot(integer(mark, "HOTCUE"), 0)
}

/// A marker on no pad has no library home. One on a pad is something the DJ can press, so it is
/// kept as a hotcue.
fn is_bare_marker(mark: &XmlElement) -> bool {
    integer(mark, "TYPE").is_some_and(|t| TYPE_MARKERS.contains(&t)) && slot_of(mark) < 0
}

fn read_cue(mark: &XmlElement) -> Option<ImportedCue> {
    let kind = match integer(mark, "TYPE")? {
        TYPE_LOOP => CueKind::Loop,
        TYPE_CUE => CueKind::Cue,
        t if TYPE_MARKERS.contains(&t) => CueKind::Cue,
        _ => return None,
    };
    let start_sec = seconds(mark, "START")?;
    let end_sec = match kind {
        CueKind::Loop => start_sec + seconds(mark, "LEN").filter(|len| *len > 0.0)?,
        CueKind::Cue => 0.0,
    };
    Some(ImportedCue {
        kind,
        num: slot_of(mark),
        start_sec,
        end_sec,
        label: label_of(mark),
        colour_argb: 0,
    })
}

fn seconds(mark: &XmlElement, name: &str) -> Option<f64> {
    plausible_seconds(number(mark, name)? / MS_PER_SECOND)
}

fn label_of(mark: &XmlElement) -> String {
    let name = mark.attribute("NAME").unwrap_or_default();
    if name == UNNAMED {
        String::new()
    } else {
        name.to_owned()
    }
}
