//! What the fixtures show: the master spectrum, the beat and the colour of the decks on air.

use super::{Fixture, FixtureFollow, FixtureProfile, UNIVERSE_SIZE};
use crate::{FlashLimit, SpectrumFrame, BAND_COUNT};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

/// Band ranges of the three tone groups.
const BASS: RangeInclusive<usize> = 0..=3;
const MID: RangeInclusive<usize> = 4..=9;
const HIGH: RangeInclusive<usize> = 10..=BAND_COUNT - 1;
/// Largest band value a [`SpectrumFrame`] carries.
const BAND_FULL: f32 = 254.0;

/// One moment of the mix.
#[derive(Debug, Clone)]
pub struct ShowInput {
    pub frame: SpectrumFrame,
    /// How far into the beat the loudest deck is, 0 to 1; `None` without a beat grid.
    pub beat_phase: Option<f64>,
    /// The mixed colour of the decks on air.
    pub color: [u8; 3],
}

/// Every universe the patch uses, filled for this moment. `brightness` scales the output and
/// `flashes`, whose frame the caller has started, holds back flashing.
pub fn render_universes(
    patch: &[Fixture],
    show: &ShowInput,
    brightness: u8,
    flashes: &mut FlashLimit,
) -> BTreeMap<u16, [u8; UNIVERSE_SIZE]> {
    let mut universes = BTreeMap::new();
    let mut lamp = 0;
    for fixture in patch {
        let slots = universes
            .entry(fixture.universe)
            .or_insert([0; UNIVERSE_SIZE]);
        for index in 0..fixture.count {
            let level = flashes.limit(lamp, intensity(fixture, index, show))
                * f32::from(brightness)
                / 255.0;
            lamp += 1;
            let width = usize::from(fixture.profile.channels());
            let start = usize::from(fixture.address.max(1) - 1) + usize::from(index) * width;
            if let Some(out) = slots.get_mut(start..start + width) {
                write(fixture.profile, show.color, level, out);
            }
        }
    }
    universes
}

/// 0 to 1 for one fixture of an entry.
fn intensity(fixture: &Fixture, index: u16, show: &ShowInput) -> f32 {
    let frame = &show.frame;
    match fixture.follow {
        FixtureFollow::Level => f32::from(frame.level) / 255.0,
        FixtureFollow::Bass => peak_of(frame, BASS),
        FixtureFollow::Mid => peak_of(frame, MID),
        FixtureFollow::High => peak_of(frame, HIGH),
        FixtureFollow::Beat => match show.beat_phase {
            // A flash that decays over the beat; silent audio stays dark.
            Some(phase) if frame.level > 0 => (1.0 - phase.clamp(0.0, 1.0) as f32).powi(2),
            Some(_) => 0.0,
            None => f32::from(u8::from(frame.peak)),
        },
        FixtureFollow::Spectrum => {
            let count = usize::from(fixture.count.max(1));
            let index = usize::from(index);
            let first = (index * BAND_COUNT / count).min(BAND_COUNT - 1);
            let last = ((index + 1) * BAND_COUNT / count).max(first + 1) - 1;
            peak_of(frame, first..=last.min(BAND_COUNT - 1))
        }
    }
}

fn peak_of(frame: &SpectrumFrame, bands: RangeInclusive<usize>) -> f32 {
    let peak = frame.bands[bands].iter().copied().max().unwrap_or(0);
    f32::from(peak) / BAND_FULL
}

fn write(profile: FixtureProfile, color: [u8; 3], level: f32, out: &mut [u8]) {
    let scale = |v: u8| (f32::from(v) * level.clamp(0.0, 1.0)).round() as u8;
    match profile {
        FixtureProfile::Dimmer => out[0] = scale(255),
        FixtureProfile::Rgb => out.copy_from_slice(&color.map(scale)),
        FixtureProfile::Rgbw => {
            // The shared part of the colour goes to the white emitter.
            let white = color.into_iter().min().unwrap_or(0);
            let [r, g, b] = color.map(|c| scale(c - white));
            out.copy_from_slice(&[r, g, b, scale(white)]);
        }
        FixtureProfile::DimmerRgb => {
            let [r, g, b] = color;
            out.copy_from_slice(&[scale(255), r, g, b]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show() -> ShowInput {
        let mut frame = SpectrumFrame::silent();
        frame.level = 255;
        frame.bands[0] = 254;
        frame.bands[15] = 127;
        ShowInput {
            frame,
            beat_phase: Some(0.5),
            color: [200, 100, 50],
        }
    }

    fn entry(follow: FixtureFollow, profile: FixtureProfile) -> Fixture {
        Fixture {
            follow,
            profile,
            ..Fixture::default()
        }
    }

    /// One frame with an unused limiter, so nothing is held back.
    fn render(
        patch: &[Fixture],
        show: &ShowInput,
        brightness: u8,
    ) -> BTreeMap<u16, [u8; UNIVERSE_SIZE]> {
        let mut flashes = FlashLimit::default();
        flashes.frame(std::time::Duration::ZERO, crate::DEFAULT_FLASHES);
        render_universes(patch, show, brightness, &mut flashes)
    }

    fn first(fixture: Fixture, brightness: u8) -> Vec<u8> {
        let out = render(&[fixture], &show(), brightness);
        out[&1][..usize::from(fixture.profile.channels())].to_vec()
    }

    #[test]
    fn each_profile_writes_its_channels() {
        use FixtureFollow::Level;
        assert_eq!(first(entry(Level, FixtureProfile::Dimmer), 255), [255]);
        assert_eq!(
            first(entry(Level, FixtureProfile::Rgb), 255),
            [200, 100, 50]
        );
        assert_eq!(
            first(entry(Level, FixtureProfile::Rgbw), 255),
            [150, 50, 0, 50]
        );
        assert_eq!(
            first(entry(Level, FixtureProfile::DimmerRgb), 51),
            [51, 200, 100, 50]
        );
    }

    #[test]
    fn follows_tone_groups_and_the_beat() {
        let dimmer = |follow| first(entry(follow, FixtureProfile::Dimmer), 255)[0];
        assert_eq!(dimmer(FixtureFollow::Bass), 255);
        assert_eq!(dimmer(FixtureFollow::Mid), 0);
        assert_eq!(dimmer(FixtureFollow::High), 128);
        assert_eq!(dimmer(FixtureFollow::Beat), 64, "a quarter at half a beat");
        let mut quiet = show();
        quiet.beat_phase = None;
        quiet.frame.peak = true;
        let patch = [entry(FixtureFollow::Beat, FixtureProfile::Dimmer)];
        assert_eq!(render(&patch, &quiet, 255)[&1][0], 255);
    }

    #[test]
    fn a_spectrum_entry_spreads_the_bands_across_its_fixtures() {
        let patch = [Fixture {
            universe: 3,
            address: 10,
            count: 16,
            profile: FixtureProfile::Dimmer,
            follow: FixtureFollow::Spectrum,
        }];
        let slots = render(&patch, &show(), 255)[&3];
        assert_eq!(slots[9], 255);
        assert_eq!(slots[10], 0);
        assert_eq!(slots[24], 128);
    }

    #[test]
    fn a_fast_beat_flashes_no_more_than_the_limit() {
        let patch = [entry(FixtureFollow::Beat, FixtureProfile::Dimmer)];
        let mut flashes = FlashLimit::default();
        let mut bright = 0;
        // Six beats a second, for three seconds at 40 frames a second.
        for i in 0..120_u32 {
            flashes.frame(std::time::Duration::from_millis(25) * i, 3);
            let mut show = show();
            show.beat_phase = Some(f64::from(i) * 0.025 * 6.0 % 1.0);
            let level = render_universes(&patch, &show, 255, &mut flashes)[&1][0];
            bright += usize::from(level == 255);
        }
        assert!((3..=9).contains(&bright), "{bright}");
    }
}
