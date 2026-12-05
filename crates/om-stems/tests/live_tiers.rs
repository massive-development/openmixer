//! The start-up benchmark and tier choice with a controlled network: fast and slow fake run times
//! give the expected tier, nothing sustainable leaves live stems unavailable with a reason, and
//! the benchmark can be cancelled and is bounded in time. Policy values here are test values, not
//! the defaults (which wait for T8 measurements).

use om_stems::{
    bench_tiers, benchmark, offered_tiers, select_tier, BenchCancel, BenchConfig, BenchError,
    ControlledInference, Latency, LiveTier, LiveTierCatalog, ModelContract, ModelManifest,
    StemError, TierModel, TierPolicy, TierPreference, TierSelection, TierUnavailable,
};
use std::collections::HashMap;
use std::time::Duration;

/// Short segments keep the runs cheap: 8,192 frames, hop 6,144 (139 ms at 44.1 kHz).
const SEG: usize = 8_192;
const WAIT: Duration = Duration::from_secs(10);

fn contract() -> ModelContract {
    ModelContract {
        segment_samples: SEG,
        ..ModelContract::htdemucs()
    }
}

/// Two decks at rate 1.0 with U = 0.6 allow T <= 41.8 ms; no gap limit.
fn policy() -> TierPolicy {
    TierPolicy {
        decks: 2,
        max_rate: 1.0,
        utilisation: 0.6,
        max_gap_s: 60.0,
        gap_margin_s: 0.0,
    }
}

/// Fast enough by a wide margin.
const FAST: Duration = Duration::ZERO;
/// Too slow by a wide margin.
const SLOW: Duration = Duration::from_millis(150);

fn manifest(id: &str) -> ModelManifest {
    ModelManifest {
        id: id.into(),
        contract: Some(contract()),
        ..ModelManifest::htdemucs("https://example.invalid/model", &"ab".repeat(32), 1)
    }
}

fn catalog(tiers: &[(&str, u32, bool)]) -> LiveTierCatalog {
    let tiers = tiers
        .iter()
        .map(|&(id, rank, hosted)| LiveTier {
            id: id.into(),
            rank,
            model: if hosted {
                TierModel::Hosted(Box::new(manifest(&format!("{id}.onnx"))))
            } else {
                TierModel::Unavailable(om_stems::UNHOSTED.into())
            },
        })
        .collect();
    LiveTierCatalog::new(tiers).expect("valid catalogue")
}

fn quick() -> BenchConfig {
    BenchConfig {
        warmup_runs: 1,
        timed_runs: 3,
        budget: Duration::from_secs(20),
    }
}

/// Benchmarks `catalog` with a run time per tier id and returns the selection.
fn run(
    catalog: &LiveTierCatalog,
    latency: &HashMap<&str, Duration>,
    preference: &TierPreference,
) -> (Vec<String>, TierSelection) {
    let outcome = bench_tiers(
        catalog,
        preference,
        &policy(),
        &quick(),
        &BenchCancel::new(),
        |tier, _| Ok(ControlledInference::new(Latency::Delay(latency[tier.id.as_str()])).0),
    )
    .expect("not cancelled");
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let measured = outcome.results.iter().map(|r| r.tier.clone()).collect();
    (
        measured,
        select_tier(&outcome.results, &policy(), preference),
    )
}

fn picked(selection: &TierSelection) -> &str {
    match selection {
        TierSelection::Ready(p) => &p.tier,
        other => panic!("expected a tier, got {other:?}"),
    }
}

#[test]
fn fast_machine_picks_full_and_skips_the_rest() {
    let cat = catalog(&[("full", 3, true), ("light", 1, true)]);
    let latency = HashMap::from([("full", FAST), ("light", FAST)]);
    let (measured, selection) = run(&cat, &latency, &TierPreference::Automatic);
    assert_eq!(picked(&selection), "full");
    assert_eq!(measured, ["full"], "lower tiers are not measured");
}

#[test]
fn slow_machine_picks_a_lighter_tier_and_hides_full() {
    let cat = catalog(&[
        ("full", 3, true),
        ("short-segment", 2, false),
        ("light", 1, true),
    ]);
    let latency = HashMap::from([("full", SLOW), ("light", FAST)]);
    let (measured, selection) = run(&cat, &latency, &TierPreference::Automatic);
    assert_eq!(picked(&selection), "light");
    assert_eq!(measured, ["full", "light"]);
    let TierSelection::Ready(pick) = &selection else {
        unreachable!()
    };
    assert!(pick.t_ms < 41.8, "{pick:?}");
}

#[test]
fn nothing_sustainable_is_unavailable_with_a_reason() {
    let cat = catalog(&[("full", 3, true), ("light", 1, true)]);
    let latency = HashMap::from([("full", SLOW), ("light", SLOW)]);
    let (_, selection) = run(&cat, &latency, &TierPreference::Automatic);
    let TierSelection::Unavailable(why @ TierUnavailable::TooSlow { best_ms }) = &selection else {
        panic!("expected unavailable, got {selection:?}");
    };
    assert!(*best_ms >= 150.0);
    assert!(why.to_string().contains("too slowly"));
}

#[test]
fn hidden_highest_tier_and_preference_from_measured_results() {
    let cat = catalog(&[
        ("full", 3, true),
        ("short-segment", 2, true),
        ("light", 1, true),
    ]);
    let latency = HashMap::from([("full", SLOW), ("short-segment", FAST), ("light", FAST)]);
    let (_, selection) = run(&cat, &latency, &TierPreference::Automatic);
    assert_eq!(picked(&selection), "short-segment");
    let outcome_results = {
        let o = bench_tiers(
            &cat,
            &TierPreference::Automatic,
            &policy(),
            &quick(),
            &BenchCancel::new(),
            |tier, _| Ok(ControlledInference::new(Latency::Delay(latency[tier.id.as_str()])).0),
        )
        .expect("runs");
        o.results
    };
    assert_eq!(
        offered_tiers(&cat, &outcome_results, &policy()),
        ["short-segment", "light"],
        "full cannot be sustained, so it is not offered"
    );
    // A preferred lower tier is measured first and honoured.
    let (measured, selection) = run(&cat, &latency, &TierPreference::Fixed("light".into()));
    assert_eq!(measured[0], "light");
    assert_eq!(picked(&selection), "light");
}

#[test]
fn load_failure_is_recorded_and_the_next_tier_tried() {
    let cat = catalog(&[("full", 3, true), ("light", 1, true)]);
    let outcome = bench_tiers(
        &cat,
        &TierPreference::Automatic,
        &policy(),
        &quick(),
        &BenchCancel::new(),
        |tier, _| {
            if tier.id == "full" {
                Err(StemError::Inference("cannot build the session".into()))
            } else {
                Ok(ControlledInference::new(Latency::Delay(FAST)).0)
            }
        },
    )
    .expect("runs");
    assert_eq!(outcome.failures.len(), 1);
    assert_eq!(outcome.failures[0].0, "full");
    let selection = select_tier(&outcome.results, &policy(), &TierPreference::Automatic);
    assert_eq!(picked(&selection), "light");
}

#[test]
fn measure_reports_median_load_and_hop() {
    let (inference, control) = ControlledInference::new(Latency::Delay(FAST));
    let m = benchmark(|| Ok(inference), &contract(), &quick(), &BenchCancel::new()).expect("runs");
    assert_eq!(m.runs_ms.len(), 3);
    assert_eq!(control.finished(), 4, "one warm-up and three timed runs");
    assert!((m.hop_ms - 6_144.0 / 44.1).abs() < 1e-9);
    let mut sorted = m.runs_ms.clone();
    sorted.sort_by(f64::total_cmp);
    assert_eq!(m.t_ms, sorted[1]);
}

#[test]
fn cancel_stops_a_run_in_progress() {
    let (inference, control) = ControlledInference::new(Latency::Gate);
    let cancel = BenchCancel::new();
    let canceller = cancel.clone();
    let bench =
        std::thread::spawn(move || benchmark(|| Ok(inference), &contract(), &quick(), &cancel));
    assert!(control.wait_started(1, WAIT), "the warm-up started");
    canceller.cancel();
    let result = bench.join().expect("bench thread");
    assert!(matches!(result, Err(BenchError::Cancelled)), "{result:?}");
    assert_eq!(control.stopped(), 1);
    // A cancelled handle refuses to start again.
    let (again, _) = ControlledInference::new(Latency::Delay(FAST));
    assert!(matches!(
        benchmark(|| Ok(again), &contract(), &quick(), &canceller),
        Err(BenchError::Cancelled)
    ));
}

#[test]
fn budget_bounds_a_run_that_never_ends() {
    let (inference, control) = ControlledInference::new(Latency::Gate);
    let config = BenchConfig {
        budget: Duration::from_millis(50),
        ..quick()
    };
    let result = benchmark(|| Ok(inference), &contract(), &config, &BenchCancel::new());
    assert!(
        matches!(result, Err(BenchError::TimedOut { completed: 0 })),
        "{result:?}"
    );
    assert_eq!(control.stopped(), 1);
}

#[test]
fn cancel_during_tiers_returns_cancelled() {
    let cat = catalog(&[("full", 3, true), ("light", 1, true)]);
    let cancel = BenchCancel::new();
    cancel.cancel();
    let result = bench_tiers(
        &cat,
        &TierPreference::Automatic,
        &policy(),
        &quick(),
        &cancel,
        |_, _| Ok(ControlledInference::new(Latency::Delay(FAST)).0),
    );
    assert!(matches!(result, Err(BenchError::Cancelled)));
}
