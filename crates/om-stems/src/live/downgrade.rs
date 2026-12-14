//! Runtime check that the running tier keeps up. The start-up benchmark is optimistic (laptops
//! throttle, other programs take cores), so the caller feeds the live service's measured run-time
//! estimate in now and then; once the worker's duty stays too high for several checks in a row
//! the monitor steps down one hosted tier and says why. The next track load uses that tier.
//!
//! Hysteresis: the streak grows only above `step_down_duty`, restarts only below `recover_duty`,
//! and holds in between; after a step down the first `settle_checks` checks are ignored (the
//! estimate still averages runs of the old tier). Within a session it never steps back up.

use super::catalog::LiveTierCatalog;
use super::tier::TierPolicy;
use super::LiveServiceStats;
use std::fmt;

/// Thresholds of the runtime check. PLACEHOLDER values, to be tuned from T8 measurements.
#[derive(Debug, Clone, PartialEq)]
pub struct DowngradePolicy {
    /// Duty (share of the worker's time) at or above which a check counts against the tier.
    pub step_down_duty: f64,
    /// Duty at or below which the streak restarts.
    pub recover_duty: f64,
    /// Checks in a row above `step_down_duty` before stepping down.
    pub streak: u32,
    /// Checks ignored after a step down.
    pub settle_checks: u32,
}

impl Default for DowngradePolicy {
    fn default() -> Self {
        // PLACEHOLDER values, to be tuned from T8 measurements.
        Self {
            step_down_duty: 0.9,
            recover_duty: TierPolicy::default().utilisation,
            streak: 3,
            settle_checks: 3,
        }
    }
}

/// Why the tier is changing.
#[derive(Debug, Clone, PartialEq)]
pub struct DowngradeReason {
    /// Duty of the last check.
    pub duty: f64,
    /// Run time per segment of the last check, in milliseconds.
    pub estimate_ms: f64,
    /// Checks in a row over the limit.
    pub checks: u32,
}

impl fmt::Display for DowngradeReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "live stems cannot keep up: separating needs {:.0}% of the worker's time \
             ({:.0} ms per segment) for {} checks in a row",
            self.duty * 100.0,
            self.estimate_ms,
            self.checks
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DowngradeDecision {
    Keep,
    /// Use tier `to` from the next track load.
    StepDown {
        from: String,
        to: String,
        reason: DowngradeReason,
    },
    /// No hosted tier below `from`: live stems stop for this session. Reported once.
    Exhausted {
        from: String,
        reason: DowngradeReason,
    },
}

/// One check's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadCheck {
    /// The worker's run time per segment, in milliseconds (0 while unmeasured).
    pub estimate_ms: f64,
    /// Live decks served.
    pub decks: usize,
    /// Fastest playback rate among them.
    pub max_rate: f64,
}

impl LoadCheck {
    /// From the service's stats: its estimate and registered decks.
    pub fn from_stats(stats: &LiveServiceStats, max_rate: f64) -> Self {
        Self {
            estimate_ms: stats.estimate_ms,
            decks: stats.decks,
            max_rate,
        }
    }
}

/// Watches one session's tier; see the module docs.
#[derive(Debug, Clone)]
pub struct DowngradeMonitor {
    policy: DowngradePolicy,
    catalog: LiveTierCatalog,
    current: String,
    hop_ms: f64,
    streak: u32,
    settle: u32,
    exhausted: bool,
}

impl DowngradeMonitor {
    /// Watches tier `current` whose segments add `hop_ms` of output each.
    pub fn new(
        catalog: LiveTierCatalog,
        current: &str,
        hop_ms: f64,
        policy: DowngradePolicy,
    ) -> Self {
        Self {
            policy,
            catalog,
            current: current.into(),
            hop_ms,
            streak: 0,
            settle: 0,
            exhausted: false,
        }
    }

    pub fn current(&self) -> &str {
        &self.current
    }

    /// After a step down the caller starts the new tier and passes its hop here.
    pub fn set_hop_ms(&mut self, hop_ms: f64) {
        self.hop_ms = hop_ms;
    }

    pub fn observe(&mut self, check: LoadCheck) -> DowngradeDecision {
        if self.exhausted || check.decks == 0 || check.estimate_ms <= 0.0 {
            return DowngradeDecision::Keep;
        }
        if self.settle > 0 {
            self.settle -= 1;
            return DowngradeDecision::Keep;
        }
        let decks = u32::try_from(check.decks).unwrap_or(u32::MAX);
        let duty = TierPolicy::duty(decks, check.max_rate, check.estimate_ms, self.hop_ms);
        if duty >= self.policy.step_down_duty {
            self.streak += 1;
        } else if duty <= self.policy.recover_duty {
            self.streak = 0;
        }
        if self.streak < self.policy.streak.max(1) {
            return DowngradeDecision::Keep;
        }
        let reason = DowngradeReason {
            duty,
            estimate_ms: check.estimate_ms,
            checks: self.streak,
        };
        self.step_down(reason)
    }

    fn step_down(&mut self, reason: DowngradeReason) -> DowngradeDecision {
        self.streak = 0;
        let from = self.current.clone();
        match self.catalog.next_below(&from).map(|t| t.id.clone()) {
            Some(to) => {
                self.current.clone_from(&to);
                self.settle = self.policy.settle_checks;
                DowngradeDecision::StepDown { from, to, reason }
            }
            None => {
                self.exhausted = true;
                DowngradeDecision::Exhausted { from, reason }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::catalog::{LiveTier, TierModel};
    use crate::manifest::ModelManifest;

    const HOP_MS: f64 = 1_000.0;

    fn catalog() -> LiveTierCatalog {
        let m = |id: &str| ModelManifest {
            id: id.into(),
            ..ModelManifest::htdemucs("https://example.invalid/m", &"ab".repeat(32), 1)
        };
        let tier = |id: &str, rank, model| LiveTier {
            id: id.into(),
            rank,
            model,
        };
        LiveTierCatalog::new(vec![
            tier("full", 3, TierModel::Hosted(Box::new(m("a.onnx")))),
            tier("short-segment", 2, TierModel::Unavailable("x".into())),
            tier("light", 1, TierModel::Hosted(Box::new(m("b.onnx")))),
        ])
        .expect("valid")
    }

    /// One deck at rate 1: the duty is estimate / hop.
    fn check(duty: f64) -> LoadCheck {
        LoadCheck {
            estimate_ms: duty * HOP_MS,
            decks: 1,
            max_rate: 1.0,
        }
    }

    fn monitor() -> DowngradeMonitor {
        DowngradeMonitor::new(catalog(), "full", HOP_MS, DowngradePolicy::default())
    }

    #[test]
    fn steps_down_after_a_streak_skipping_unhosted_tiers() {
        let mut m = monitor();
        assert_eq!(m.observe(check(1.2)), DowngradeDecision::Keep);
        assert_eq!(m.observe(check(1.2)), DowngradeDecision::Keep);
        let DowngradeDecision::StepDown { from, to, reason } = m.observe(check(1.5)) else {
            panic!("expected a step down");
        };
        assert_eq!((from.as_str(), to.as_str()), ("full", "light"));
        assert_eq!(reason.checks, 3);
        assert!(reason.to_string().contains("150%"));
        assert_eq!(m.current(), "light");
    }

    #[test]
    fn hysteresis_band_holds_and_low_duty_restarts() {
        let mut m = monitor();
        // Over, in the band (holds), over, low (restarts), over, over: a streak of two.
        for duty in [1.0, 0.75, 1.0, 0.3, 1.0, 1.0] {
            assert_eq!(m.observe(check(duty)), DowngradeDecision::Keep, "{duty}");
        }
        // The band holds the streak at two; the next check over the limit is the third.
        assert!(matches!(m.observe(check(0.8)), DowngradeDecision::Keep));
        assert!(matches!(
            m.observe(check(0.95)),
            DowngradeDecision::StepDown { .. }
        ));
    }

    #[test]
    fn oscillating_duty_does_not_flap() {
        let mut m = monitor();
        for i in 0..50 {
            let duty = if i % 2 == 0 { 0.95 } else { 0.5 };
            assert_eq!(m.observe(check(duty)), DowngradeDecision::Keep);
        }
    }

    #[test]
    fn settles_after_a_step_then_exhausts_once() {
        let mut m = monitor();
        for _ in 0..3 {
            m.observe(check(2.0));
        }
        assert_eq!(m.current(), "light");
        // The old tier's estimate is ignored while settling.
        for _ in 0..3 {
            assert_eq!(m.observe(check(2.0)), DowngradeDecision::Keep);
        }
        m.observe(check(2.0));
        m.observe(check(2.0));
        assert!(matches!(
            m.observe(check(2.0)),
            DowngradeDecision::Exhausted { ref from, .. } if from == "light"
        ));
        assert_eq!(
            m.observe(check(5.0)),
            DowngradeDecision::Keep,
            "reported once"
        );
    }

    #[test]
    fn idle_or_unmeasured_checks_count_for_nothing() {
        let mut m = monitor();
        for _ in 0..10 {
            let idle = LoadCheck {
                decks: 0,
                ..check(3.0)
            };
            assert_eq!(m.observe(idle), DowngradeDecision::Keep);
            assert_eq!(m.observe(check(0.0)), DowngradeDecision::Keep);
        }
        let stats = LiveServiceStats {
            decks: 2,
            estimate_ms: 600.0,
            ..LiveServiceStats::default()
        };
        let c = LoadCheck::from_stats(&stats, 1.0);
        assert_eq!((c.decks, c.estimate_ms), (2, 600.0));
    }
}
