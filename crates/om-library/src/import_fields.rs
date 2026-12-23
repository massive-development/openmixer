//! Strict readers for untrusted attribute values, shared by the importers. Unlike the lenient
//! parsers, a value that is not a plain number is "absent", so junk never becomes a cue at 0.

use crate::import_model::ImportReport;
use crate::xml::XmlElement;
use om_analysis::{MAX_GRID_BPM, MIN_GRID_BPM};

/// One week. Longer than any track, and small enough to stay exact as sample frames.
const MAX_SECONDS: f64 = 604_800.0;
const BPM_RANGE: std::ops::RangeInclusive<f64> = MIN_GRID_BPM..=MAX_GRID_BPM;
/// 9999-12-31; later timestamps are junk and would overflow date maths elsewhere.
const MAX_UNIX_SECONDS: i64 = 253_402_300_799;
const MAX_YEAR: i64 = 9999;
const MAX_STARS: i64 = 5;

/// The attribute as a finite number, or `None` when it is missing or not a number.
pub fn number(e: &XmlElement, name: &str) -> Option<f64> {
    let value = e.attribute(name)?.trim().parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// The attribute as a whole number, or `None` when it is missing or not one.
pub fn integer(e: &XmlElement, name: &str) -> Option<i64> {
    e.attribute(name)?.trim().parse().ok()
}

/// `value` when it can be a place in (or the length of) a track.
pub fn plausible_seconds(value: f64) -> Option<f64> {
    (0.0..=MAX_SECONDS).contains(&value).then_some(value)
}

/// `value` when it is a finite sample rate in the range audio files use (8 kHz to 384 kHz).
pub fn plausible_sample_rate(value: f64) -> Option<f64> {
    const RANGE: std::ops::RangeInclusive<f64> = 8_000.0..=384_000.0;
    RANGE.contains(&value).then_some(value)
}

/// `value` when it can anchor a beat grid, including a downbeat just before the file start.
pub fn plausible_grid_seconds(value: f64) -> Option<f64> {
    (-MAX_SECONDS..=MAX_SECONDS)
        .contains(&value)
        .then_some(value)
}

pub fn plausible_bpm(value: f64) -> Option<f64> {
    BPM_RANGE.contains(&value).then_some(value)
}

/// Track length, 0 (unknown) when unusable.
pub fn duration(e: &XmlElement, name: &str) -> f64 {
    number(e, name).and_then(plausible_seconds).unwrap_or(0.0)
}

/// A play count, 0 when unusable.
pub fn count(e: &XmlElement, name: &str) -> i32 {
    let value = integer(e, name).unwrap_or(0).max(0);
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// 0 (unknown) unless the number can be a year.
pub fn plausible_year(value: i64) -> i32 {
    if (1..=MAX_YEAR).contains(&value) {
        value as i32
    } else {
        0
    }
}

pub fn clamp_stars(value: i64) -> i32 {
    value.clamp(0, MAX_STARS) as i32
}

/// `0xRRGGBB` or `#RRGGBB` (or an 8-digit ARGB) as opaque ARGB; 0 when absent or unusable.
pub fn hex_colour_argb(text: &str) -> u32 {
    let text = text.trim();
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .or_else(|| text.strip_prefix('#'))
        .unwrap_or(text);
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return 0;
    }
    match hex.len() {
        6 => u32::from_str_radix(hex, 16)
            .ok()
            .map(|rgb| 0xff00_0000 | rgb)
            .unwrap_or(0),
        8 => u32::from_str_radix(hex, 16)
            .ok()
            .map(opaque_argb)
            .unwrap_or(0),
        _ => 0,
    }
}

/// Track colours are opaque: any alpha byte in the source is replaced by `0xFF`; 0 stays "none".
pub fn opaque_argb(value: u32) -> u32 {
    if value == 0 {
        0
    } else {
        0xff00_0000 | (value & 0x00ff_ffff)
    }
}

pub fn decimal_colour_argb(value: i64) -> u32 {
    u32::try_from(value).map(opaque_argb).unwrap_or(0)
}

/// Unix seconds as milliseconds; `None` when missing, zero or out of range.
pub fn unix_ms(e: &XmlElement, name: &str) -> Option<i64> {
    integer(e, name).and_then(unix_seconds_ms)
}

/// `None` when zero or out of range.
pub fn unix_seconds_ms(seconds: i64) -> Option<i64> {
    let usable = (1..=MAX_UNIX_SECONDS).contains(&seconds);
    usable.then(|| seconds * 1000)
}

/// 0-based hotcue pad from a source pad number whose first pad is `first`; -1 (no pad) when it is
/// outside the eight pads, because slots from 8 up belong to memory cues.
pub fn pad_slot(source: Option<i64>, first: i64) -> i32 {
    match source.and_then(|n| n.checked_sub(first)) {
        Some(slot) if (0..i64::from(crate::import_cues::FIRST_MEMORY_SLOT)).contains(&slot) => {
            slot as i32
        }
        _ => -1,
    }
}

/// Counts a cue or loop that cannot be used.
pub fn reject_cue(report: &mut ImportReport, path: &str) {
    report.errors += 1;
    report.note(format!("unusable cue in {path}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml::parse_xml;

    fn with_value(value: &str) -> XmlElement {
        parse_xml(&format!("<e v=\"{value}\"/>")).unwrap()
    }

    #[test]
    fn junk_numbers_are_absent_not_zero() {
        for junk in ["", "abc", "NaN", "inf", "-inf", "1e999", "12abc"] {
            assert_eq!(number(&with_value(junk), "v"), None, "{junk}");
            assert_eq!(duration(&with_value(junk), "v"), 0.0, "{junk}");
        }
        assert_eq!(number(&with_value(" 12.5 "), "v"), Some(12.5));
        assert_eq!(number(&with_value("1"), "missing"), None);
    }

    #[test]
    fn ranges_reject_negative_and_huge_values() {
        assert_eq!(plausible_seconds(-0.1), None);
        assert_eq!(plausible_seconds(1e300), None);
        assert_eq!(plausible_bpm(f64::INFINITY), None);
        assert_eq!(plausible_bpm(0.0), None);
        assert_eq!(count(&with_value("-3"), "v"), 0);
        assert_eq!(count(&with_value("99999999999"), "v"), i32::MAX);
        assert_eq!(plausible_year(-1), 0);
        assert_eq!(plausible_year(2_000_000), 0);
        assert_eq!(unix_ms(&with_value("9223372036854775807"), "v"), None);
        assert_eq!(
            unix_ms(&with_value("1583298367"), "v"),
            Some(1_583_298_367_000)
        );
    }

    #[test]
    fn pads_outside_the_eight_become_memory_cues() {
        assert_eq!(pad_slot(Some(0), 0), 0);
        assert_eq!(pad_slot(Some(8), 1), 7);
        assert_eq!(pad_slot(Some(9), 1), -1);
        assert_eq!(pad_slot(Some(-1), 0), -1);
        assert_eq!(pad_slot(Some(i64::MIN), 1), -1);
        assert_eq!(pad_slot(None, 0), -1);
    }

    #[test]
    fn colours_become_opaque_argb_and_junk_is_none() {
        assert_eq!(hex_colour_argb("0xFF007F"), 0xffff_007f);
        assert_eq!(hex_colour_argb("#00ff00"), 0xff00_ff00);
        assert_eq!(hex_colour_argb("0x0000FF"), 0xff00_00ff);
        assert_eq!(hex_colour_argb("0x80FF0000"), 0xffff_0000);
        assert_eq!(hex_colour_argb("0x000000"), 0xff00_0000);
        for junk in ["", "red", "0x12345", "0xGGGGGG", "123456789"] {
            assert_eq!(hex_colour_argb(junk), 0, "{junk}");
        }
        assert_eq!(decimal_colour_argb(4_294_901_760), 0xffff_0000);
        assert_eq!(decimal_colour_argb(0x00ff_0000), 0xffff_0000);
        assert_eq!(decimal_colour_argb(0x80ff_0000_i64), 0xffff_0000);
        assert_eq!(decimal_colour_argb(0), 0);
        assert_eq!(decimal_colour_argb(-1), 0);
    }

    #[test]
    fn grid_seconds_keep_negative_anchors_and_bpm_includes_boundaries() {
        assert_eq!(plausible_grid_seconds(-0.05), Some(-0.05));
        assert_eq!(plausible_grid_seconds(f64::NAN), None);
        assert_eq!(plausible_grid_seconds(1e300), None);
        assert_eq!(plausible_seconds(-0.05), None);
        assert_eq!(plausible_bpm(10.0), Some(10.0));
        assert_eq!(plausible_bpm(1000.0), Some(1000.0));
        assert_eq!(plausible_bpm(9.999), None);
        assert_eq!(plausible_bpm(1000.001), None);
    }

    #[test]
    fn sample_rates_must_be_finite_and_in_audio_range() {
        assert_eq!(plausible_sample_rate(8_000.0), Some(8_000.0));
        assert_eq!(plausible_sample_rate(44_100.0), Some(44_100.0));
        assert_eq!(plausible_sample_rate(384_000.0), Some(384_000.0));
        for bad in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e308,
            0.0,
            -44_100.0,
            7_999.0,
            384_001.0,
        ] {
            assert_eq!(plausible_sample_rate(bad), None, "{bad}");
        }
    }
}
