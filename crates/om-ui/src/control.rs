//! Value state of the on-screen controls: a ranged slider or knob that snaps to its interval and
//! clamps to its range, and the readout format each knob shows. Covers the value handling the widgets use.

use crate::format;

/// A value in `min..=max`, snapped to `interval` (0 = continuous). `default` is what a double-click
/// restores.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ranged {
    pub min: f64,
    pub max: f64,
    pub interval: f64,
    pub default: f64,
    value: f64,
}

impl Ranged {
    /// A control at its default.
    pub fn new(min: f64, max: f64, interval: f64, default: f64) -> Self {
        let mut r = Self {
            min,
            max,
            interval,
            default,
            value: default,
        };
        r.value = r.snap(default);
        r
    }

    pub fn value(&self) -> f64 {
        self.value
    }

    /// Changes the range and re-fits the current value inside it.
    pub fn set_range(&mut self, min: f64, max: f64, interval: f64) {
        self.min = min;
        self.max = max;
        self.interval = interval;
        self.value = self.snap(self.value);
    }

    /// Stores `value` (snapped and clamped) and returns the stored value.
    pub fn set(&mut self, value: f64) -> f64 {
        self.value = self.snap(value);
        self.value
    }

    /// Restores the default, as a double-click does.
    pub fn reset(&mut self) -> f64 {
        self.set(self.default)
    }

    /// `value` snapped to the interval and clamped to the range.
    pub fn snap(&self, value: f64) -> f64 {
        let stepped = if self.interval > 0.0 {
            let steps = ((value - self.min) / self.interval).round();
            // Round to nine decimals so 0.7 stays 0.7 instead of 0.7000000000000001.
            ((self.min + steps * self.interval) * 1e9).round() / 1e9
        } else {
            value
        };
        stepped.clamp(self.min, self.max)
    }
}

/// How a knob's value reads on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readout {
    /// Linear gain as `+3 dB`; the bottom of the range reads `min`.
    Gain,
    /// Decibels as `-12 dB`.
    Decibels,
    /// Sweep filter, `LPF 50%`.
    Filter,
    /// `75%` for 0..1.
    Percent,
    /// Whole number.
    Whole,
    /// Two decimals.
    Fixed2,
    /// Pitch fader: percentage around 1.0.
    Rate,
}

impl Readout {
    pub fn text(self, value: f64) -> String {
        match self {
            Readout::Gain => {
                if value <= 0.0 {
                    "min".to_owned()
                } else if value.is_infinite() {
                    "max".to_owned()
                } else {
                    format::whole_decibels(20.0 * value.log10())
                }
            }
            Readout::Decibels => format::eq_band(value),
            Readout::Filter => format::filter(value),
            Readout::Percent => format!("{}%", format::round_half_away(value * 100.0)),
            Readout::Whole => format!("{}", format::round_half_away(value)),
            Readout::Fixed2 => format!("{value:.2}"),
            Readout::Rate => format::rate(value),
        }
    }
}

/// Share of a knob's range, each side of its detent, within which a drag sticks to the detent.
pub const DETENT_FRACTION: f64 = 0.03;

/// A labelled knob: a ranged value plus how it reads. A knob whose default is meaningful (0 dB,
/// filter off) has a centre detent there: dragging through it sticks, and the knob reads "at rest".
#[derive(Debug, Clone, PartialEq)]
pub struct Knob {
    pub label: String,
    pub readout: Readout,
    pub range: Ranged,
    /// The value a drag sticks to, when the knob has one.
    pub detent: Option<f64>,
}

impl Knob {
    pub fn new(
        label: impl Into<String>,
        readout: Readout,
        min: f64,
        max: f64,
        default: f64,
    ) -> Self {
        Self {
            label: label.into(),
            readout,
            range: Ranged::new(min, max, 0.0, default),
            detent: None,
        }
    }

    /// The same knob with its detent at its default value.
    pub fn with_detent(mut self) -> Self {
        self.detent = Some(self.range.default);
        self
    }

    /// `value` with the detent applied: within [`DETENT_FRACTION`] of the range on either side of
    /// the detent it becomes the detent itself. Knobs without a detent return `value` unchanged.
    pub fn snap_to_detent(&self, value: f64) -> f64 {
        match self.detent {
            Some(d) if (value - d).abs() <= self.detent_width() => d,
            _ => value,
        }
    }

    /// How far either side of the detent a drag sticks to it, in the knob's units.
    pub fn detent_width(&self) -> f64 {
        DETENT_FRACTION * (self.range.max - self.range.min)
    }

    /// True when the knob sits on its detent (or, with none, its default).
    pub fn at_rest(&self) -> bool {
        let rest = self.detent.unwrap_or(self.range.default);
        (self.value() - rest).abs() < 1e-6
    }

    pub fn value(&self) -> f64 {
        self.range.value()
    }

    /// Stores a value without sending it anywhere (mirroring the engine).
    pub fn set_quiet(&mut self, value: f64) {
        self.range.set(value);
    }

    pub fn text(&self) -> String {
        self.readout.text(self.value())
    }
}

/// `value` with the knob's detent pull applied, unless `shift` is held (fine mode bypasses it).
pub fn snap_with_bypass(knob: &Knob, value: f64, shift: bool) -> f64 {
    if shift {
        value
    } else {
        knob.snap_to_detent(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_snap_to_the_interval_and_clamp() {
        let mut r = Ranged::new(0.92, 1.08, 0.0005, 1.0);
        assert!((r.set(1.05) - 1.05).abs() < 1e-9);
        assert!((r.set(1.5) - 1.08).abs() < 1e-9, "clamps to the range");
        assert!((r.set(0.9) - 0.92).abs() < 1e-9);
        assert!(
            (r.set(1.00026) - 1.0005).abs() < 1e-9,
            "snaps to the nearest step"
        );
    }

    #[test]
    fn a_detent_sticks_within_three_percent_of_the_range() {
        let eq = Knob::new("HI", Readout::Decibels, -48.0, 6.0, 0.0).with_detent();
        assert_eq!(eq.detent, Some(0.0));
        assert_eq!(eq.snap_to_detent(1.2), 0.0, "1.2 dB is inside 3% of 54 dB");
        assert_eq!(eq.snap_to_detent(-1.5), 0.0);
        assert_eq!(eq.snap_to_detent(2.0), 2.0, "outside the pull");
        assert_eq!(eq.snap_to_detent(-30.0), -30.0);
        let free = Knob::new("X", Readout::Whole, 0.0, 10.0, 5.0);
        assert_eq!(free.snap_to_detent(5.1), 5.1, "no detent, no pull");
    }

    #[test]
    fn shift_bypasses_detent_pull() {
        let eq = Knob::new("HI", Readout::Decibels, -48.0, 6.0, 0.0).with_detent();
        assert_eq!(snap_with_bypass(&eq, 1.0, false), 0.0);
        assert_eq!(snap_with_bypass(&eq, 1.0, true), 1.0);
        assert_eq!(snap_with_bypass(&eq, 5.0, false), 5.0);
        assert_eq!(eq.detent_width(), 0.03 * 54.0);
    }

    #[test]
    fn a_knob_is_at_rest_on_its_default() {
        let mut k = Knob::new("FILTER", Readout::Filter, -1.0, 1.0, 0.0).with_detent();
        assert!(k.at_rest());
        k.set_quiet(0.4);
        assert!(!k.at_rest());
    }

    #[test]
    fn narrowing_the_range_refits_the_value() {
        let mut r = Ranged::new(0.0, 2.0, 0.001, 1.0);
        r.set(1.4);
        r.set_range(0.84, 1.16, 0.001);
        assert!((r.value() - 1.16).abs() < 1e-9);
    }

    #[test]
    fn readouts_match_the_value_formats() {
        assert_eq!(Readout::Gain.text(0.0), "min");
        assert_eq!(Readout::Gain.text(f64::INFINITY), "max");
        assert_eq!(Readout::Gain.text(2.0), "+6 dB");
        assert_eq!(Readout::Gain.text(1.0), "0 dB");
        assert_eq!(Readout::Decibels.text(-12.4), "-12 dB");
        assert_eq!(Readout::Decibels.text(-48.0), "KILL");
        assert_eq!(Readout::Percent.text(0.35), "35%");
        assert_eq!(Readout::Fixed2.text(0.5), "0.50");
        assert_eq!(Readout::Whole.text(120.4), "120");
    }
}
