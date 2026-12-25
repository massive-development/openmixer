//! The entry, exit and cue windows of a plan, and the start, length and cue chosen inside them.
//!
//! Every bound comes from the track itself (grid, phrases, sections, mix points, length) and the
//! planning options: there are no margins of its own.

use crate::plan::{PlanError, PlanOptions, LENGTHS};
use crate::types::{DeckInfo, GridView, SectionKind};
use om_core::{
    AutomixCueReason as CueReason, AutomixLengthReason as LengthReason, AutomixPlanInfo,
    AutomixStartReason as StartReason, AutomixWindow as Window,
};

/// What the windows settle.
pub(super) struct Frame {
    pub start: f64,
    pub length: f64,
    pub cue: f64,
    pub info: AutomixPlanInfo,
}

/// Rounds `beat` up to a multiple of `bar`, tolerating float noise.
fn ceil_to(beat: f64, bar: f64) -> f64 {
    ((beat / bar) - 1e-9).ceil() * bar
}

fn floor_to(beat: f64, bar: f64) -> f64 {
    ((beat / bar) + 1e-9).floor() * bar
}

fn round_to(beat: f64, bar: f64) -> f64 {
    (beat / bar).round() * bar
}

/// The windows, start, length and cue of one transition, or why none fits.
pub(super) fn frame(
    out: &DeckInfo,
    inc: &DeckInfo,
    inc_grid: &dyn GridView,
    opts: &PlanOptions<'_>,
    cut: bool,
    key_ok: Option<bool>,
    distance: f64,
) -> Result<Frame, PlanError> {
    let bar = out.beats_per_bar();
    let remaining = out.length_beats - opts.out_position_beat;
    let min_len = opts.min_length_beats.max(0.0);
    if !cut && remaining < min_len {
        return Err(PlanError::OutgoingTooShort {
            remaining: remaining.max(0.0),
            min: min_len,
        });
    }
    let earliest = ceil_to(opts.out_position_beat + opts.lead_beats.max(0.0), bar);
    let (wanted, mut length_reason) = if cut {
        (0.0, LengthReason::Cut)
    } else {
        pick_length(out, inc, opts, key_ok, distance)
    };
    let (start, start_reason) = pick_start(out, opts, wanted, earliest, bar)?;
    // Shrink the length until it fits before the end of the outgoing track.
    let mut length = wanted;
    if !cut {
        length = fit_length(wanted, out.length_beats - start, min_len).ok_or(PlanError::NoRoom)?;
        if length < wanted {
            length_reason = LengthReason::FitOutgoing;
        }
    } else if start > out.length_beats {
        return Err(PlanError::NoRoom);
    }

    let first_bar = ceil_to(inc_grid.beat_at_frame(0), inc.beats_per_bar().max(1.0)).max(0.0);
    let (mut cue, mut cue_reason) = match (inc.user_cue, inc.mix_in) {
        (Some(c), _) => (c, CueReason::UserCue),
        (None, Some(c)) => (c, CueReason::MixIn),
        (None, None) => (first_bar, CueReason::FirstBar),
    };
    let fits = |cue: f64, length: f64| inc.length_beats - cue >= length.max(1.0);
    if !fits(cue, length) {
        if cue_reason == CueReason::UserCue {
            // The user's cue stays: a shorter mix may still fit after it.
            if let Some(shorter) =
                fit_length(length, inc.length_beats - cue, min_len).filter(|_| !cut)
            {
                length = shorter;
                length_reason = LengthReason::FitIncoming;
            }
        } else if fits(first_bar, length) {
            (cue, cue_reason) = (first_bar, CueReason::FirstBar);
        }
    }
    if !fits(cue, length) {
        return Err(PlanError::IncomingTooShort {
            remaining: (inc.length_beats - cue).max(0.0),
            needed: length.max(1.0),
        });
    }

    let shortest = if cut { 0.0 } else { min_len };
    let entry = Window {
        earliest,
        preferred: start,
        latest: floor_to(out.length_beats - shortest, bar).max(start),
    };
    let exit = Window {
        earliest: start + shortest,
        preferred: start + length,
        latest: out.length_beats.max(start + length),
    };
    let cue_window = Window {
        earliest: first_bar.min(cue),
        preferred: cue,
        latest: (inc.length_beats - length.max(1.0)).max(cue),
    };
    Ok(Frame {
        start,
        length,
        cue,
        info: AutomixPlanInfo {
            entry,
            exit,
            cue: cue_window,
            length_beats: length,
            start: start_reason,
            cue_reason,
            length: length_reason,
            ..AutomixPlanInfo::default()
        },
    })
}

/// The length the planner would like, before it is fitted to the track.
fn pick_length(
    out: &DeckInfo,
    inc: &DeckInfo,
    opts: &PlanOptions<'_>,
    key_ok: Option<bool>,
    distance: f64,
) -> (f64, LengthReason) {
    if let Some(want) = opts.length_beats {
        return (snap_length(want), LengthReason::Asked);
    }
    let length = if key_ok == Some(false) || distance > opts.policy.tuning.short_above_gap {
        LENGTHS[0]
    } else if distance <= opts.policy.tuning.long_up_to_gap
        && (out.outro_beats() >= LENGTHS[2] || inc.intro_beats() >= LENGTHS[2])
    {
        LENGTHS[2]
    } else {
        LENGTHS[1]
    };
    (length, LengthReason::Picked)
}

/// The allowed length nearest to `want`.
fn snap_length(want: f64) -> f64 {
    LENGTHS
        .into_iter()
        .min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs()))
        .unwrap_or(LENGTHS[1])
}

/// The longest allowed length not above `length` that fits in `available` beats and is at least
/// `min_len`. `None` when not even the shortest fits.
fn fit_length(length: f64, available: f64, min_len: f64) -> Option<f64> {
    LENGTHS
        .into_iter()
        .rev()
        .filter(|l| *l <= length + 1e-9 && *l + 1e-9 >= min_len)
        .find(|l| *l <= available + 1e-9)
}

/// The start beat on the outgoing grid: on a bar, on a phrase line when the track marks no place
/// of its own or the marked place had to move.
fn pick_start(
    out: &DeckInfo,
    opts: &PlanOptions<'_>,
    length: f64,
    earliest: f64,
    bar: f64,
) -> Result<(f64, StartReason), PlanError> {
    if opts.start_asap {
        return Ok((earliest, StartReason::Asap));
    }
    let marked = out
        .mix_out
        .map(|b| (b, StartReason::MixOut))
        .or_else(|| {
            out.last_section(SectionKind::Outro)
                .map(|s| (s.start_beat, StartReason::Outro))
        })
        .or_else(|| {
            out.sections
                .iter()
                .filter(|s| s.kind == SectionKind::Breakdown && s.start_beat >= earliest)
                .map(|s| s.start_beat)
                .reduce(f64::max)
                .map(|b| (b, StartReason::Breakdown))
        });
    let (preferred, mut reason) =
        marked.unwrap_or((out.length_beats - length - 2.0 * bar, StartReason::Late));
    let mut start = round_to(preferred, bar);
    if reason == StartReason::Late {
        start = phrase_at_or_before(out, start, earliest).unwrap_or(start);
    }
    // Too late to fit the length before the end: move earlier, down to the earliest start.
    let latest = floor_to(out.length_beats - length, bar);
    if start < earliest {
        start = out
            .phrase
            .and_then(|p| p.ceil(earliest))
            .filter(|p| *p <= latest)
            .unwrap_or(earliest);
        reason = StartReason::AfterPlayhead;
    }
    if start > latest {
        let at = latest.max(earliest);
        start = phrase_at_or_before(out, at, earliest).unwrap_or(at);
        reason = StartReason::EarlierToFit;
    }
    if start > out.length_beats {
        return Err(PlanError::NoRoom);
    }
    Ok((start, reason))
}

/// The phrase line at or before `beat`, unless it lies before `earliest`.
fn phrase_at_or_before(out: &DeckInfo, beat: f64, earliest: f64) -> Option<f64> {
    out.phrase
        .and_then(|p| p.floor(beat))
        .filter(|p| *p >= earliest)
}
