//! Track structure for Automix and cue suggestions: onset times, a loudness curve, change points,
//! labelled sections and suggested mix-in and mix-out points (start and end of the loud part).
//! Stateless and thread-safe. Nothing here knows the beat grid; [`arrange`](crate::arrange) puts the
//! sections on it. [`StructureAnalyzer`] is the job-service wrapper (id "structure").

use crate::change_points::{find_changes, ChangePoint};
use crate::section_labels::{label_sections, merge_alike, LabelInputs, DROP, MAIN};
use crate::segmenter::{
    compute_energy_curve, compute_low_curve, segment_sections, EnergyCurve, Section, SegmentOptions,
};
use crate::{
    compute_band_onsets, pick_onsets, AnalysisContext, Analyzer, AudioClip, FrequencyBand,
    OnsetOptions, OnsetPickOptions, SubProgressContext,
};
use serde_json::{json, Value};

/// Format of the JSON payload and version of the analyser. 2 added change points and the labels
/// "build" and "drop".
const FORMAT_VERSION: i32 = 2;
/// The first format: no change points, and only "intro", "main", "breakdown" and "outro".
pub const LEGACY_STRUCTURE_VERSION: i32 = 1;
/// Block length of the loudness curve.
const ENERGY_HOP_SECONDS: f64 = 0.5;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StructureResult {
    pub onset_seconds: Vec<f64>,
    pub energy: EnergyCurve,
    /// Where parts enter and leave, in time order. Empty in a version 1 payload.
    pub changes: Vec<ChangePoint>,
    /// As analysed: not aligned to any grid.
    pub sections: Vec<Section>,
    pub mix_in_seconds: f64,
    pub mix_out_seconds: f64,
}

/// Lenient numeric read: a missing or non-numeric property is zero.
fn num(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn num_list(v: &Value, key: &str) -> Vec<f64> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect())
        .unwrap_or_default()
}

fn sections_from(v: &Value) -> Vec<Section> {
    let read = |s: &Value| Section {
        start_seconds: num(s, "start"),
        end_seconds: num(s, "end"),
        energy: num(s, "energy") as f32,
        label: s
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    };
    v.get("sections")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(read).collect())
        .unwrap_or_default()
}

fn changes_from(v: &Value) -> Vec<ChangePoint> {
    let read = |c: &Value| ChangePoint {
        seconds: num(c, "at"),
        strength: num(c, "strength"),
    };
    v.get("changes")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(read).collect())
        .unwrap_or_default()
}

impl StructureResult {
    /// Pretty-printed JSON payload (format version 2).
    pub fn to_json(&self) -> String {
        let sections: Vec<Value> = self
            .sections
            .iter()
            .map(|s| {
                json!({
                    "start": s.start_seconds,
                    "end": s.end_seconds,
                    "energy": s.energy,
                    "label": s.label,
                })
            })
            .collect();
        let changes: Vec<Value> = self
            .changes
            .iter()
            .map(|c| json!({ "at": c.seconds, "strength": c.strength }))
            .collect();
        let value = json!({
            "version": FORMAT_VERSION,
            "onsets": self.onset_seconds,
            "energyHop": self.energy.hop_seconds,
            "energy": self.energy.values,
            "changes": changes,
            "sections": sections,
            "mixIn": self.mix_in_seconds,
            "mixOut": self.mix_out_seconds,
        });
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }

    /// Reads formats 1 and 2. `None` for malformed JSON, a non-object, or any other version.
    pub fn from_json(json: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(json).ok()?;
        let version = num(&v, "version") as i32;
        if !v.is_object() || !(LEGACY_STRUCTURE_VERSION..=FORMAT_VERSION).contains(&version) {
            return None;
        }
        Some(Self {
            onset_seconds: num_list(&v, "onsets"),
            energy: EnergyCurve {
                hop_seconds: num(&v, "energyHop"),
                values: num_list(&v, "energy")
                    .into_iter()
                    .map(|x| x as f32)
                    .collect(),
            },
            changes: changes_from(&v),
            sections: sections_from(&v),
            mix_in_seconds: num(&v, "mixIn"),
            mix_out_seconds: num(&v, "mixOut"),
        })
    }
}

/// Whether the full track plays: what the loud part is called depends on what came before it.
fn is_loud_part(section: &Section) -> bool {
    section.label == MAIN || section.label == DROP
}

/// Mix-in is the start of the first main or drop section, mix-out the end of the last; the whole
/// clip when there is none.
fn set_mix_points(r: &mut StructureResult, duration: f64) {
    r.mix_in_seconds = 0.0;
    r.mix_out_seconds = duration;
    if let Some(first) = r.sections.iter().find(|s| is_loud_part(s)) {
        r.mix_in_seconds = first.start_seconds;
    }
    if let Some(last) = r.sections.iter().rev().find(|s| is_loud_part(s)) {
        r.mix_out_seconds = last.end_seconds;
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StructureEstimator {
    options: SegmentOptions,
}

impl StructureEstimator {
    pub fn new(options: SegmentOptions) -> Self {
        Self { options }
    }

    /// `None` when cancelled.
    pub fn estimate(
        &self,
        clip: &AudioClip,
        context: &dyn AnalysisContext,
    ) -> Option<StructureResult> {
        let onset_step = SubProgressContext::new(context, 0.0, 0.9);
        let onset_options = OnsetOptions {
            fft_order: 10,
            hop: 512,
            mean_window_seconds: 0.1,
        };
        let envelopes = compute_band_onsets(
            clip,
            &onset_options,
            &[FrequencyBand::default()],
            &onset_step,
        )?;

        let onsets = pick_onsets(&envelopes[0], &OnsetPickOptions::default());
        if context.is_cancelled() {
            return None;
        }
        let r = self.describe(clip, onsets);
        context.set_progress(1.0);
        Some(r)
    }

    fn describe(&self, clip: &AudioClip, onset_seconds: Vec<f64>) -> StructureResult {
        let energy = compute_energy_curve(clip, ENERGY_HOP_SECONDS);
        let low = compute_low_curve(clip, ENERGY_HOP_SECONDS);
        let mut sections = segment_sections(&energy, &low, &self.options);
        let duration = clip.duration_seconds();
        if let Some(last) = sections.last_mut() {
            last.end_seconds = last.end_seconds.min(duration);
        }
        let inputs = LabelInputs {
            energy: &energy,
            low: &low,
            onset_seconds: &onset_seconds,
            main_within_db: self.options.main_within_db,
        };
        label_sections(&mut sections, &inputs);
        merge_alike(&mut sections, &energy, &low);
        let mut r = StructureResult {
            changes: find_changes(clip),
            onset_seconds,
            energy,
            sections,
            ..StructureResult::default()
        };
        set_mix_points(&mut r, duration);
        r
    }
}

/// [`Analyzer`] wrapper for the job service (id "structure").
#[derive(Debug, Clone, Copy, Default)]
pub struct StructureAnalyzer {
    estimator: StructureEstimator,
}

impl Analyzer for StructureAnalyzer {
    fn id(&self) -> &str {
        "structure"
    }

    fn version(&self) -> i32 {
        // Version 1 payloads have no change points and older labels, so they are re-analysed.
        FORMAT_VERSION
    }

    fn analyze(&self, clip: &AudioClip, context: &dyn AnalysisContext) -> Option<String> {
        let result = self.estimator.estimate(clip, context)?;
        if context.is_cancelled() {
            return None;
        }
        Some(result.to_json())
    }
}

#[cfg(test)]
mod tests;
