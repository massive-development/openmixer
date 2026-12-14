//! Live stems (ADR 0010) as the front end sees them: the app-wide state for the settings page,
//! and each deck's separation for its stems panel, with the reason a front end words itself. The
//! models are `om_ui::stems::LiveStemsState` and the engine's `LiveStemState`.

use om_core::LiveStemState;
use om_ui::settings::{device_words, live_device_choices, live_tier_choices, tier_words};
use om_ui::settings::{format_gib, LiveChoice};
use om_ui::stems::{LiveStemsState, LiveUnavailable};
use serde::Serialize;
use std::time::Duration;

/// A countdown is rounded to this, so the panel is told about it a few times a second, not on
/// every tick.
const READY_IN_STEP_MS: f64 = 100.0;

/// The wire name of a reason: `noOnnxBuild`, `modelNotInstalled`, `licenceNotAccepted`,
/// `belowMinimumMemory`, `tooSlow` or `failed`.
pub fn reason_id(why: &LiveUnavailable) -> &'static str {
    match why {
        LiveUnavailable::NoOnnxBuild => "noOnnxBuild",
        LiveUnavailable::ModelNotInstalled(_) => "modelNotInstalled",
        LiveUnavailable::LicenceNotAccepted => "licenceNotAccepted",
        LiveUnavailable::BelowMinimumMemory { .. } => "belowMinimumMemory",
        LiveUnavailable::TooSlow(_) => "tooSlow",
        LiveUnavailable::Failed(_) => "failed",
    }
}

/// Live stems running: what the settings line prints.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveReadyDto {
    /// `full quality`.
    pub quality: String,
    /// `CPU`.
    pub processor: String,
    /// Run time of one segment, in milliseconds.
    pub segment_ms: f64,
    /// Expected wait for stems after a load or seek, in milliseconds.
    pub gap_ms: f64,
    /// Things worth saying (a device fell back to CPU, a tier stepped down), as the host words
    /// them.
    pub notes: Vec<String>,
}

/// One choice of the device or quality select.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChoiceDto {
    pub id: &'static str,
    pub label: &'static str,
    pub available: bool,
    /// Why it cannot be picked.
    pub note: Option<&'static str>,
}

impl From<LiveChoice> for ChoiceDto {
    fn from(c: LiveChoice) -> Self {
        Self {
            id: c.id,
            label: c.label,
            available: c.available,
            note: c.note,
        }
    }
}

/// Live stems for the settings page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveFactsDto {
    /// `off`, `starting`, `ready` or `unavailable`.
    pub state: &'static str,
    /// Why live stems are unavailable ([`reason_id`]); null otherwise.
    pub reason: Option<&'static str>,
    /// The host's reason in its own words, for the log-minded; null unless unavailable.
    pub detail: Option<String>,
    pub ready: Option<LiveReadyDto>,
    /// Memory the whole app holds (`3.8 GB`); null when the host cannot tell.
    pub memory: Option<String>,
    pub devices: Vec<ChoiceDto>,
    pub tiers: Vec<ChoiceDto>,
}

impl LiveFactsDto {
    /// `state` with the choices the host offers (`hosted` tiers) and the app's memory.
    pub fn new(state: &LiveStemsState, hosted: &[String], memory: Option<u64>) -> Self {
        let (name, reason) = state_name(state);
        Self {
            state: name,
            reason,
            detail: match state {
                LiveStemsState::Unavailable(why) => Some(why.line()),
                _ => None,
            },
            ready: match state {
                LiveStemsState::Ready(r) => Some(LiveReadyDto {
                    quality: tier_words(&r.tier),
                    processor: device_words(&r.device),
                    segment_ms: r.t_ms,
                    gap_ms: r.expected_gap_ms,
                    notes: r.notes.clone(),
                }),
                _ => None,
            },
            memory: memory.map(format_gib),
            devices: live_device_choices().into_iter().map(Into::into).collect(),
            tiers: live_tier_choices(hosted)
                .into_iter()
                .map(Into::into)
                .collect(),
        }
    }
}

/// The app-wide state's wire name and reason.
fn state_name(state: &LiveStemsState) -> (&'static str, Option<&'static str>) {
    match state {
        LiveStemsState::Off => ("off", None),
        LiveStemsState::Starting => ("starting", None),
        LiveStemsState::Ready(_) => ("ready", None),
        LiveStemsState::Unavailable(why) => ("unavailable", Some(reason_id(why))),
    }
}

/// One deck's live stems for its panel.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDeckDto {
    /// `off` (turned off), `starting` (measuring this computer), `idle` (ready, but this deck is
    /// not separating), `separating` (attached, playing the full mix until stems are ready),
    /// `ready` (playing from live stems) or `unavailable`.
    pub state: &'static str,
    /// Why live stems are unavailable ([`reason_id`]); null otherwise.
    pub reason: Option<&'static str>,
    /// While separating: about how long until stems, rounded to 100 ms; null when there is no
    /// estimate.
    pub ready_in_ms: Option<f64>,
    /// While separating: the whole expected wait, for the progress strip.
    pub gap_ms: Option<f64>,
}

impl LiveDeckDto {
    /// The deck's state from its engine report, the app-wide state and how long it has been
    /// separating.
    pub fn new(deck: LiveStemState, app: &LiveStemsState, separating_for: Duration) -> Self {
        let gap_ms = match app {
            LiveStemsState::Ready(r) if r.expected_gap_ms > 0.0 => Some(r.expected_gap_ms),
            _ => None,
        };
        let (state, reason) = match (deck, app) {
            (LiveStemState::Pending, _) => {
                return Self {
                    state: "separating",
                    reason: None,
                    ready_in_ms: gap_ms.and_then(|gap| ready_in(gap, separating_for)),
                    gap_ms,
                }
            }
            (LiveStemState::Ready, _) => ("ready", None),
            (_, LiveStemsState::Unavailable(why)) => ("unavailable", Some(reason_id(why))),
            (LiveStemState::Unavailable, _) => ("unavailable", Some("failed")),
            (_, LiveStemsState::Off) => ("off", None),
            (_, LiveStemsState::Starting) => ("starting", None),
            (_, LiveStemsState::Ready(_)) => ("idle", None),
        };
        Self {
            state,
            reason,
            ready_in_ms: None,
            gap_ms: None,
        }
    }
}

/// The expected wait left after `elapsed`, rounded up to [`READY_IN_STEP_MS`]; `None` once it
/// has passed (the stems are late, so no time is promised).
pub fn ready_in(gap_ms: f64, elapsed: Duration) -> Option<f64> {
    let left = gap_ms - elapsed.as_secs_f64() * 1000.0;
    (left > 0.0).then(|| (left / READY_IN_STEP_MS).ceil() * READY_IN_STEP_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_ui::stems::LiveStemsReady;

    fn ready(gap_ms: f64) -> LiveStemsState {
        LiveStemsState::Ready(LiveStemsReady {
            tier: "full".into(),
            device: "cpu".into(),
            t_ms: 83.0,
            expected_gap_ms: gap_ms,
            asleep: false,
            notes: vec!["a note".into()],
        })
    }

    #[test]
    fn every_reason_has_its_wire_name() {
        let cases = [
            (LiveUnavailable::NoOnnxBuild, "noOnnxBuild"),
            (
                LiveUnavailable::ModelNotInstalled("x".into()),
                "modelNotInstalled",
            ),
            (LiveUnavailable::LicenceNotAccepted, "licenceNotAccepted"),
            (
                LiveUnavailable::BelowMinimumMemory {
                    total_gb: 8.0,
                    needed_gb: 16.0,
                },
                "belowMinimumMemory",
            ),
            (LiveUnavailable::TooSlow("t".into()), "tooSlow"),
            (LiveUnavailable::Failed("f".into()), "failed"),
        ];
        for (why, id) in cases {
            assert_eq!(reason_id(&why), id);
        }
    }

    #[test]
    fn a_deck_state_follows_the_engine_then_the_app() {
        let none = Duration::ZERO;
        let off = LiveStemsState::Off;
        let slow = LiveStemsState::Unavailable(LiveUnavailable::TooSlow("t".into()));
        let state = |deck, app: &LiveStemsState| LiveDeckDto::new(deck, app, none).state;
        assert_eq!(state(LiveStemState::Off, &off), "off");
        assert_eq!(
            state(LiveStemState::Off, &LiveStemsState::Starting),
            "starting"
        );
        assert_eq!(state(LiveStemState::Off, &ready(1_000.0)), "idle");
        assert_eq!(state(LiveStemState::Pending, &ready(1_000.0)), "separating");
        assert_eq!(state(LiveStemState::Ready, &ready(1_000.0)), "ready");
        // A deck that still plays live stems says so even when the app has moved on.
        assert_eq!(state(LiveStemState::Ready, &off), "ready");
        let dto = LiveDeckDto::new(LiveStemState::Off, &slow, none);
        assert_eq!((dto.state, dto.reason), ("unavailable", Some("tooSlow")));
        let dto = LiveDeckDto::new(LiveStemState::Unavailable, &ready(1.0), none);
        assert_eq!((dto.state, dto.reason), ("unavailable", Some("failed")));
    }

    #[test]
    fn separating_counts_down_the_expected_wait() {
        let dto = LiveDeckDto::new(
            LiveStemState::Pending,
            &ready(1_300.0),
            Duration::from_millis(120),
        );
        assert_eq!(dto.ready_in_ms, Some(1_200.0));
        assert_eq!(dto.gap_ms, Some(1_300.0));
        let late = LiveDeckDto::new(
            LiveStemState::Pending,
            &ready(1_300.0),
            Duration::from_secs(2),
        );
        assert_eq!(late.ready_in_ms, None, "no time is promised once it passed");
        let unknown = LiveDeckDto::new(
            LiveStemState::Pending,
            &LiveStemsState::Starting,
            Duration::ZERO,
        );
        assert_eq!((unknown.ready_in_ms, unknown.gap_ms), (None, None));
        assert_eq!(ready_in(1_000.0, Duration::from_millis(901)), Some(100.0));
    }

    #[test]
    fn the_settings_facts_carry_the_ready_line_and_the_choices() {
        let facts = LiveFactsDto::new(&ready(300.0), &["full".into()], Some(3 << 30));
        assert_eq!(facts.state, "ready");
        let r = facts.ready.as_ref().expect("ready");
        assert_eq!(
            (r.quality.as_str(), r.processor.as_str()),
            ("full quality", "CPU")
        );
        assert_eq!(facts.memory.as_deref(), Some("3.0 GB"));
        assert_eq!(facts.devices[0].id, "auto");
        assert!(facts
            .tiers
            .iter()
            .any(|t| t.id == "short-segment" && !t.available));
        let json = serde_json::to_string(&facts).unwrap();
        assert!(json.contains("\"segmentMs\":83.0") && json.contains("\"gapMs\":300.0"));
        let off = LiveFactsDto::new(&LiveStemsState::Off, &[], None);
        assert_eq!((off.state, off.memory), ("off", None));
        let gone = LiveFactsDto::new(
            &LiveStemsState::Unavailable(LiveUnavailable::LicenceNotAccepted),
            &[],
            None,
        );
        assert_eq!(gone.reason, Some("licenceNotAccepted"));
        assert!(gone.detail.is_some_and(|d| d.contains("licence")));
    }
}
