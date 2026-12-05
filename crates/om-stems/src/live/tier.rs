//! Which live tier to run: a pure policy over benchmark results. A tier is sustainable when the
//! decks the policy plans for, at the fastest playback rate, leave the worker idle part of the
//! time (`decks * max_rate * T <= utilisation * hop`). Among the measured tiers, the best-ranked
//! one that also meets the seek-gap target wins; a user preference can name a lower tier, never
//! one that cannot keep up.

use super::catalog::LiveTierCatalog;
use std::fmt;

/// The numbers the choice is made with. Every default is a PLACEHOLDER, to be tuned from T8
/// measurements (real-time stems design, Task 8); they are the design's own proposals (section
/// 4), not measured values.
#[derive(Debug, Clone, PartialEq)]
pub struct TierPolicy {
    /// Live decks the tier must serve at once (D).
    pub decks: u32,
    /// Fastest playback rate planned for (r_max).
    pub max_rate: f64,
    /// Share of the worker's time separation may take (U); the rest is headroom.
    pub utilisation: f64,
    /// Longest acceptable seek-to-stems gap, in seconds (G_max).
    pub max_gap_s: f64,
    /// Added to one run time to estimate the gap (reading, writing, crossfade), in seconds.
    pub gap_margin_s: f64,
}

impl Default for TierPolicy {
    fn default() -> Self {
        // PLACEHOLDER values, to be tuned from T8 measurements.
        Self {
            decks: 2,
            max_rate: 1.08,
            utilisation: 0.6,
            max_gap_s: 2.0,
            gap_margin_s: 0.25,
        }
    }
}

impl TierPolicy {
    /// Share of the worker's time `decks` decks at `rate` need, for runs of `t_s` per `hop_s`
    /// of output.
    pub fn duty(decks: u32, rate: f64, t_s: f64, hop_s: f64) -> f64 {
        if hop_s <= 0.0 {
            return f64::INFINITY;
        }
        f64::from(decks) * rate * t_s / hop_s
    }

    /// Whether runs of `t_s` per `hop_s` keep up with the planned decks within the headroom.
    pub fn sustains(&self, t_s: f64, hop_s: f64) -> bool {
        t_s.is_finite() && Self::duty(self.decks, self.max_rate, t_s, hop_s) <= self.utilisation
    }

    /// The seek-to-stems gap expected for runs of `t_s`, in seconds.
    pub fn expected_gap_s(&self, t_s: f64) -> f64 {
        t_s + self.gap_margin_s
    }

    pub fn within_gap(&self, t_s: f64) -> bool {
        self.expected_gap_s(t_s) <= self.max_gap_s
    }

    /// Sustainable and within the gap target.
    pub fn passes(&self, result: &BenchResult) -> bool {
        self.sustains(result.t_s(), result.hop_s()) && self.within_gap(result.t_s())
    }
}

/// One tier's benchmark: the median run time on one segment and what it covers.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchResult {
    pub tier: String,
    pub rank: u32,
    /// Time to build the session, in milliseconds.
    pub load_ms: f64,
    /// Median run time of one segment (T), in milliseconds.
    pub t_ms: f64,
    /// New output per segment (the hop H) at rate 1, in milliseconds.
    pub hop_ms: f64,
}

impl BenchResult {
    pub fn t_s(&self) -> f64 {
        self.t_ms / 1000.0
    }

    pub fn hop_s(&self) -> f64 {
        self.hop_ms / 1000.0
    }

    /// Run time per second of output for one deck at rate 1 (below 1 is faster than real time).
    pub fn real_time_factor(&self) -> f64 {
        if self.hop_ms <= 0.0 {
            return f64::INFINITY;
        }
        self.t_ms / self.hop_ms
    }
}

/// What the user asked for. `Automatic` is the default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TierPreference {
    #[default]
    Automatic,
    /// A tier id; honoured only when that tier was measured and keeps up.
    Fixed(String),
}

/// How the picked tier was arrived at.
#[derive(Debug, Clone, PartialEq)]
pub enum PickSource {
    Automatic,
    /// The user's tier.
    Preference,
    /// The user's tier could not be used; the automatic pick stands.
    PreferenceRejected {
        requested: String,
        reason: String,
    },
}

/// The tier live stems run on.
#[derive(Debug, Clone, PartialEq)]
pub struct TierPick {
    pub tier: String,
    pub rank: u32,
    pub t_ms: f64,
    pub expected_gap_ms: f64,
    /// False when no sustainable tier meets the gap target and the fastest sustainable one runs.
    pub within_gap: bool,
    pub source: PickSource,
}

/// Why live stems are unavailable after the benchmark.
#[derive(Debug, Clone, PartialEq)]
pub enum TierUnavailable {
    /// Nothing was measured (no tier hosted and installed, or every load failed).
    NotMeasured,
    /// No measured tier keeps up; `best_ms` is the fastest run time seen.
    TooSlow { best_ms: f64 },
}

impl fmt::Display for TierUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMeasured => write!(f, "no live stem model could be measured on this computer"),
            Self::TooSlow { best_ms } => write!(
                f,
                "this computer separates too slowly for live stems \
                 (fastest model: {best_ms:.0} ms per segment)"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TierSelection {
    Ready(TierPick),
    Unavailable(TierUnavailable),
}

/// Picks the tier from `results` (any order). Automatic: the best-ranked tier that passes both
/// rules, else the fastest sustainable one (gap reported), else unavailable. A preference for a
/// sustainable tier is honoured; any other preference falls back to the automatic pick.
pub fn select_tier(
    results: &[BenchResult],
    policy: &TierPolicy,
    preference: &TierPreference,
) -> TierSelection {
    let automatic = automatic_pick(results, policy);
    let TierPreference::Fixed(wanted) = preference else {
        return automatic;
    };
    let rejected = match results.iter().find(|r| &r.tier == wanted) {
        Some(r) if policy.sustains(r.t_s(), r.hop_s()) => {
            return TierSelection::Ready(pick(r, policy, PickSource::Preference));
        }
        Some(_) => "it cannot keep up on this computer",
        None => "it was not measured",
    };
    match automatic {
        TierSelection::Ready(mut p) => {
            p.source = PickSource::PreferenceRejected {
                requested: wanted.clone(),
                reason: rejected.into(),
            };
            TierSelection::Ready(p)
        }
        unavailable => unavailable,
    }
}

fn automatic_pick(results: &[BenchResult], policy: &TierPolicy) -> TierSelection {
    if results.is_empty() {
        return TierSelection::Unavailable(TierUnavailable::NotMeasured);
    }
    let best_passing = results
        .iter()
        .filter(|r| policy.passes(r))
        .max_by_key(|r| r.rank);
    let fastest_sustainable = || {
        results
            .iter()
            .filter(|r| policy.sustains(r.t_s(), r.hop_s()))
            .min_by(|a, b| a.t_ms.total_cmp(&b.t_ms))
    };
    match best_passing.or_else(fastest_sustainable) {
        Some(r) => TierSelection::Ready(pick(r, policy, PickSource::Automatic)),
        None => TierSelection::Unavailable(TierUnavailable::TooSlow {
            best_ms: results.iter().map(|r| r.t_ms).fold(f64::INFINITY, f64::min),
        }),
    }
}

fn pick(r: &BenchResult, policy: &TierPolicy, source: PickSource) -> TierPick {
    TierPick {
        tier: r.tier.clone(),
        rank: r.rank,
        t_ms: r.t_ms,
        expected_gap_ms: policy.expected_gap_s(r.t_s()) * 1000.0,
        within_gap: policy.within_gap(r.t_s()),
        source,
    }
}

/// Hosted tiers a user may choose, best first. A tier measured as unsustainable is hidden, and so
/// is every tier ranked above it (a higher tier costs more); unmeasured lower tiers stay.
pub fn offered_tiers(
    catalog: &LiveTierCatalog,
    results: &[BenchResult],
    policy: &TierPolicy,
) -> Vec<String> {
    let ceiling = results
        .iter()
        .filter(|r| !policy.sustains(r.t_s(), r.hop_s()))
        .map(|r| r.rank)
        .min();
    catalog
        .hosted()
        .filter(|(tier, _)| ceiling.is_none_or(|c| tier.rank < c))
        .map(|(tier, _)| tier.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hop of a 7.8 s htdemucs segment with 25 % overlap.
    const HOP_MS: f64 = 5_850.0;

    fn result(tier: &str, rank: u32, t_ms: f64) -> BenchResult {
        BenchResult {
            tier: tier.into(),
            rank,
            load_ms: 0.0,
            t_ms,
            hop_ms: HOP_MS,
        }
    }

    fn ready(selection: &TierSelection) -> &TierPick {
        match selection {
            TierSelection::Ready(p) => p,
            other => panic!("expected a pick, got {other:?}"),
        }
    }

    #[test]
    fn sustain_limit_follows_the_formula() {
        let p = TierPolicy::default();
        // 2 * 1.08 * T <= 0.6 * 5.85  =>  T <= 1.625 s.
        assert!(p.sustains(1.62, 5.85));
        assert!(!p.sustains(1.63, 5.85));
        assert!(!p.sustains(f64::NAN, 5.85));
        assert!(!p.sustains(0.1, 0.0));
    }

    #[test]
    fn picks_table() {
        let p = TierPolicy::default();
        let auto = TierPreference::Automatic;
        let cases: [(&[BenchResult], Option<&str>, bool); 5] = [
            // Fast machine: the full tier passes both rules.
            (&[result("full", 3, 900.0)], Some("full"), true),
            // Full too slow, short passes.
            (
                &[result("full", 3, 4_000.0), result("short", 2, 600.0)],
                Some("short"),
                true,
            ),
            // Both pass: the higher rank wins even if slower.
            (
                &[result("short", 2, 300.0), result("full", 3, 1_200.0)],
                Some("full"),
                true,
            ),
            // Just inside the throughput limit (T <= 1.625 s); the gap target allows 1.75 s.
            (&[result("full", 3, 1_600.0)], Some("full"), true),
            // Nothing keeps up.
            (
                &[result("full", 3, 9_000.0), result("light", 1, 2_000.0)],
                None,
                false,
            ),
        ];
        for (results, want, within_gap) in cases {
            match select_tier(results, &p, &auto) {
                TierSelection::Ready(pick) => {
                    assert_eq!(Some(pick.tier.as_str()), want, "{results:?}");
                    assert_eq!(pick.within_gap, within_gap);
                    assert_eq!(pick.source, PickSource::Automatic);
                }
                TierSelection::Unavailable(why) => {
                    assert_eq!(want, None, "{results:?}");
                    assert_eq!(why, TierUnavailable::TooSlow { best_ms: 2_000.0 });
                }
            }
        }
    }

    #[test]
    fn sustainable_but_slow_seek_reports_the_gap() {
        let p = TierPolicy {
            gap_margin_s: 0.7,
            ..TierPolicy::default()
        };
        let results = [result("full", 3, 1_600.0), result("short", 2, 1_400.0)];
        let pick = ready(&select_tier(&results, &p, &TierPreference::Automatic)).clone();
        assert_eq!(pick.tier, "short", "fastest sustainable");
        assert!(!pick.within_gap);
        assert!((pick.expected_gap_ms - 2_100.0).abs() < 1e-9);
    }

    #[test]
    fn nothing_measured_is_unavailable() {
        let s = select_tier(&[], &TierPolicy::default(), &TierPreference::Automatic);
        assert_eq!(s, TierSelection::Unavailable(TierUnavailable::NotMeasured));
        assert!(TierUnavailable::TooSlow { best_ms: 3_000.0 }
            .to_string()
            .contains("3000 ms"));
    }

    #[test]
    fn preference_for_a_sustainable_tier_is_honoured() {
        let results = [result("full", 3, 500.0), result("short", 2, 200.0)];
        let pref = TierPreference::Fixed("short".into());
        let pick = ready(&select_tier(&results, &TierPolicy::default(), &pref)).clone();
        assert_eq!(pick.tier, "short");
        assert_eq!(pick.source, PickSource::Preference);
    }

    #[test]
    fn preference_for_an_unsustainable_or_unknown_tier_falls_back() {
        let results = [result("full", 3, 5_000.0), result("short", 2, 400.0)];
        for (wanted, reason) in [
            ("full", "it cannot keep up on this computer"),
            ("nope", "it was not measured"),
        ] {
            let pref = TierPreference::Fixed(wanted.into());
            let pick = ready(&select_tier(&results, &TierPolicy::default(), &pref)).clone();
            assert_eq!(pick.tier, "short");
            assert_eq!(
                pick.source,
                PickSource::PreferenceRejected {
                    requested: wanted.into(),
                    reason: reason.into()
                }
            );
        }
        let none = [result("full", 3, 5_000.0)];
        let pref = TierPreference::Fixed("full".into());
        assert!(matches!(
            select_tier(&none, &TierPolicy::default(), &pref),
            TierSelection::Unavailable(TierUnavailable::TooSlow { .. })
        ));
    }
}
