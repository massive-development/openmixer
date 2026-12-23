//! Serato's `Serato BeatGrid` tag: a two-byte header, a big-endian marker count, eight-byte
//! markers and a one-byte footer. Non-terminal markers give the position in seconds and the
//! integer beats until the next marker; the last marker gives its position and BPM. The first
//! marker anchors the downbeat.

use crate::import_fields::{plausible_bpm, plausible_grid_seconds};
use crate::import_model::{ImportedBeatGrid, ImportedBeatMarker};

const HEADER: [u8; 2] = [1, 0];
const MARKER_BYTES: usize = 8;
const HEADER_BYTES: usize = 6;
const FOOTER_BYTES: usize = 1;
const MAX_MARKERS: usize = 10_000;
const BEATS_PER_BAR: i32 = 4;
const SECONDS_PER_MINUTE: f64 = 60.0;

/// `None` when the tag is not laid out as described or yields no usable tempo.
pub fn read_beatgrid(data: &[u8]) -> Option<ImportedBeatGrid> {
    if data.get(..HEADER_BYTES)?.get(..2)? != HEADER {
        return None;
    }
    let count = u32::from_be_bytes(data.get(2..6)?.try_into().ok()?) as usize;
    if count == 0 || count > MAX_MARKERS {
        return None;
    }
    let expected = HEADER_BYTES + count.checked_mul(MARKER_BYTES)? + FOOTER_BYTES;
    if data.len() != expected {
        return None;
    }
    let mut positions = Vec::with_capacity(count);
    let mut tails = Vec::with_capacity(count);
    for i in 0..count {
        let at = HEADER_BYTES + i * MARKER_BYTES;
        let position = f32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as f64;
        plausible_grid_seconds(position)?;
        let tail = u32::from_be_bytes(data.get(at + 4..at + 8)?.try_into().ok()?);
        positions.push(position);
        tails.push(tail);
    }
    if positions.windows(2).any(|pair| pair[1] <= pair[0]) {
        return None;
    }
    let last = count - 1;
    let terminal_bpm = plausible_bpm(f64::from(f32::from_bits(tails[last])))?;
    let mut markers = Vec::with_capacity(count);
    for i in 0..last {
        let beats = f64::from(tails[i]);
        if beats <= 0.0 {
            return None;
        }
        let seconds = positions[i + 1] - positions[i];
        let bpm = plausible_bpm(beats * SECONDS_PER_MINUTE / seconds)?;
        markers.push(ImportedBeatMarker {
            start_sec: positions[i],
            bpm,
            beat_in_bar: None,
        });
    }
    markers.push(ImportedBeatMarker {
        start_sec: positions[last],
        bpm: terminal_bpm,
        beat_in_bar: None,
    });
    markers[0].beat_in_bar = Some(1);
    Some(ImportedBeatGrid {
        beats_per_bar: BEATS_PER_BAR,
        markers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(markers: &[(f32, u32)]) -> Vec<u8> {
        let mut out = vec![1, 0];
        out.extend_from_slice(&(markers.len() as u32).to_be_bytes());
        for (position, tail) in markers {
            out.extend_from_slice(&position.to_be_bytes());
            out.extend_from_slice(&tail.to_be_bytes());
        }
        out.push(0x37);
        out
    }

    #[test]
    fn published_single_terminal_example() {
        // The hexdump from the format notes: one marker at 0.304 s, 115 BPM.
        let data = [
            1, 0, 0, 0, 0, 1, 0x3e, 0x9c, 0x28, 0x38, 0x42, 0xe6, 0x00, 0x00, 0x37,
        ];
        let grid = read_beatgrid(&data).expect("valid");
        assert_eq!(grid.markers.len(), 1);
        assert!((grid.markers[0].bpm - 115.0).abs() < 1e-3);
        assert!((grid.markers[0].start_sec - f32::from_bits(0x3e9c_2838) as f64).abs() < 1e-6);
        assert_eq!(grid.markers[0].beat_in_bar, Some(1));
    }

    #[test]
    fn non_terminal_markers_give_segment_tempo() {
        // 4 beats from 0 s to 2 s = 120 BPM, then a terminal marker at 6 s at 90 BPM.
        let grid =
            read_beatgrid(&tag(&[(0.0, 4), (2.0, 4), (6.0, 90.0f32.to_bits())])).expect("valid");
        assert_eq!(grid.markers.len(), 3);
        assert!((grid.markers[0].bpm - 120.0).abs() < 1e-6);
        assert!((grid.markers[1].bpm - 60.0).abs() < 1e-6);
        assert!((grid.markers[2].bpm - 90.0).abs() < 1e-4);
        assert_eq!(grid.markers[0].beat_in_bar, Some(1));
        assert_eq!(grid.markers[1].beat_in_bar, None);
    }

    #[test]
    fn junk_lengths_and_values_are_refused() {
        assert!(read_beatgrid(&[]).is_none());
        assert!(read_beatgrid(&tag(&[])).is_none());
        let mut short = tag(&[(0.0, 120.0f32.to_bits())]);
        short.pop();
        assert!(read_beatgrid(&short).is_none());
        let mut trailing = tag(&[(0.0, 120.0f32.to_bits())]);
        trailing.push(0);
        assert!(read_beatgrid(&trailing).is_none());
        assert!(read_beatgrid(&tag(&[(0.0, 0)])).is_none());
        assert!(read_beatgrid(&tag(&[(2.0, 4), (2.0, 120.0f32.to_bits())])).is_none());
        assert!(read_beatgrid(&tag(&[(0.0, 0), (2.0, 120.0f32.to_bits())])).is_none());
        assert!(read_beatgrid(&tag(&[(f32::NAN, 120.0f32.to_bits())])).is_none());
        assert!(read_beatgrid(&tag(&[(f32::INFINITY, 120.0f32.to_bits())])).is_none());
        assert!(read_beatgrid(&tag(&[(0.0, f32::NAN.to_bits())])).is_none());
    }

    #[test]
    fn negative_anchor_is_kept_and_huge_counts_are_refused() {
        let grid = read_beatgrid(&tag(&[(-0.05, 120.0f32.to_bits())])).expect("negative anchor");
        assert!((grid.markers[0].start_sec + 0.05).abs() < 1e-9);
        let mut too_many = vec![1, 0];
        too_many.extend_from_slice(&(super::MAX_MARKERS as u32 + 1).to_be_bytes());
        assert!(read_beatgrid(&too_many).is_none());
        let mut max_allowed = vec![1, 0];
        max_allowed.extend_from_slice(&(super::MAX_MARKERS as u32).to_be_bytes());
        assert!(
            read_beatgrid(&max_allowed).is_none(),
            "header alone is short"
        );
    }
}
