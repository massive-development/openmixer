//! Vocal-overlap avoidance: compares the outgoing track's vocal regions with the incoming track's
//! regions over the transition window and asks for the outgoing vocals to fade when both sing.
//!
//! Only stem-derived, confident regions with stems present on both decks take part: a full-mix
//! fallback is an estimate and never moves a stem, and a deck without cached stems keeps the
//! planner's previous behaviour. Pure and deterministic; no engine access.

use crate::plan::PlanOptions;
use crate::readback::read_param;
use crate::stem_fade::{vocals_out, StemFadePlan, VOCALS};
use crate::types::{DeckInfo, VocalRegion};
use om_core::param_id::StemParam;
use om_core::ParamId;

/// The outgoing vocal gain, from the snapshot when it has one.
fn vocal_gain(opts: &PlanOptions<'_>, deck: u8) -> f64 {
    opts.snapshot
        .and_then(|s| {
            read_param(
                s,
                &ParamId::Stem {
                    deck,
                    stem: VOCALS,
                    p: StemParam::Volume,
                },
            )
        })
        .unwrap_or(1.0)
}

/// The first overlap between the outgoing mix window `[start, start + length]` and the incoming
/// cued window mapped onto the outgoing beat clock, in outgoing beats. Both sides must carry
/// eligible (stem-derived, confident) regions.
/// The incoming deck is sync-locked, so incoming beat `b` sounds at outgoing beat
/// `start + (b - in_cue)`.
pub fn vocal_overlap(
    out: &DeckInfo,
    inc: &DeckInfo,
    start: f64,
    length: f64,
    in_cue: f64,
) -> Option<(f64, f64)> {
    if !(length.is_finite() && length > 0.0 && start.is_finite() && in_cue.is_finite()) {
        return None;
    }
    let end = start + length;
    if !end.is_finite() {
        return None;
    }
    for o in out
        .vocal_regions
        .iter()
        .filter(|r| r.eligible_for_stem_move())
    {
        let o0 = o.start_beat.max(start);
        let o1 = o.end_beat.min(end);
        if o1.is_nan() || o1 <= o0 {
            continue;
        }
        for i in inc
            .vocal_regions
            .iter()
            .filter(|r| r.eligible_for_stem_move())
        {
            let shifted = shift_to_outgoing(i, start, in_cue);
            let s = o0.max(shifted.0);
            let e = o1.min(shifted.1);
            if e > s {
                return Some((s, e));
            }
        }
    }
    None
}

fn shift_to_outgoing(region: &VocalRegion, start: f64, in_cue: f64) -> (f64, f64) {
    (
        start + (region.start_beat - in_cue),
        start + (region.end_beat - in_cue),
    )
}

/// The outgoing vocal fade for a transition where both sides sing at once, or `None` when the
/// decks lack stems, the overlap is absent, or the regions are fallback/low-confidence.
/// The fade runs across the transition window from the snapshot's vocal gain to silence.
pub(crate) fn vocal_overlap_fade(
    out: &DeckInfo,
    inc: &DeckInfo,
    start: f64,
    length: f64,
    in_cue: f64,
    opts: &PlanOptions<'_>,
) -> Option<StemFadePlan> {
    if !(out.has_stems && inc.has_stems) {
        return None;
    }
    vocal_overlap(out, inc, start, length, in_cue)?;
    Some(vocals_out(
        vocal_gain(opts, out.deck),
        out.deck,
        start,
        length,
    ))
}
