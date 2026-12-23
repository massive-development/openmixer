//! Interprets one stereo window as timecode: which channel is pilot, direction, both tones.

use crate::signal::{self, PILOT_HZ, POSITION_HIGH_HZ, POSITION_LOW_HZ};
use crate::tone::{self, Complex, Tone, Window};
use std::f64::consts::TAU;

/// Smallest marker-to-pilot quadrature ratio that gives a trustworthy direction.
const MIN_MARKER: f64 = 0.05;
/// Slack on the position tone band, in nominal Hz, before the tones count as foreign.
const BAND_SLACK_HZ: f64 = 4.0;

pub(crate) struct Pilot<'a> {
    pub tone: Tone,
    pub swapped: bool,
    marker: Complex,
    other: &'a [f32],
}

impl Pilot<'_> {
    /// `+1.0` forward, `-1.0` backward, `None` without a usable marker.
    pub fn direction(&self) -> Option<f64> {
        let power = self.tone.amp.norm_sqr();
        if power <= 0.0 {
            return None;
        }
        let quadrature =
            (self.marker.re * -self.tone.amp.im + self.marker.im * self.tone.amp.re) / power;
        (quadrature.abs() >= MIN_MARKER).then(|| -quadrature.signum())
    }

    /// Unsigned speed factor.
    pub fn speed(&self, sample_rate: f64) -> f64 {
        self.tone.omega * sample_rate / (TAU * PILOT_HZ)
    }

    /// The position tone, with the marker removed into `scratch` first.
    pub fn position_tone(&self, window: &Window, scratch: &mut [f32]) -> Option<Tone> {
        let scratch = &mut scratch[..self.other.len()];
        tone::subtract(self.other, self.tone.omega, self.marker, scratch);
        let start = tone::coarse(scratch)?;
        Some(tone::fit(scratch, window, start))
    }
}

/// Picks the channel with the higher tone as pilot; both slices have the window's length.
pub(crate) fn find_pilot<'a>(
    left: &'a [f32],
    right: &'a [f32],
    window: &Window,
) -> Option<Pilot<'a>> {
    let (cl, cr) = (tone::coarse(left), tone::coarse(right));
    let swapped = cr.unwrap_or(0.0) > cl.unwrap_or(0.0);
    let (own, other, start) = if swapped {
        (right, left, cr?)
    } else {
        (left, right, cl?)
    };
    let fitted = tone::fit(own, window, start);
    Some(Pilot {
        tone: fitted,
        swapped,
        marker: tone::project(other, window, fitted.omega),
        other,
    })
}

/// Vinyl position encoded by a tone pair, or `None` when the ratio is outside the band.
pub(crate) fn encoded_position(pilot: &Tone, position: &Tone, vinyl_length: f64) -> Option<f64> {
    let nominal = PILOT_HZ * position.omega / pilot.omega;
    let band = (POSITION_LOW_HZ - BAND_SLACK_HZ)..=(POSITION_HIGH_HZ + BAND_SLACK_HZ);
    let span = POSITION_HIGH_HZ - POSITION_LOW_HZ;
    band.contains(&nominal).then(|| {
        ((nominal - signal::POSITION_LOW_HZ) / span * vinyl_length).clamp(0.0, vinyl_length)
    })
}
