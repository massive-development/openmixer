//! Hot cues and saved loops from Serato's two marker tags. `Serato Markers2` has all of them with
//! names; `Serato Markers_` has the first five cues and nine loops without names, and Serato
//! prefers its values, so they are laid over the first.

use crate::base64_text::decode_base64;
use crate::import_fields::{pad_slot, plausible_seconds};
use crate::import_model::{CueKind, ImportedCue};

const MARKERS2_HEADER: &[u8] = &[1, 1];
const MARKERS1_HEADER: &[u8] = &[2, 5];
const MARKERS1_CUES: usize = 5;
const MARKERS1_ENTRY_BYTES: usize = 22;
const MARKERS1_FOOTER_BYTES: usize = 4;
const TYPE_CUE: u8 = 1;
const TYPE_LOOP: u8 = 3;
const IS_SET: u8 = 0;
/// Far more than the pads there are; stops a tag stuffed with entries.
const MAX_MARKERS: usize = 256;
const OPAQUE: u32 = 0xff00_0000;

/// The marker tags of one audio file, unwrapped from their container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkerTags {
    pub markers1: Option<Vec<u8>>,
    pub markers2: Option<Vec<u8>>,
    pub beat_grid: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq)]
struct Marker {
    index: u8,
    cue: ImportedCue,
}

#[derive(Debug, Default)]
struct Markers {
    found: Vec<Marker>,
    colour_argb: u32,
    /// Entries that could not be used.
    bad: usize,
}

/// The cues and loops, the track colour from `Markers2`, and how many entries (or whole tags)
/// were unusable.
pub fn read_markers(tags: &MarkerTags) -> (Vec<ImportedCue>, u32, usize) {
    let second = tags.markers2.as_deref().map(parse_markers2);
    let first = tags.markers1.as_deref().map(parse_markers1);
    // An unknown layout of one tag does not matter while the other is readable.
    let any_read = matches!(second, Some(Some(_))) || matches!(first, Some(Some(_)));
    let any_present = second.is_some() || first.is_some();
    let mut markers = second.flatten().unwrap_or_default();
    if let Some(first) = first.flatten() {
        markers.bad += first.bad;
        overlay(&mut markers.found, first.found);
    }
    let unread = usize::from(any_present && !any_read);
    let cues = markers.found.into_iter().map(|m| m.cue).collect();
    (cues, markers.colour_argb, markers.bad + unread)
}

fn overlay(base: &mut Vec<Marker>, preferred: Vec<Marker>) {
    for mut marker in preferred {
        let same = |m: &&mut Marker| m.index == marker.index && m.cue.kind == marker.cue.kind;
        let Some(old) = base.iter_mut().find(same) else {
            base.push(marker);
            continue;
        };
        marker.cue.label = std::mem::take(&mut old.cue.label);
        if marker.cue.colour_argb == 0 {
            marker.cue.colour_argb = old.cue.colour_argb;
        }
        *old = marker;
    }
}

/// `None` when the tag is not laid out as described.
fn parse_markers2(tag: &[u8]) -> Option<Markers> {
    let content = decode_base64(tag.strip_prefix(MARKERS2_HEADER)?)?;
    let mut rest = content.strip_prefix(MARKERS2_HEADER)?;
    let mut markers = Markers::default();
    // An empty type name, or the end of the data, ends the list.
    while rest.first().is_some_and(|b| *b != 0) && markers.found.len() < MAX_MARKERS {
        let Some((kind, data, after)) = split_entry(rest) else {
            markers.bad += 1;
            break;
        };
        rest = after;
        match kind {
            b"CUE" => markers.add(parse_cue(data)),
            b"LOOP" => markers.add(parse_loop(data)),
            b"COLOR" => match parse_colour(data) {
                Some(colour) => markers.colour_argb = colour,
                None => markers.bad += 1,
            },
            _ => {}
        }
    }
    Some(markers)
}

impl Markers {
    fn add(&mut self, marker: Option<Marker>) {
        match marker {
            Some(marker) => self.found.push(marker),
            None => self.bad += 1,
        }
    }
}

/// `COLOR` entries are one unused zero byte and three RGB bytes.
fn parse_colour(data: &[u8]) -> Option<u32> {
    let rgb = data.get(1..4)?;
    if data.len() != 4 {
        return None;
    }
    Some(OPAQUE | (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2]))
}

/// Type name, data and what follows: a NUL-terminated name, a 4-byte length, then the data.
fn split_entry(rest: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let end = rest.iter().position(|b| *b == 0)?;
    let (kind, rest) = (&rest[..end], &rest[end + 1..]);
    let (length, rest) = rest.split_first_chunk::<4>()?;
    let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
    let (data, rest) = rest.split_at_checked(length)?;
    Some((kind, data, rest))
}

fn parse_cue(data: &[u8]) -> Option<Marker> {
    Some(Marker {
        index: *data.get(1)?,
        cue: ImportedCue {
            kind: CueKind::Cue,
            num: slot(*data.get(1)?),
            start_sec: seconds(u32_at(data, 2)?)?,
            end_sec: 0.0,
            colour_argb: OPAQUE | (u32_at(data, 6)? & 0x00ff_ffff),
            label: name_at(data, 0x0c)?,
        },
    })
}

fn parse_loop(data: &[u8]) -> Option<Marker> {
    let (start, end) = (u32_at(data, 2)?, u32_at(data, 6)?);
    Some(Marker {
        index: *data.get(1)?,
        cue: ImportedCue {
            kind: CueKind::Loop,
            num: slot(*data.get(1)?),
            start_sec: seconds(start)?,
            end_sec: seconds(end).filter(|_| end > start)?,
            // The stored alpha byte is 0 for visible colours.
            colour_argb: OPAQUE | (u32_at(data, 0x0e)? & 0x00ff_ffff),
            label: name_at(data, 0x14)?,
        },
    })
}

fn slot(index: u8) -> i32 {
    pad_slot(Some(index.into()), 0)
}

fn seconds(milliseconds: u32) -> Option<f64> {
    plausible_seconds(f64::from(milliseconds) / 1000.0)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*bytes))
}

fn name_at(data: &[u8], at: usize) -> Option<String> {
    let name = data.get(at..)?.split(|b| *b == 0).next()?;
    Some(String::from_utf8_lossy(name).into_owned())
}

/// `None` when the size does not fit the described layout, as in other variants of the tag.
fn parse_markers1(tag: &[u8]) -> Option<Markers> {
    let body = tag.strip_prefix(MARKERS1_HEADER)?;
    let (count, body) = body.split_first_chunk::<4>()?;
    let count = usize::try_from(u32::from_be_bytes(*count)).ok()?;
    let size = count.checked_mul(MARKERS1_ENTRY_BYTES)?;
    if count > MAX_MARKERS || body.len() < size.checked_add(MARKERS1_FOOTER_BYTES)? {
        return None;
    }
    let mut markers = Markers::default();
    let entries = body[..size].as_chunks::<MARKERS1_ENTRY_BYTES>().0;
    for (i, entry) in entries.iter().enumerate().filter(|(_, e)| e[0] == IS_SET) {
        markers.add(parse_fixed_entry(i, entry));
    }
    Some(markers)
}

fn parse_fixed_entry(at: usize, entry: &[u8; MARKERS1_ENTRY_BYTES]) -> Option<Marker> {
    let (kind, index) = match entry[0x14] {
        TYPE_CUE if at < MARKERS1_CUES => (CueKind::Cue, at),
        TYPE_LOOP if at >= MARKERS1_CUES => (CueKind::Loop, at - MARKERS1_CUES),
        _ => return None,
    };
    let index = u8::try_from(index).ok()?;
    let start = spread_u24(entry, 1)?;
    let end = match kind {
        CueKind::Cue => 0,
        CueKind::Loop => spread_u24(entry, 6).filter(|e| entry[5] == IS_SET && *e > start)?,
    };
    // Black means no colour here, so a named marker keeps its own.
    let colour = spread_u24(entry, 0x10).filter(|c| *c != 0);
    Some(Marker {
        index,
        cue: ImportedCue {
            kind,
            num: slot(index),
            start_sec: seconds(start)?,
            end_sec: seconds(end)?,
            label: String::new(),
            colour_argb: colour.map_or(0, |c| OPAQUE | c),
        },
    })
}

/// A 24-bit number spread over four bytes, seven bits in each.
fn spread_u24(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk::<4>()?;
    let joined = bytes.iter().fold(0, |n, b| (n << 7) | u32::from(b & 0x7f));
    Some(joined & 0x00ff_ffff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_numbers_match_the_published_examples() {
        assert_eq!(spread_u24(&[0x06, 0x30, 0, 0], 0), Some(0x00cc_0000));
        assert_eq!(spread_u24(&[0x00, 0x0d, 0x2a, 0x58], 0), Some(218_456));
        assert_eq!(spread_u24(&[0x00, 0x03, 0x54, 0x64], 0), Some(60_004));
        assert_eq!(spread_u24(&[0x07, 0x7f, 0x7f, 0x7f], 0), Some(0x00ff_ffff));
        assert_eq!(spread_u24(&[0, 0, 0], 0), None);
    }

    fn fixed_tag(entries: &[[u8; 22]]) -> Vec<u8> {
        let mut tag = vec![2, 5, 0, 0, 0, entries.len() as u8];
        tag.extend(entries.iter().flatten());
        tag.extend([7, 0x7f, 0x7f, 0x7f]);
        tag
    }

    fn fixed_entry(start: [u8; 5], end: [u8; 5], colour: [u8; 4], kind: u8) -> [u8; 22] {
        let mut entry = [0x7f; 22];
        entry[..5].copy_from_slice(&start);
        entry[5..10].copy_from_slice(&end);
        entry[0x10..0x14].copy_from_slice(&colour);
        entry[0x14] = kind;
        entry
    }

    const UNSET: [u8; 5] = [0x7f; 5];

    #[test]
    fn fixed_entries_give_cues_then_loops() {
        let cue = fixed_entry([0, 0, 3, 0x54, 0x64], UNSET, [6, 0x30, 0, 0], 1);
        let empty = fixed_entry(UNSET, UNSET, [0; 4], 1);
        let looped = fixed_entry([0; 5], [0, 0, 0, 0x0f, 0x50], [0; 4], 3);
        let tag = fixed_tag(&[cue, empty, empty, empty, empty, looped]);
        let markers = parse_markers1(&tag).unwrap();
        assert_eq!(markers.bad, 0);
        assert_eq!(markers.found.len(), 2);
        assert_eq!(markers.found[0].cue.start_sec, 60.004);
        assert_eq!(markers.found[0].cue.colour_argb, 0xffcc_0000);
        assert_eq!(markers.found[1].cue.kind, CueKind::Loop);
        assert_eq!(
            (markers.found[1].index, markers.found[1].cue.end_sec),
            (0, 2.0)
        );
    }

    #[test]
    fn a_fixed_tag_of_another_size_is_not_guessed_at() {
        let cue = fixed_entry([0; 5], UNSET, [0; 4], 1);
        let mut tag = fixed_tag(&[cue]);
        tag.pop();
        assert!(parse_markers1(&tag).is_none());
        tag[2] = 0xff;
        assert!(parse_markers1(&tag).is_none());
        let only_first = MarkerTags {
            markers1: Some(tag),
            markers2: None,
            beat_grid: None,
        };
        assert_eq!(read_markers(&only_first), (Vec::new(), 0, 1));
    }

    #[test]
    fn preferred_values_keep_the_name_and_colour() {
        let marker = |start_sec, label: &str, colour_argb| Marker {
            index: 0,
            cue: ImportedCue {
                num: 0,
                start_sec,
                label: label.to_owned(),
                colour_argb,
                ..ImportedCue::default()
            },
        };
        let mut base = vec![marker(1.0, "Drop", 7)];
        overlay(&mut base, vec![marker(2.0, "", 0)]);
        assert_eq!(base, vec![marker(2.0, "Drop", 7)]);
    }

    #[test]
    fn colour_entry_uses_rgb_order_after_a_zero_byte() {
        assert_eq!(parse_colour(&[0, 0x12, 0x34, 0x56]), Some(0xff12_3456));
        assert_eq!(parse_colour(&[0, 0x00, 0x00, 0x00]), Some(0xff00_0000));
        assert_eq!(parse_colour(&[0, 1, 2]), None);
        assert_eq!(parse_colour(&[0, 1, 2, 3, 4]), None);
        // The first byte is ignored; some writers document it as unused rather than fixed zero.
        assert_eq!(parse_colour(&[9, 0x12, 0x34, 0x56]), Some(0xff12_3456));
    }
}
