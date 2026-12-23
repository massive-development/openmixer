//! Structure picks on the zoomed strip: which section bands fall in the view, and where their
//! labels sit so they never overlap the cue flags, bar numbers or each other. Pure geometry; the
//! strip paints the bands behind the markers and the labels inside their own band.

use super::markers::{bar_number_top, CUE_STACK_STEP};
use super::View;

/// Opacity of a section's wash over the well, from the theme's ink.
pub const SECTION_FILL_ALPHA: f32 = 0.06;
/// Opacity of the line where a section starts.
pub const SECTION_EDGE_ALPHA: f32 = 0.32;
/// A section narrower than this (in px) keeps its region but drops its label.
pub const SECTION_LABEL_MIN_WIDTH_PX: f32 = 64.0;

/// One labelled section of a track, in source frames.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionSpan {
    pub label: String,
    pub start_frame: i64,
    pub end_frame: i64,
}

/// The visible part of a section in strip pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionBand {
    /// Index of the section in the deck's section list, for matching its overlay element.
    pub index: usize,
    pub label: String,
    /// Left and right edges, clipped to the view.
    pub x0: f32,
    pub x1: f32,
    /// Where the section starts before clipping; off-screen means no edge line is drawn.
    pub start_x: f32,
}

/// Where one section's label goes, inside its band and clear of the markers.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionLabel {
    pub x: f32,
    /// Room before the next section's edge; the label ellipses inside it.
    pub max_width: f32,
    pub top: f32,
}

/// A visible section and its label, when there is room for one.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionPlacement {
    pub band: SectionBand,
    pub label: Option<SectionLabel>,
}

/// The sections touching `view`, clipped to its width.
pub fn section_bands(spans: &[SectionSpan], view: &View) -> Vec<SectionBand> {
    if view.width.is_nan()
        || view.width <= 0.0
        || view.frames_per_pixel.is_nan()
        || view.frames_per_pixel <= 0.0
    {
        return Vec::new();
    }
    spans
        .iter()
        .enumerate()
        .filter(|(_, span)| span.end_frame > span.start_frame)
        .filter_map(|(index, span)| {
            let start_x = view.x_of_frame(span.start_frame);
            let end_x = view.x_of_frame(span.end_frame);
            if !start_x.is_finite() || !end_x.is_finite() {
                return None;
            }
            let left = start_x.max(0.0).min(view.width);
            let right = end_x.max(0.0).min(view.width);
            (right > left).then(|| SectionBand {
                index,
                label: span.label.clone(),
                x0: left as f32,
                x1: right as f32,
                start_x: start_x as f32,
            })
        })
        .collect()
}

/// The top of a section label in a strip `strip_height` px tall: centred when there is room,
/// clamped between the cue flag rows and the bar numbers. `None` when no clear band fits.
pub fn section_label_top(
    strip_height: f32,
    flag_rows: u8,
    label_height: f32,
    gap: f32,
) -> Option<f32> {
    if strip_height.is_nan()
        || strip_height <= 0.0
        || label_height.is_nan()
        || label_height <= 0.0
        || gap.is_nan()
        || gap < 0.0
    {
        return None;
    }
    let under_flags = f32::from(flag_rows) * CUE_STACK_STEP + gap;
    let above_numbers = bar_number_top(strip_height) - gap - label_height;
    if above_numbers < under_flags {
        return None;
    }
    Some(((strip_height - label_height) / 2.0).clamp(under_flags, above_numbers))
}

/// Each visible band with its label placement. Labels stay inside their own band, so neighbouring
/// sections never collide; narrow bands keep their region without a label.
pub fn section_placements(
    bands: &[SectionBand],
    strip_height: f32,
    flag_rows: u8,
    label_height: f32,
    gap: f32,
    min_width: f32,
) -> Vec<SectionPlacement> {
    let top = section_label_top(strip_height, flag_rows, label_height, gap);
    bands
        .iter()
        .map(|band| {
            let label = top.and_then(|top| {
                let x = band.x0 + gap;
                let max_width = band.x1 - gap - x;
                (max_width >= min_width).then_some(SectionLabel { x, max_width, top })
            });
            SectionPlacement {
                band: band.clone(),
                label,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View {
            centre_frame: 0,
            frames_per_pixel: 100.0,
            width: 800.0,
        }
    }

    fn span(label: &str, start_frame: i64, end_frame: i64) -> SectionSpan {
        SectionSpan {
            label: label.into(),
            start_frame,
            end_frame,
        }
    }

    #[test]
    fn empty_sections_have_no_bands() {
        assert!(section_bands(&[], &view()).is_empty());
        let bad = View {
            frames_per_pixel: 0.0,
            ..view()
        };
        assert!(section_bands(&[span("intro", 0, 1000)], &bad).is_empty());
    }

    #[test]
    fn bands_clip_to_the_view_and_skip_empty_or_off_screen_sections() {
        // frame 0 is x 400; the view covers -40_000..40_000.
        let spans = [
            span("before", -50_000, -10_000),
            span("main", -10_000, 10_000),
            span("outro", 10_000, 90_000),
            span("gone", 90_000, 100_000),
            span("empty", 0, 0),
        ];
        let bands = section_bands(&spans, &view());
        let extents: Vec<_> = bands
            .iter()
            .map(|b| (b.index, b.label.as_str(), b.x0, b.x1))
            .collect();
        assert_eq!(
            extents,
            vec![
                (0, "before", 0.0, 300.0),
                (1, "main", 300.0, 500.0),
                (2, "outro", 500.0, 800.0)
            ]
        );
        assert!(bands[0].start_x < 0.0, "before starts off-screen");
        assert_eq!(bands[1].start_x, 300.0);
    }

    #[test]
    fn labels_stay_clear_of_cue_flags_and_bar_numbers() {
        for height in [60.0f32, 74.0, 92.0, 120.0, 180.0] {
            for rows in 0..=2u8 {
                let Some(top) = section_label_top(height, rows, 11.0, 2.0) else {
                    continue;
                };
                assert!(top >= f32::from(rows) * CUE_STACK_STEP + 2.0);
                assert!(top + 11.0 <= bar_number_top(height) - 2.0);
            }
        }
        assert_eq!(
            section_label_top(20.0, 2, 11.0, 2.0),
            None,
            "no room at all"
        );
    }

    #[test]
    fn labels_sit_inside_their_own_band_and_narrow_bands_keep_only_their_region() {
        let bands = vec![
            SectionBand {
                index: 0,
                label: "intro".into(),
                x0: 0.0,
                x1: 50.0,
                start_x: 0.0,
            },
            SectionBand {
                index: 1,
                label: "main".into(),
                x0: 50.0,
                x1: 400.0,
                start_x: 50.0,
            },
        ];
        let placed = section_placements(&bands, 120.0, 1, 11.0, 4.0, 64.0);
        assert_eq!(placed.len(), 2);
        assert!(placed[0].label.is_none(), "50 px has no room for a label");
        assert_eq!(placed[1].label.as_ref().map(|l| l.x), Some(54.0));
        let label = placed[1].label.as_ref().expect("main has room");
        assert!(label.x >= placed[1].band.x0 && label.x + label.max_width <= placed[1].band.x1);
        assert!(placed[0].band.x1 <= label.x, "neighbours do not overlap");
    }

    #[test]
    fn right_edge_respects_gap_and_padding_at_both_density_steps() {
        // Roomy space-1 is 3 px, compact 2 px; the label's padding and right margin are both gap.
        for gap in [2.0f32, 3.0] {
            let bands = vec![SectionBand {
                index: 0,
                label: "outro".into(),
                x0: 700.0,
                x1: 800.0,
                start_x: 700.0,
            }];
            let placed = section_placements(&bands, 120.0, 0, 11.0, gap, 64.0);
            let label = placed[0].label.as_ref().expect("wide band keeps its label");
            assert_eq!(label.x, 700.0 + gap);
            assert_eq!(label.max_width, 800.0 - 2.0 * gap - 700.0);
            assert!(label.x + label.max_width <= 800.0 - gap);
            assert!(label.max_width >= 64.0);
        }
    }
}
