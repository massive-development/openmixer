//! Which multiple of a leader's tempo a follower takes: half, the same or double, whichever changes
//! the follower least. Pure functions of rates, here so that sync (`om-engine`) and the transition
//! planner (`om-automix`) make the same choice.

/// The leader tempo multiple a follower matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TempoMatch {
    Half,
    #[default]
    Same,
    Double,
}

impl TempoMatch {
    /// `Same` first: an exact tie keeps the plain match.
    const ALL: [Self; 3] = [Self::Same, Self::Half, Self::Double];

    /// Follower beats per leader beat.
    pub fn factor(self) -> f64 {
        match self {
            Self::Half => 0.5,
            Self::Same => 1.0,
            Self::Double => 2.0,
        }
    }

    /// The choice for a deck at its own tempo. `direct` is the rate that matches the leader one to
    /// one (leader tempo / follower tempo).
    pub fn natural(direct: f64) -> Self {
        Self::nearest(direct, 1.0)
    }

    /// The choice whose rate is nearest to `rate`, by ratio. A stopped or broken tempo has no
    /// nearest multiple and takes `Same`.
    pub fn nearest(direct: f64, rate: f64) -> Self {
        if !(direct.is_normal() && rate.is_normal() && direct > 0.0 && rate > 0.0) {
            return Self::Same;
        }
        Self::ALL
            .into_iter()
            .min_by(|a, b| {
                a.distance(direct, rate)
                    .total_cmp(&b.distance(direct, rate))
            })
            .unwrap_or_default()
    }

    /// How far this choice moves a deck from `rate`, in octaves.
    pub fn distance(self, direct: f64, rate: f64) -> f64 {
        (direct * self.factor() / rate).log2().abs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_multiple_that_changes_the_deck_least_wins() {
        let pick = |leader: f64, follower: f64| TempoMatch::natural(leader / follower);
        assert_eq!(pick(174.0, 87.0), TempoMatch::Half);
        assert_eq!(pick(87.0, 174.0), TempoMatch::Double);
        assert_eq!(pick(128.0, 124.0), TempoMatch::Same);
        assert_eq!(pick(140.0, 100.0), TempoMatch::Same, "1.4 beats 0.7");
        assert_eq!(pick(145.0, 100.0), TempoMatch::Half, "0.725 beats 1.45");
    }

    #[test]
    fn a_broken_tempo_takes_the_plain_match() {
        for direct in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(TempoMatch::natural(direct), TempoMatch::Same, "{direct}");
        }
    }
}
