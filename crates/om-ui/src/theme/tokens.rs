//! Theme tokens: colours, spacing, shape, type scale, widget metrics and translucency. The built-in dark theme is defined here too.

use super::density::{Density, DensityMetrics};

/// An ARGB colour, stored as `0xAARRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Colour(u32);

impl Colour {
    pub const fn from_argb(argb: u32) -> Self {
        Self(argb)
    }

    pub const fn argb(self) -> u32 {
        self.0
    }

    /// Alpha in 0..=1.
    pub fn alpha(self) -> f32 {
        (self.0 >> 24) as f32 / 255.0
    }

    pub fn is_transparent(self) -> bool {
        self.0 >> 24 == 0
    }

    /// Same colour with alpha set to `alpha` (0..=1, quantised to 8 bits).
    pub fn with_alpha(self, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
        Self((self.0 & 0x00FF_FFFF) | (a << 24))
    }

    /// Same colour with its alpha multiplied by `factor`.
    pub fn with_multiplied_alpha(self, factor: f32) -> Self {
        self.with_alpha(self.alpha() * factor)
    }

    /// Weighted blend of `parts` in RGB (alpha blends the same way). Weights need not sum to 1; a
    /// zero or negative total returns the first colour.
    pub fn mix(parts: &[(Colour, f32)]) -> Colour {
        let total: f32 = parts.iter().map(|(_, w)| w.max(0.0)).sum();
        let Some((first, _)) = parts.first() else {
            return Colour(0);
        };
        if total <= f32::EPSILON {
            return *first;
        }
        let mut channels = [0.0_f32; 4];
        for (colour, weight) in parts {
            let w = weight.max(0.0) / total;
            for (i, shift) in [24u32, 16, 8, 0].into_iter().enumerate() {
                channels[i] += ((colour.0 >> shift) & 0xFF) as f32 * w;
            }
        }
        let [a, r, g, b] = channels.map(|c| c.round().clamp(0.0, 255.0) as u32);
        Colour((a << 24) | (r << 16) | (g << 8) | b)
    }

    /// Largest channel as 0..=1.
    pub fn brightness(self) -> f32 {
        let r = (self.0 >> 16) & 0xFF;
        let g = (self.0 >> 8) & 0xFF;
        let b = self.0 & 0xFF;
        r.max(g).max(b) as f32 / 255.0
    }
}

/// One point of the waveform hue curve: where on the centroid axis, which hue (degrees, unwrapped
/// so the curve can run past 360), and how much of the saturation and lightness the column keeps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveStop {
    pub pos: f32,
    pub hue: f32,
    pub saturation: f32,
    pub lightness: f32,
}

const fn stop(pos: f32, hue: f32, saturation: f32, lightness: f32) -> WaveStop {
    WaveStop {
        pos,
        hue,
        saturation,
        lightness,
    }
}

/// Every design token one theme sets. Field names are snake case.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeTokens {
    /// Window background (Matte Ground).
    pub ground: Colour,
    /// Faceplate panel, control face (buttons, pads, knob bodies), its hover step, and the
    /// recessed Ink Well that holds waveforms and meters.
    pub surface: Colour,
    pub surface_raised: Colour,
    pub surface_hover: Colour,
    pub well: Colour,
    /// Etched 1px line between and around parts. Decorative; anything that must be *found* (a
    /// control's outline, a marker) uses `border_strong` (>= 3:1).
    pub border: Colour,
    /// Graphic edge: >= 3:1 on panel and control, for edges that are the only cue.
    pub border_strong: Colour,
    /// Keyboard focus ring; >= 3:1 on every surface.
    pub focus_ring: Colour,
    /// The 1px top highlight on raised faces, drawn at `edge_highlight_alpha`.
    pub highlight: Colour,
    pub shadow: Colour,
    pub text_primary: Colour,
    pub text_secondary: Colour,
    pub text_muted: Colour,
    /// Text drawn on an accent fill.
    pub on_accent: Colour,
    pub meter_low: Colour,
    pub meter_mid: Colour,
    pub meter_high: Colour,
    /// Signal red: the playhead and the recording state, nothing else.
    pub playhead: Colour,
    /// Semantic colours (chrome and state; never a deck identity and never waveform). The
    /// waveform's cue flags and loop region take the deck colour (comp 4a), not these.
    /// Cue chrome.
    pub cue: Colour,
    /// The main cue marker on the waveform and overview.
    pub main_cue: Colour,
    /// Vocal-activity overlay on the waveform and overview.
    pub vocal_region: Colour,
    /// Loop chrome.
    pub loop_mark: Colour,
    /// Pad function colours (#155): a one-shot, a gate and a loop, beside each pad's icon and word.
    /// They name a function, never a deck.
    pub pad_one_shot: Colour,
    pub pad_gate: Colour,
    pub pad_loop: Colour,
    /// Sync engaged.
    pub sync_on: Colour,
    /// Something needs attention: failures, dropouts, low disk. Amber, never the playhead's red.
    pub warning: Colour,
    /// Clip, error and record.
    pub danger: Colour,
    pub master: Colour,
    /// BPM, key and time numerals, and the dimmer colour of their unit labels.
    pub readout: Colour,
    pub readout_dim: Colour,
    /// Menus, tooltips and the header strip.
    pub popup: Colour,
    /// Tint of a deck or pad a library track is dragged over.
    pub drop_target: Colour,
    /// Neutral tint of a selected row (never a deck accent).
    pub selection: Colour,
    /// One per deck or channel; indices wrap. Never empty in a usable theme.
    pub accents: Vec<Colour>,

    // Spacing scale (px) and shape.
    pub gap: i32,
    pub pad: i32,
    pub inner_gap: i32,
    /// Smallest size of a button or pad, and of any mouse-only target (px).
    pub min_target: f32,
    pub min_pointer_target: f32,
    pub card_radius: f32,
    pub control_radius: f32,

    // Type scale (px), the tiers of DESIGN.md; see [`crate::theme::TypeRole`] for family and weight.
    /// Wordmark and page titles, and section headings (display family, never below 21).
    pub type_display: f32,
    pub type_headline: f32,
    /// Interface text and prose (never below 12), and control labels (never below 11).
    pub type_body: f32,
    pub type_label: f32,
    /// Values in mono, and the primary readouts (BPM, key, time).
    pub type_numeral: f32,
    pub type_numeral_large: f32,
    /// The fader dB scale ticks: the one text below the label size.
    pub type_scale: f32,

    // Deck widget metrics (px) and overlay strengths (0..1 alpha).
    pub deck_header_height: f32,
    pub deck_overview_height: f32,
    pub deck_transport_height: f32,
    pub deck_row_height: f32,
    pub deck_pitch_width: f32,
    pub deck_min_zoom_height: f32,
    pub deck_readout_width: f32,
    pub deck_range_box_height: f32,
    /// Waveform marks (comp 4a): playhead and cue guide widths, the cue guide's share of the deck
    /// colour, bar and beat lines' share of the text colour, the loop fill's of the deck colour.
    pub playhead_width: f32,
    pub cue_marker_width: f32,
    pub cue_guide_alpha: f32,
    pub grid_bar_alpha: f32,
    pub grid_beat_alpha: f32,
    pub loop_active_alpha: f32,
    pub loop_idle_alpha: f32,
    /// An "on" control: deck hue tinted over the control face and its border, and both on hover.
    pub deck_tint_alpha: f32,
    pub deck_border_alpha: f32,
    pub deck_tint_hover_alpha: f32,
    pub deck_border_hover_alpha: f32,
    /// Share of the deck hue mixed into the line colour around the selected deck.
    pub deck_selected_alpha: f32,

    // Mixer metrics (px) and meter ballistics (dB / seconds); meter_clip_level is a linear peak.
    pub mixer_knob_height: f32,
    pub mixer_button_height: f32,
    pub mixer_meter_width: f32,
    pub mixer_master_width: f32,
    pub mixer_tab_height: f32,
    pub mixer_crossfader_height: f32,
    pub mixer_cue_height: f32,
    pub meter_floor_db: f32,
    pub meter_mid_db: f32,
    pub meter_high_db: f32,
    pub meter_clip_level: f32,
    pub meter_hold_seconds: f32,
    pub meter_clip_seconds: f32,
    pub mixer_title_height: f32,
    pub mixer_fader_width: f32,
    pub mixer_curve_width: f32,
    pub mixer_fx_box_width: f32,
    pub mixer_fx_enable_width: f32,
    pub mixer_page_button_width: f32,
    pub mixer_pad_x: f32,
    pub mixer_pad_y: f32,
    pub mixer_accent_dot: f32,
    pub meter_segment: f32,
    pub meter_segment_gap: f32,
    pub meter_hold_tick_height: f32,

    // Library browser metrics (px) and row tint strengths (0..1 alpha).
    pub library_row_height: f32,
    pub library_header_height: f32,
    pub library_sidebar_width: f32,
    pub library_toolbar_height: f32,
    pub library_button_width: f32,
    pub library_sidebar_row_height: f32,
    pub library_rating_dot: f32,
    pub library_search_min_width: f32,
    pub library_compat_alpha: f32,
    pub library_stripe_alpha: f32,
    pub library_drop_alpha: f32,

    // Settings panel metrics (px) and the dimming of the window behind it (0..1 alpha).
    pub settings_panel_width: f32,
    pub settings_panel_height: f32,
    pub settings_tab_height: f32,
    pub settings_row_height: f32,
    pub settings_label_width: f32,
    pub settings_button_width: f32,
    pub settings_dim_alpha: f32,

    // Control chrome (px) and disabled-state strength (0..1 alpha), shared by every control kind.
    pub border_width: f32,
    pub focus_border_width: f32,
    pub thumb_size: f32,
    pub inset_small: f32,
    pub inset_large: f32,
    pub bar_radius: f32,
    pub lamp_height: f32,
    pub meter_headroom: f32,
    pub disabled_alpha: f32,
    /// Strength (0..1 alpha) of the etched line (`border`) and of the top highlight (`highlight`).
    pub edge_line_alpha: f32,
    pub edge_highlight_alpha: f32,

    // Roomy and Compact metric sets; see [`ThemeTokens::metrics`].
    pub roomy: DensityMetrics,
    pub compact: DensityMetrics,

    // Waveform colour (`waveform` section): the hue curve and the limits that keep it legible.
    // unused since the band palette; remove in a theme cleanup
    /// Hue curve over the centroid axis (0..1, log frequency); positions rise strictly.
    pub wave_stops: Vec<WaveStop>,
    /// Ceiling on saturation after the spread and curve scales (0..1).
    pub wave_saturation_max: f32,
    /// Lightness at the loudness floor, and the ceiling any column can reach (0..1).
    pub wave_lightness_min: f32,
    pub wave_lightness_max: f32,
    /// Loudness (dBFS RMS) that maps to the lightest and the dimmest column.
    pub wave_floor_db: f32,
    /// Spectral spread (octaves) where saturation starts to fall, and where it has fallen all the
    /// way to `wave_spread_saturation` of its value.
    pub wave_spread_narrow: f32,
    pub wave_spread_wide: f32,
    pub wave_spread_saturation: f32,
    // The one small drop under raised controls, and motion.
    pub shadow_blur: f32,
    pub shadow_offset_y: f32,
    pub motion_fast_ms: f32,
    pub motion_base_ms: f32,

    /// Font families (registered by the front end): wordmark and headings, interface text, and
    /// every number. `tabular_numerals` asks the body family for `tnum`.
    pub font_display: String,
    pub font_body: String,
    pub font_mono: String,
    pub tabular_numerals: bool,
    /// Reduced-motion preference: transitions collapse to zero length.
    pub reduced_motion: bool,

    /// Scales the alpha of surface, raised and hover (glass strength).
    pub surface_opacity: f32,
    /// Default backdrop opacity before a window asks for less.
    pub backdrop_opacity: f32,
}

impl ThemeTokens {
    /// The built-in dark theme. Also the fallback for anything a theme file leaves out.
    pub fn builtin_dark() -> Self {
        Self {
            // DESIGN.md front matter (dark). Semantic roles it does not name (cue, loop, sync,
            // master, popup, drop target) reuse its neutrals until Phases 3 and 4.
            ground: Colour::from_argb(0xFF12_1211),
            surface: Colour::from_argb(0xFF18_1816),
            surface_raised: Colour::from_argb(0xFF22_211E),
            surface_hover: Colour::from_argb(0xFF2B_2A26),
            well: Colour::from_argb(0xFF0A_0A09),
            border: Colour::from_argb(0xFF30_2E2A),
            border_strong: Colour::from_argb(0xFF75_716A),
            focus_ring: Colour::from_argb(0xFFEC_E8DF),
            highlight: Colour::from_argb(0xFFFF_FFFF),
            shadow: Colour::from_argb(0x8000_0000),
            text_primary: Colour::from_argb(0xFFEC_E8DF),
            text_secondary: Colour::from_argb(0xFFBA_B4A7),
            text_muted: Colour::from_argb(0xFF9D_978B),
            on_accent: Colour::from_argb(0xFF12_1211),
            // Grey ramp, amber above -3 dB: red stays for the playhead and recording (ADR 0008).
            meter_low: Colour::from_argb(0xFF9D_978B),
            meter_mid: Colour::from_argb(0xFFBA_B4A7),
            meter_high: Colour::from_argb(0xFFF0_C23B),
            playhead: Colour::from_argb(0xFFEF_5A3F),
            cue: Colour::from_argb(0xFFEC_E8DF),
            main_cue: Colour::from_argb(0xFFFF_9C78),
            vocal_region: Colour::from_argb(0xFFB6_9CFF),
            loop_mark: Colour::from_argb(0xFF9D_978B),
            pad_one_shot: Colour::from_argb(0xFFD9_8FD0),
            pad_gate: Colour::from_argb(0xFFD6_D265),
            pad_loop: Colour::from_argb(0xFF4F_C4B8),
            sync_on: Colour::from_argb(0xFFEC_E8DF),
            // The meters' amber: a warning in the text colour did not stand out.
            warning: Colour::from_argb(0xFFF0_C23B),
            danger: Colour::from_argb(0xFFEF_5A3F),
            master: Colour::from_argb(0xFFEC_E8DF),
            popup: Colour::from_argb(0xFF22_211E),
            drop_target: Colour::from_argb(0x1FEC_E8DF),
            selection: Colour::from_argb(0xFFEC_E8DF),
            readout: Colour::from_argb(0xFFEC_E8DF),
            readout_dim: Colour::from_argb(0xFFBA_B4A7),
            accents: builtin_accents(),

            // Fibonacci steps (SPACE_SCALE): card pad and card gap 13, in-group 8.
            gap: 13,
            pad: 13,
            inner_gap: 8,
            min_target: 44.0,
            min_pointer_target: 32.0,
            card_radius: 3.0,
            control_radius: 2.0,

            // DESIGN.md type scale: display 34, headline 21, body 13, label 11, numerals 13 and 21.
            type_display: 34.0,
            type_headline: 21.0,
            type_body: 13.0,
            type_label: 11.0,
            type_numeral: 13.0,
            type_numeral_large: 21.0,
            type_scale: 10.0,

            deck_header_height: 52.0,
            deck_overview_height: 40.0,
            deck_transport_height: 32.0,
            deck_row_height: 40.0,
            deck_pitch_width: 84.0,
            deck_min_zoom_height: 60.0,
            deck_readout_width: 78.0,
            deck_range_box_height: 24.0,
            playhead_width: 2.0,
            cue_marker_width: 1.0,
            cue_guide_alpha: 0.45,
            grid_bar_alpha: 0.14,
            grid_beat_alpha: 0.05,
            loop_active_alpha: 0.14,
            loop_idle_alpha: 0.08,
            deck_tint_alpha: 0.22,
            deck_border_alpha: 0.70,
            deck_tint_hover_alpha: 0.32,
            deck_border_hover_alpha: 0.85,
            deck_selected_alpha: 0.40,

            mixer_knob_height: 70.0,
            mixer_button_height: 26.0,
            mixer_meter_width: 12.0,
            mixer_master_width: 92.0,
            mixer_tab_height: 32.0,
            mixer_crossfader_height: 46.0,
            mixer_cue_height: 46.0,
            meter_floor_db: -48.0,
            meter_mid_db: -12.0,
            meter_high_db: -3.0,
            meter_clip_level: 0.99,
            meter_hold_seconds: 1.0,
            meter_clip_seconds: 2.0,
            mixer_title_height: 22.0,
            mixer_fader_width: 58.0,
            mixer_curve_width: 128.0,
            mixer_fx_box_width: 150.0,
            mixer_fx_enable_width: 56.0,
            mixer_page_button_width: 80.0,
            mixer_pad_x: 6.0,
            mixer_pad_y: 10.0,
            mixer_accent_dot: 8.0,
            meter_segment: 4.0,
            meter_segment_gap: 1.0,
            meter_hold_tick_height: 2.0,

            library_row_height: 32.0,
            library_header_height: 32.0,
            library_sidebar_width: 190.0,
            library_toolbar_height: 40.0,
            library_button_width: 78.0,
            library_sidebar_row_height: 32.0,
            library_rating_dot: 5.0,
            library_search_min_width: 160.0,
            library_compat_alpha: 0.22,
            library_stripe_alpha: 0.04,
            library_drop_alpha: 0.18,

            settings_panel_width: 760.0,
            settings_panel_height: 540.0,
            settings_tab_height: 32.0,
            settings_row_height: 32.0,
            settings_label_width: 150.0,
            settings_button_width: 96.0,
            settings_dim_alpha: 0.55,

            border_width: 1.0,
            focus_border_width: 2.0,
            thumb_size: 12.0,
            inset_small: 2.0,
            inset_large: 4.0,
            bar_radius: 2.0,
            lamp_height: 8.0,
            meter_headroom: 14.0,
            disabled_alpha: 0.4,
            edge_line_alpha: 1.0,
            edge_highlight_alpha: 0.08,

            roomy: DensityMetrics::roomy(),
            compact: DensityMetrics::compact(),

            wave_stops: builtin_wave_stops(),
            wave_saturation_max: 0.9,
            wave_lightness_min: 0.2,
            wave_lightness_max: 0.88,
            wave_floor_db: -42.0,
            wave_spread_narrow: 1.0,
            wave_spread_wide: 3.5,
            wave_spread_saturation: 0.5,
            shadow_blur: 3.0,
            shadow_offset_y: 2.0,
            motion_fast_ms: 90.0,
            motion_base_ms: 180.0,

            font_display: DISPLAY_FONT_FAMILY.to_owned(),
            font_body: BODY_FONT_FAMILY.to_owned(),
            font_mono: MONO_FONT_FAMILY.to_owned(),
            tabular_numerals: true,
            reduced_motion: false,

            surface_opacity: 1.0,
            backdrop_opacity: 1.0,
        }
    }

    /// Accent for a deck or channel. Indices wrap in both directions; an empty palette falls back
    /// to the built-in accents so this never fails.
    pub fn accent_for(&self, index: i32) -> Colour {
        let palette: &[Colour] = if self.accents.is_empty() {
            &BUILTIN_ACCENTS
        } else {
            &self.accents
        };
        let n = palette.len() as i32;
        palette[(index.rem_euclid(n)) as usize]
    }

    /// The record dot and recording state share the playhead's signal red (the Signal Rule).
    pub fn record_red(&self) -> Colour {
        self.playhead
    }

    /// The metric set for `density`.
    pub fn metrics(&self, density: Density) -> &DensityMetrics {
        match density {
            Density::Roomy => &self.roomy,
            Density::Compact => &self.compact,
        }
    }

    /// Surface colour with the theme's glass strength applied.
    pub fn surface_scaled(&self) -> Colour {
        self.surface.with_multiplied_alpha(self.surface_opacity)
    }

    /// Raised-surface colour with the theme's glass strength applied.
    pub fn surface_raised_scaled(&self) -> Colour {
        self.surface_raised
            .with_multiplied_alpha(self.surface_opacity)
    }

    /// Hover-surface colour with the theme's glass strength applied.
    pub fn surface_hover_scaled(&self) -> Colour {
        self.surface_hover
            .with_multiplied_alpha(self.surface_opacity)
    }
}

/// Family names of the bundled fonts (`resources/fonts`): Sansation (SIL OFL 1.1), Source Sans 3
/// (SIL OFL 1.1) and Ubuntu Mono (Ubuntu Font Licence 1.0).
pub const DISPLAY_FONT_FAMILY: &str = "Sansation";
pub const BODY_FONT_FAMILY: &str = "Source Sans 3";
pub const MONO_FONT_FAMILY: &str = "Ubuntu Mono";

/// The Roomy spacing scale (px): Fibonacci 3, 5, 8, 13, 21, 34. Layout values come from here.
pub const SPACE_SCALE: [f32; 6] = DensityMetrics::roomy().space;

/// Deck identity colours A..D (amber, slate, sage, clay), always paired with the deck letter.
const BUILTIN_ACCENTS: [Colour; 4] = [
    Colour::from_argb(0xFFE3_A24F),
    Colour::from_argb(0xFF86_A9CB),
    Colour::from_argb(0xFF9C_B585),
    Colour::from_argb(0xFFC9_705C),
];

/// Bass red through orange, green, cyan and blue to violet, then a wash toward white for the air.
pub fn builtin_wave_stops() -> Vec<WaveStop> {
    vec![
        stop(0.00, 0.0, 1.0, 0.75),
        stop(0.14, 8.0, 1.0, 0.8),
        stop(0.30, 38.0, 1.0, 0.8),
        stop(0.44, 95.0, 0.95, 0.75),
        stop(0.55, 150.0, 0.9, 0.75),
        stop(0.65, 190.0, 0.95, 0.8),
        stop(0.75, 225.0, 1.0, 0.85),
        stop(0.82, 262.0, 0.95, 0.9),
        stop(0.87, 290.0, 0.6, 0.95),
        stop(0.90, 305.0, 0.2, 0.98),
        stop(1.00, 320.0, 0.08, 1.0),
    ]
}

fn builtin_accents() -> Vec<Colour> {
    BUILTIN_ACCENTS.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_meter_zones_start_at_minus_12_and_minus_3_db() {
        // openmixer-workbench/docs/design/research/faders-meters.md section 3 (a proposal there, kept small).
        let t = ThemeTokens::builtin_dark();
        assert_eq!((t.meter_mid_db, t.meter_high_db), (-12.0, -3.0));
        // The shipped theme files agree, daylight included.
        for (name, json) in crate::theme::builtin::BUILTIN_THEMES {
            let parsed = crate::theme::json::parse_theme(json).expect("parses");
            let t = parsed.tokens;
            assert_eq!((t.meter_mid_db, t.meter_high_db), (-12.0, -3.0), "{name}");
            assert!(parsed.warnings.is_empty(), "{name}: {:?}", parsed.warnings);
        }
    }

    #[test]
    fn colour_alpha_round_trips_through_eight_bits() {
        let c = Colour::from_argb(0x8011_2233);
        assert_eq!(c.with_alpha(1.0).argb(), 0xFF11_2233);
        assert!((c.alpha() - 0x80 as f32 / 255.0).abs() < 1e-6);
        assert!(
            (Colour::from_argb(0xFF00_0000)
                .with_multiplied_alpha(0.5)
                .alpha()
                - 0.5)
                .abs()
                < 0.01
        );
    }

    #[test]
    fn accent_index_wraps_both_ways_and_empty_palette_falls_back() {
        let mut t = ThemeTokens::builtin_dark();
        assert_eq!(t.accent_for(4), t.accent_for(0));
        assert_eq!(t.accent_for(-1), t.accent_for(3));
        t.accents.clear();
        assert_eq!(t.accent_for(3), BUILTIN_ACCENTS[3]);
    }
}
