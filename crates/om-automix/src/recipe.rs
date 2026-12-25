//! Hand-over recipes: what each style needs, the moves it makes in order, and what it falls back
//! to. Choosing a recipe ([`select`]) is kept apart from building its moves (`moves.rs`).
//!
//! The numbers in [`Tuning`] and the choices in [`AutoPolicy`] are experiments: their defaults are
//! what the planner has always done, and changing them waits on listening tests.
//!
//! Threads: pure data; any thread.

use crate::plan::Style;
use om_core::AutomixFallbackReason as Fallback;

/// One part of a hand-over. A recipe lists them in the order they are built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveSpec {
    /// The crossfader jumps to the incoming side and the outgoing deck stops.
    CrossfaderCut,
    /// The crossfader ramps over the whole transition.
    CrossfaderRamp,
    /// The crossfader ramps over the echo window inside the transition.
    CrossfaderEchoRamp,
    /// The bass moves from one deck to the other on the channel EQs.
    EqBassSwap,
    /// The outgoing channel's echo unit is switched on.
    EchoThrow,
    /// The outgoing channel's filter sweeps over the echo window.
    FilterSweep,
    /// The bass moves from one deck to the other on the stems.
    StemBassSwap,
    /// The outgoing deck drops to its drums for the second half.
    DrumsBridge,
}

/// What a recipe needs from the pair and the mixer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Needs {
    /// Tempos close enough to beat-match.
    pub beat_match: bool,
    /// Stems on both decks.
    pub stems: bool,
    /// A free echo unit on the outgoing channel.
    pub echo_unit: bool,
}

/// A named hand-over. Its identity and name are its style's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipe {
    pub style: Style,
    pub needs: Needs,
    pub moves: &'static [MoveSpec],
    /// Used when stems or the echo unit are missing.
    pub fallback: Option<Style>,
}

const BEAT_MATCH: Needs = Needs {
    beat_match: true,
    stems: false,
    echo_unit: false,
};
const WITH_STEMS: Needs = Needs {
    stems: true,
    ..BEAT_MATCH
};

const CROSSFADE: Recipe = Recipe {
    style: Style::Crossfade,
    needs: BEAT_MATCH,
    moves: &[MoveSpec::CrossfaderRamp, MoveSpec::EqBassSwap],
    fallback: None,
};

/// The built-in recipes, one per style that is not `Auto`.
pub const RECIPES: [Recipe; 5] = [
    CROSSFADE,
    Recipe {
        style: Style::BassSwap,
        needs: WITH_STEMS,
        moves: &[MoveSpec::CrossfaderRamp, MoveSpec::StemBassSwap],
        fallback: Some(Style::Crossfade),
    },
    Recipe {
        style: Style::EchoOut,
        needs: Needs {
            echo_unit: true,
            ..BEAT_MATCH
        },
        moves: &[
            MoveSpec::EchoThrow,
            MoveSpec::CrossfaderEchoRamp,
            MoveSpec::FilterSweep,
        ],
        fallback: Some(Style::Crossfade),
    },
    Recipe {
        style: Style::Cut,
        needs: Needs {
            beat_match: false,
            stems: false,
            echo_unit: false,
        },
        moves: &[MoveSpec::CrossfaderCut],
        fallback: None,
    },
    Recipe {
        style: Style::StemBridge,
        needs: WITH_STEMS,
        moves: &[
            MoveSpec::CrossfaderRamp,
            MoveSpec::StemBassSwap,
            MoveSpec::DrumsBridge,
        ],
        fallback: Some(Style::Crossfade),
    },
];

/// The recipe of `style`; `Auto` (which [`select`] never returns) reads as the crossfade.
pub fn recipe(style: Style) -> &'static Recipe {
    RECIPES
        .iter()
        .find(|r| r.style == style)
        .unwrap_or(&RECIPES[0])
}

/// What `Auto` picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoPolicy {
    /// The tempos are too far apart to beat-match.
    pub tempo_gap: Style,
    pub key_clash: Style,
    /// The keys agree and both decks have stems.
    pub compatible_with_stems: Style,
    pub otherwise: Style,
}

impl Default for AutoPolicy {
    fn default() -> Self {
        Self {
            tempo_gap: Style::Cut,
            key_clash: Style::EchoOut,
            compatible_with_stems: Style::BassSwap,
            otherwise: Style::Crossfade,
        }
    }
}

/// Numbers of the moves and of the length pick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tuning {
    /// Beats the EQ bass swap takes on the outgoing deck.
    pub eq_swap_beats: f64,
    /// Beats the stem bass swap takes.
    pub stem_swap_beats: f64,
    /// Send level of the echo.
    pub echo_mix: f64,
    /// Where the echo window starts and how long it is, as parts of the transition.
    pub echo_ramp_start: f64,
    pub echo_ramp_length: f64,
    /// Where the filter sweep ends.
    pub echo_filter_to: f64,
    /// A tempo gap (fraction) above this takes the short length.
    pub short_above_gap: f64,
    /// A tempo gap up to this may take the long length, with an outro or intro that long.
    pub long_up_to_gap: f64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            eq_swap_beats: 1.0,
            stem_swap_beats: 2.0,
            echo_mix: 0.5,
            echo_ramp_start: 0.25,
            echo_ramp_length: 0.5,
            echo_filter_to: 0.6,
            short_above_gap: 0.04,
            long_up_to_gap: 0.03,
        }
    }
}

/// The configurable part of planning.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Policy {
    pub auto: AutoPolicy,
    pub tuning: Tuning,
}

/// What [`select`] looks at.
#[derive(Debug, Clone, Copy)]
pub struct Situation {
    pub tempo_ok: bool,
    /// `None` when either key is unknown.
    pub key_ok: Option<bool>,
    pub both_stems: bool,
    pub echo_free: bool,
}

/// The recipe for a request, and why it is not the one first chosen. A beat-matched recipe on a
/// tempo gap is still returned: the planner refuses it, so an explicit style is never swapped.
pub fn select(
    requested: Style,
    policy: &AutoPolicy,
    at: Situation,
) -> (&'static Recipe, Option<Fallback>) {
    let mut reason = None;
    let wanted = match requested {
        Style::Auto if !at.tempo_ok => {
            reason = Some(Fallback::TempoGap);
            policy.tempo_gap
        }
        Style::Auto => match at.key_ok {
            Some(false) => policy.key_clash,
            Some(true) if at.both_stems => policy.compatible_with_stems,
            _ => policy.otherwise,
        },
        other => other,
    };
    let mut chosen = recipe(wanted);
    // A recipe whose tempo need fails is left for the planner to refuse.
    if chosen.needs.beat_match && !at.tempo_ok {
        return (chosen, reason);
    }
    // Fallbacks need less each step; the bound guards against a loop in the table.
    for _ in 0..RECIPES.len() {
        let missing = if chosen.needs.stems && !at.both_stems {
            Fallback::NoStems
        } else if chosen.needs.echo_unit && !at.echo_free {
            Fallback::NoEchoUnit
        } else {
            break;
        };
        let Some(next) = chosen.fallback else { break };
        chosen = recipe(next);
        reason = Some(missing);
    }
    (chosen, reason)
}

#[cfg(test)]
mod tests;
