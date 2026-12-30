//! Soft takeover: a knob whose position does not match the parameter is ignored until it reaches
//! or crosses the parameter's value, so turning it never makes the sound jump.

/// The take-over state of one binding.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pickup {
    /// What the control last asked for, admitted or not.
    wanted: Option<f64>,
    /// What it last set; the parameter moving away from this means someone else changed it.
    sent: Option<f64>,
}

impl Pickup {
    /// Whether `wanted` may be applied to a parameter now at `current`.
    pub fn admits(&mut self, wanted: f64, current: f64, tolerance: f64) -> bool {
        let near = |v: f64| (v - current).abs() <= tolerance;
        let crossed = |last: f64| (last - current) * (wanted - current) <= 0.0;
        let admitted =
            self.sent.is_some_and(near) || near(wanted) || self.wanted.is_some_and(crossed);
        self.wanted = Some(wanted);
        self.sent = admitted.then_some(wanted);
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::Pickup;

    #[test]
    fn a_knob_waits_until_it_reaches_the_value() {
        let mut p = Pickup::default();
        assert!(!p.admits(0.1, 0.8, 0.02));
        assert!(!p.admits(0.5, 0.8, 0.02));
        assert!(p.admits(0.79, 0.8, 0.02), "close enough");
        assert!(p.admits(0.3, 0.79, 0.02), "then it leads");
    }

    #[test]
    fn a_fast_move_across_the_value_takes_over() {
        let mut p = Pickup::default();
        assert!(!p.admits(0.1, 0.5, 0.02));
        assert!(p.admits(0.9, 0.5, 0.02));
    }

    #[test]
    fn a_change_made_elsewhere_has_to_be_picked_up_again() {
        let mut p = Pickup::default();
        assert!(p.admits(0.5, 0.5, 0.02));
        assert!(!p.admits(0.52, 0.9, 0.02), "the screen moved it");
        assert!(p.admits(0.95, 0.9, 0.02));
    }
}
