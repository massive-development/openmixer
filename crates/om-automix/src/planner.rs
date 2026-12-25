//! [`TransitionPlanner`]: turns two [`DeckInfo`]s into a [`TransitionPlan`].
//!
//! What it decides, in order:
//! 1. **Feasibility.** Both tracks need a grid and a tempo. A beat-matched style needs the tempo
//!    gap within `max_bpm_ratio`; with `Auto` a wider gap becomes a `Cut`, with an explicit style it
//!    is a [`PlanError::BpmRatio`].
//! 2. **Recipe** (`recipe.rs`). `Auto` picks by `AutoPolicy`: by default keys that agree on the
//!    Camelot wheel give `BassSwap` when both decks play stems and `Crossfade` otherwise, clashing
//!    keys give `EchoOut`, and an unknown key is neutral (`Crossfade`). A recipe whose stems or
//!    echo unit are missing falls back to `Crossfade`; the plan records why.
//! 3. **Length.** 8, 16 or 32 beats. Long (32) needs a tight tempo, no key clash and an outro or
//!    intro that long; a key clash or a wide tempo gap gets the short one (8). Shrunk to fit.
//! 4. **Windows.** The outgoing entry and exit windows and the incoming cue window are built
//!    from the grid, phrases, sections, mix points and lengths (`planner/windows.rs`). The start is
//!    the mix-out point (else the last outro or breakdown, else late in the track) on a bar, or on
//!    a phrase line when only the fallback or a clamp decides it, and never earlier than the lead
//!    after the current position. The cue is the user's, else the mix-in point, else the first bar.
//!    The plan records the windows and why each point was chosen.
//!
//! The ramps and EQ/FX/stem moves per style are built in `moves.rs`.

use crate::moves::{build_moves, pick_echo_unit};
use crate::plan::{PlanError, PlanOptions, Style, TempoPlan, TransitionPlan};
use crate::recipe::{select, Situation};
use crate::types::DeckInfo;

mod windows;
use om_core::{AutomixPlanInfo, TempoMatch};

/// Anything that can plan a transition.
pub trait TransitionPlanner {
    fn plan(
        &self,
        out: &DeckInfo,
        inc: &DeckInfo,
        style: Style,
        opts: &PlanOptions<'_>,
    ) -> Result<TransitionPlan, PlanError>;
}

/// The planner the app uses. Stateless and deterministic: the same inputs give the same plan.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultPlanner;

impl TransitionPlanner for DefaultPlanner {
    fn plan(
        &self,
        out: &DeckInfo,
        inc: &DeckInfo,
        style: Style,
        opts: &PlanOptions<'_>,
    ) -> Result<TransitionPlan, PlanError> {
        if out.deck == inc.deck {
            return Err(PlanError::SameDeck);
        }
        out.grid.as_ref().ok_or(PlanError::NoGrid(out.deck))?;
        let inc_grid = inc.grid.as_ref().ok_or(PlanError::NoGrid(inc.deck))?;
        for (deck, bpm) in [(out.deck, out.bpm), (inc.deck, inc.bpm)] {
            if !(bpm.is_finite() && bpm > 0.0) {
                return Err(PlanError::InvalidBpm(deck));
            }
        }
        let out_rate = if opts.out_rate.is_finite() && opts.out_rate > 0.0 {
            opts.out_rate
        } else {
            1.0
        };
        // The gap is judged one to one, so a half or double tempo pair is still a wide gap here.
        let direct_rate = out.bpm * out_rate / inc.bpm;
        let distance = (direct_rate - 1.0).abs();
        // The rate sync will really set: the same choice, from the same function.
        let follower_rate = direct_rate * TempoMatch::natural(direct_rate).factor();
        let tempo_ok = distance <= opts.max_bpm_ratio;

        let key_ok = match (out.key(), inc.key()) {
            (Some(a), Some(b)) => Some(a.compatible(b)),
            _ => None,
        };

        let situation = Situation {
            tempo_ok,
            key_ok,
            both_stems: out.has_stems && inc.has_stems,
            echo_free: pick_echo_unit(opts, out.deck).is_some(),
        };
        let (recipe, fallback) = select(style, &opts.policy.auto, situation);
        if recipe.needs.beat_match && !tempo_ok {
            return Err(PlanError::BpmRatio {
                distance: distance * 100.0,
                limit: opts.max_bpm_ratio * 100.0,
            });
        }
        let resolved = recipe.style;

        let cut = resolved == Style::Cut;
        let frame = windows::frame(out, inc, inc_grid.as_ref(), opts, cut, key_ok, distance)?;
        let (start, length, in_cue_beat) = (frame.start, frame.length, frame.cue);

        let moves = build_moves(recipe, out, inc, start, length, in_cue_beat, opts);
        let info = AutomixPlanInfo {
            style: resolved,
            fallback,
            ..frame.info
        };
        Ok(TransitionPlan {
            style: resolved,
            out_deck: out.deck,
            in_deck: inc.deck,
            start_beat: start,
            length_beats: length,
            in_cue_beat,
            steps: moves.steps,
            stem_plan: moves.stem_plan,
            info,
            tempo_plan: TempoPlan {
                leader_deck: out.deck,
                follower_deck: inc.deck,
                follower_rate,
                bpm_distance: distance,
            },
            cleanup: moves.cleanup,
            restore_on_cancel: moves.restore,
            route_restore: moves.route_restore,
        })
    }
}

#[cfg(test)]
mod equivalence;
#[cfg(test)]
mod tests;
