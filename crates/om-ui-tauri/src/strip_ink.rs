//! The colours and marker sizes of one deck's waveform lane, resolved from the theme by the same
//! `StripInk` the GPUI strip uses, so the shader and the overlays carry no colour of their own.
//! Built per deck by the composition root, before the window opens; the bar-number inset and
//! section-label gap follow the active density's spacing tokens.

use om_ui::theme::{Colour, Density, ThemeTokens};
use om_ui::waveform::{
    cue_colour, StripInk, WaveStyle, BAR_NUMBER_MIN_SPACING_PX, BAR_NUMBER_SIZE, CUE_FLAG_HEIGHT,
    CUE_FLAG_WIDTH, CUE_PALETTE, LOW_BAND_HIGH_ALPHA, OVERVIEW_PLAYED_SHADE_ALPHA, PENDING_ALPHA,
    PLAYHEAD_HALO, SECTION_LABEL_MIN_WIDTH_PX, VOCAL_REGION_EDGE_ALPHA, VOCAL_REGION_FILL_ALPHA,
};
use serde::Serialize;

/// One deck's Low-Band lane ink: colours as `#rrggbb`, alphas as separate numbers, sizes in px.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StripInkDto {
    pub well: String,
    pub body: String,
    pub highs: String,
    /// Dim placeholder colour and opacity for missing waveform audio.
    pub pending: String,
    pub pending_alpha: f32,
    /// Opacity of the high band over the body, as GPUI's `low_band_layers` draws it.
    pub highs_alpha: f32,
    /// Covers the overview's played part (the zoomed lanes are not shaded); `None` when the style
    /// dims it by `playedBrightness` instead.
    pub played_shade: Option<String>,
    pub played_shade_alpha: Option<f32>,
    pub grid_bar: String,
    pub grid_bar_alpha: f32,
    pub grid_beat: String,
    pub grid_beat_alpha: f32,
    pub playhead: String,
    /// The well-coloured edge either side of the playhead; `None` in Low-Band.
    pub playhead_halo: Option<String>,
    pub playhead_halo_width: f32,
    pub playhead_width: f32,
    pub cue_guide: String,
    pub cue_guide_alpha: f32,
    pub main_cue: String,
    pub cues: Vec<String>,
    /// Theme tokens a cue flag can pick its text from, for contrast against a stored colour.
    pub text_primary: String,
    pub on_accent: String,
    /// Structure section wash and edge, from the strip ink.
    pub section_fill: String,
    pub section_fill_alpha: f32,
    pub section_edge: String,
    pub section_edge_alpha: f32,
    /// A section label's text on the well chip behind it.
    pub section_label: String,
    pub section_label_bg: String,
    pub section_label_size: f32,
    pub section_label_gap: f32,
    pub section_label_min_width_px: f32,
    /// Vocal-activity overlay wash and edge, from the strip ink.
    pub vocal_region: String,
    pub vocal_region_fill_alpha: f32,
    pub vocal_region_edge_alpha: f32,
    pub bar_number_size: f32,
    pub bar_number_inset: f32,
    pub bar_number_min_spacing_px: f32,
    pub cue_flag_width: f32,
    pub cue_flag_height: f32,
}

/// Deck `deck`'s lane ink in the default Low-Band style under theme `tokens` at Roomy density.
/// Prefer [`strip_ink_dto_for`] with the active density so overlay spacing matches the CSS.
pub fn strip_ink_dto(tokens: &ThemeTokens, deck: usize) -> StripInkDto {
    strip_ink_dto_style(tokens, Density::Roomy, WaveStyle::LowBand, deck)
}

/// Deck `deck`'s lane ink at `density`; `bar_number_inset` and `section_label_gap` come from that
/// density's space-2 and space-1 tokens, the same values the front end uses for the strip's CSS
/// (`--om-density-space-2` and `--om-density-space-1`), and are sent here so placement and CSS
/// read one source instead of two.
pub fn strip_ink_dto_for(tokens: &ThemeTokens, density: Density, deck: usize) -> StripInkDto {
    strip_ink_dto_style(tokens, density, WaveStyle::LowBand, deck)
}

fn strip_ink_dto_style(
    tokens: &ThemeTokens,
    density: Density,
    style: WaveStyle,
    deck: usize,
) -> StripInkDto {
    let ink = StripInk::new(tokens, style, deck);
    let palette = ink.palette();
    let space = tokens.metrics(density).space;
    StripInkDto {
        well: hex(ink.well),
        body: hex(palette.low),
        highs: hex(palette.high),
        pending: hex(ink.pending),
        pending_alpha: PENDING_ALPHA,
        highs_alpha: LOW_BAND_HIGH_ALPHA,
        played_shade: ink.played_shade.map(hex),
        played_shade_alpha: ink.played_shade.map(|_| OVERVIEW_PLAYED_SHADE_ALPHA),
        grid_bar: hex(ink.grid(true)),
        grid_bar_alpha: ink.grid(true).alpha(),
        grid_beat: hex(ink.grid(false)),
        grid_beat_alpha: ink.grid(false).alpha(),
        playhead: hex(ink.playhead),
        playhead_halo: ink.halo.map(hex),
        playhead_halo_width: PLAYHEAD_HALO,
        playhead_width: ink.playhead_width,
        cue_guide: hex(ink.cue_guide()),
        cue_guide_alpha: ink.cue_guide().alpha(),
        main_cue: hex(ink.main_cue),
        cues: (0..CUE_PALETTE.len()).map(|i| hex(cue_colour(i))).collect(),
        text_primary: hex(tokens.text_primary),
        on_accent: hex(tokens.on_accent),
        section_fill: hex(ink.section_fill()),
        section_fill_alpha: ink.section_fill().alpha(),
        section_edge: hex(ink.section_edge()),
        section_edge_alpha: ink.section_edge().alpha(),
        section_label: hex(ink.section_label()),
        section_label_bg: hex(ink.well),
        section_label_size: tokens.type_label,
        section_label_gap: space[0],
        section_label_min_width_px: SECTION_LABEL_MIN_WIDTH_PX,
        vocal_region: hex(ink.vocal_region_fill()),
        vocal_region_fill_alpha: VOCAL_REGION_FILL_ALPHA,
        vocal_region_edge_alpha: VOCAL_REGION_EDGE_ALPHA,
        ..marker_metrics(space[1])
    }
}

// The marker sizes are the GPUI strip's constants; the bar number's bottom inset follows the
// active density's space-2 (passed in) so the CSS and the section-label geometry agree.
fn marker_metrics(bar_number_inset: f32) -> StripInkDto {
    StripInkDto {
        bar_number_size: BAR_NUMBER_SIZE,
        bar_number_inset,
        bar_number_min_spacing_px: BAR_NUMBER_MIN_SPACING_PX,
        cue_flag_width: CUE_FLAG_WIDTH,
        cue_flag_height: CUE_FLAG_HEIGHT,
        ..StripInkDto::default()
    }
}

/// `#rrggbb`; the alpha travels separately.
fn hex(c: Colour) -> String {
    format!("#{:06x}", c.argb() & 0x00FF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark_deck(deck: usize) -> (StripInk, StripInkDto) {
        let t = ThemeTokens::builtin_dark();
        (
            StripInk::new(&t, WaveStyle::LowBand, deck),
            strip_ink_dto_for(&t, Density::Roomy, deck),
        )
    }

    #[test]
    fn deck_a_body_is_its_accent_on_the_dark_theme() {
        let (ink, dto) = dark_deck(0);
        assert_eq!(dto.body, "#e3a24f", "the dark theme's deck A accent");
        assert_eq!(dto.body, hex(ink.palette().low));
        assert_eq!(dto.highs, hex(ink.palette().high));
        assert_eq!(dto.highs_alpha, LOW_BAND_HIGH_ALPHA);
        assert_eq!(dto.well, hex(ink.well));
        assert_eq!(dto.pending, hex(ink.pending));
        assert_eq!(dto.pending_alpha, PENDING_ALPHA);
        assert_eq!(
            dto.pending,
            hex(ThemeTokens::builtin_dark().text_muted),
            "dim placeholder uses the theme token"
        );
    }

    #[test]
    fn lines_carry_the_strip_ink_colours_and_alphas() {
        let (ink, dto) = dark_deck(1);
        assert_eq!(dto.playhead, hex(ink.playhead));
        assert_eq!(dto.playhead_width, ink.playhead_width);
        assert_eq!(dto.playhead_halo, None, "Low-Band has no halo");
        assert_eq!(dto.grid_bar, hex(ink.grid(true)));
        assert_eq!(dto.grid_bar_alpha, ink.grid(true).alpha());
        assert_eq!(dto.grid_beat_alpha, ink.grid(false).alpha());
        assert!(
            dto.grid_bar_alpha > dto.grid_beat_alpha,
            "bars read stronger"
        );
        assert_eq!(dto.cue_guide, hex(ink.cue_guide()));
        assert_eq!(dto.cue_guide_alpha, ink.cue_guide().alpha());
    }

    #[test]
    fn main_cue_follows_the_theme_on_dark_and_light() {
        let dark = ThemeTokens::builtin_dark();
        assert_eq!(strip_ink_dto(&dark, 0).main_cue, hex(dark.main_cue));

        let light_json = om_ui::theme::BUILTIN_THEMES
            .iter()
            .find(|(name, _)| *name == "openmixer-daylight.json")
            .expect("daylight theme")
            .1;
        let light = om_ui::theme::parse_theme(light_json)
            .expect("parses")
            .tokens;
        let ink = StripInk::new(&light, WaveStyle::LowBand, 0);
        let dto = strip_ink_dto(&light, 0);
        assert_eq!(dto.main_cue, hex(ink.main_cue));
        assert_ne!(dto.main_cue, hex(light.main_cue));
    }

    #[test]
    fn the_played_part_is_shaded_in_the_ground_colour() {
        let t = ThemeTokens::builtin_dark();
        let dto = strip_ink_dto_for(&t, Density::Roomy, 0);
        assert_eq!(dto.played_shade, Some(hex(t.ground)));
        assert_eq!(dto.played_shade_alpha, Some(OVERVIEW_PLAYED_SHADE_ALPHA));
    }

    #[test]
    fn cues_and_markers_come_from_the_strip_constants() {
        let (ink, dto) = dark_deck(0);
        let expected: Vec<String> = CUE_PALETTE.iter().map(|c| hex(*c)).collect();
        assert_eq!(dto.cues, expected);
        assert_eq!(dto.main_cue, hex(ink.main_cue));
        assert_eq!(dto.main_cue, hex(ThemeTokens::builtin_dark().main_cue));
        assert_eq!(dto.text_primary, "#ece8df");
        assert_eq!(dto.on_accent, "#121211");
        assert_eq!(dto.bar_number_size, BAR_NUMBER_SIZE);
        assert_eq!(dto.bar_number_min_spacing_px, BAR_NUMBER_MIN_SPACING_PX);
        assert_eq!(
            (dto.cue_flag_width, dto.cue_flag_height),
            (CUE_FLAG_WIDTH, CUE_FLAG_HEIGHT)
        );
    }

    #[test]
    fn sections_take_the_strip_ink_and_theme_metrics() {
        let t = ThemeTokens::builtin_dark();
        let (ink, dto) = dark_deck(0);
        let space = t.metrics(Density::Roomy).space;
        assert_eq!(dto.section_fill, hex(ink.section_fill()));
        assert_eq!(dto.section_fill_alpha, ink.section_fill().alpha());
        assert_eq!(dto.section_edge, hex(ink.section_edge()));
        assert_eq!(dto.section_edge_alpha, ink.section_edge().alpha());
        assert_eq!(dto.section_label, hex(ink.section_label()));
        assert_eq!(dto.section_label_bg, hex(ink.well));
        assert_eq!(dto.section_label_size, t.type_label);
        assert_eq!(dto.section_label_gap, space[0]);
        assert_eq!(dto.section_label_min_width_px, SECTION_LABEL_MIN_WIDTH_PX);
        assert_eq!(dto.bar_number_inset, space[1]);
        assert_eq!(
            om_ui::waveform::BAR_NUMBER_INSET,
            6.0,
            "the GPUI strip's own constant is unchanged"
        );
        assert!(dto.section_edge_alpha > dto.section_fill_alpha);
    }

    #[test]
    fn vocal_region_ink_takes_the_theme_token_and_alpha_separately() {
        for (name, json) in om_ui::theme::BUILTIN_THEMES {
            let t = om_ui::theme::parse_theme(json).expect("parses").tokens;
            let ink = StripInk::new(&t, WaveStyle::LowBand, 0);
            let dto = strip_ink_dto(&t, 0);
            assert_eq!(dto.vocal_region, hex(ink.vocal_region_fill()), "{name}");
            assert_eq!(dto.vocal_region_fill_alpha, VOCAL_REGION_FILL_ALPHA);
            assert_eq!(dto.vocal_region_edge_alpha, VOCAL_REGION_EDGE_ALPHA);
            assert!(dto.vocal_region_fill_alpha > 0.0);
            assert!(dto.vocal_region_edge_alpha > dto.vocal_region_fill_alpha);
            let contrast = om_ui::style::contrast_ratio(ink.vocal_region, ink.well);
            assert!(contrast >= 3.0, "{name}: overlay contrast {contrast:.2}");
        }
    }

    #[test]
    fn roomy_and_compact_density_move_the_overlay_spacing_together() {
        let t = ThemeTokens::builtin_dark();
        let roomy = strip_ink_dto_for(&t, Density::Roomy, 0);
        let compact = strip_ink_dto_for(&t, Density::Compact, 0);
        let r = t.metrics(Density::Roomy).space;
        let c = t.metrics(Density::Compact).space;
        assert_eq!(roomy.section_label_gap, r[0]);
        assert_eq!(roomy.bar_number_inset, r[1]);
        assert_eq!(compact.section_label_gap, c[0]);
        assert_eq!(compact.bar_number_inset, c[1]);
        assert!(compact.section_label_gap < roomy.section_label_gap);
        assert!(compact.bar_number_inset < roomy.bar_number_inset);
    }

    #[test]
    fn section_ink_and_labels_hold_on_every_builtin_theme_and_style() {
        for (name, json) in om_ui::theme::BUILTIN_THEMES {
            let t = om_ui::theme::parse_theme(json).expect("parses").tokens;
            for style in WaveStyle::ALL {
                for deck in 0..4 {
                    let ink = StripInk::new(&t, style, deck);
                    let dto = strip_ink_dto_style(&t, Density::Roomy, style, deck);
                    assert_eq!(
                        dto.section_fill,
                        hex(ink.section_fill()),
                        "{name} {style:?}"
                    );
                    assert_eq!(dto.section_fill_alpha, ink.section_fill().alpha());
                    assert_eq!(dto.section_edge, hex(ink.section_edge()));
                    assert_eq!(dto.section_edge_alpha, ink.section_edge().alpha());
                    assert_eq!(dto.section_label, hex(ink.section_label()));
                    assert_eq!(dto.section_label_bg, hex(ink.well));
                    let contrast = om_ui::style::contrast_ratio(ink.section_label(), ink.well);
                    assert!(
                        contrast >= 4.5,
                        "{name} {style:?} deck {deck}: section label contrast {contrast:.2}"
                    );
                }
            }
        }
    }

    #[test]
    fn serialises_in_camel_case_with_nulls_for_missing_colours() {
        let (_, dto) = dark_deck(0);
        let json = serde_json::to_value(&dto).unwrap();
        assert_eq!(json["playheadHalo"], serde_json::Value::Null);
        assert!(json["gridBarAlpha"].is_number());
        assert_eq!(json["cues"].as_array().map(Vec::len), Some(8));
        assert!(json["sectionFill"].is_string());
        assert_eq!(json["sectionLabelSize"], 11.0);
        assert_eq!(json["sectionLabelMinWidthPx"], 64.0);
        assert_eq!(json["sectionLabelGap"], 3.0);
        assert_eq!(json["barNumberInset"], 5.0);
    }
}
