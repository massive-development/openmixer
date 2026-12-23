//! Traktor grid markers: `CUE_V2 TYPE="4"` entries are beat grid anchors at `START` in
//! milliseconds; a `GRID` child may carry a segment's `BPM`, else the entry's `TEMPO BPM` applies.
//! The first anchor is the downbeat; further anchors mark tempo changes and keep beats continuous.

use crate::import_fields::{integer, number, plausible_bpm, plausible_grid_seconds};
use crate::import_model::{ImportedBeatGrid, ImportedBeatMarker};
use crate::xml::XmlElement;

const TYPE_GRID: i64 = 4;
const MS_PER_SECOND: f64 = 1000.0;
const BEATS_PER_BAR: i32 = 4;

/// The grid of one `ENTRY`, or `None` when it has no usable grid marker and tempo.
pub fn read_grid(entry: &XmlElement) -> Option<ImportedBeatGrid> {
    let track_bpm = entry
        .child_by_name("TEMPO")
        .and_then(|tempo| number(tempo, "BPM"))
        .and_then(plausible_bpm);
    let mut markers = Vec::new();
    for mark in entry.children_named("CUE_V2") {
        if integer(mark, "TYPE") != Some(TYPE_GRID) {
            continue;
        }
        let Some(start_sec) = number(mark, "START")
            .map(|ms| ms / MS_PER_SECOND)
            .and_then(plausible_grid_seconds)
        else {
            continue;
        };
        let bpm = mark
            .child_by_name("GRID")
            .and_then(|grid| number(grid, "BPM"))
            .and_then(plausible_bpm)
            .or(track_bpm);
        let Some(bpm) = bpm else {
            continue;
        };
        markers.push(ImportedBeatMarker {
            start_sec,
            bpm,
            beat_in_bar: None,
        });
    }
    markers.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
    let first = markers.first_mut()?;
    first.beat_in_bar = Some(1);
    Some(ImportedBeatGrid {
        beats_per_bar: BEATS_PER_BAR,
        markers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::parse_xml;

    #[test]
    fn grid_marker_uses_tempo_and_its_own_bpm() {
        let entry = parse_xml(
            r#"<ENTRY>
              <TEMPO BPM="125.5"/>
              <CUE_V2 TYPE="4" START="96.5" HOTCUE="-1"/>
              <CUE_V2 TYPE="4" START="2000" HOTCUE="-1"><GRID BPM="130"/></CUE_V2>
              <CUE_V2 TYPE="0" START="1000" HOTCUE="0"/>
            </ENTRY>"#,
        )
        .unwrap();
        let grid = read_grid(&entry).expect("grid");
        assert_eq!(grid.beats_per_bar, 4);
        assert_eq!(grid.markers.len(), 2);
        assert_eq!(grid.markers[0].start_sec, 0.0965);
        assert_eq!(grid.markers[0].bpm, 125.5);
        assert_eq!(grid.markers[0].beat_in_bar, Some(1));
        assert_eq!(grid.markers[1].start_sec, 2.0);
        assert_eq!(grid.markers[1].bpm, 130.0);
        assert_eq!(grid.markers[1].beat_in_bar, None);
    }

    #[test]
    fn tempo_without_an_anchor_or_with_junk_has_no_grid() {
        let entry = parse_xml(r#"<ENTRY><TEMPO BPM="128"/></ENTRY>"#).unwrap();
        assert!(read_grid(&entry).is_none());
        let junk =
            parse_xml(r#"<ENTRY><TEMPO BPM="1e999"/><CUE_V2 TYPE="4" START="NaN"/></ENTRY>"#)
                .unwrap();
        assert!(read_grid(&junk).is_none());
    }
}
