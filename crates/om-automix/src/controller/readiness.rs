//! The structured side of `last_error`: the gates of the current situation, and the checks made
//! before a queue pick is used up.

use super::*;
use crate::plan::PlanError;
use om_core::{AutomixGate, AutomixGateKind as Kind, AutomixGateLevel as Level};

impl AutomixController {
    /// Adds a gate once.
    pub(super) fn gate(
        &mut self,
        kind: Kind,
        level: Level,
        deck: Option<u8>,
        message: impl Into<String>,
    ) {
        let gate = AutomixGate {
            kind,
            level,
            deck,
            message: message.into(),
        };
        if !self.gates.contains(&gate) {
            self.gates.push(gate);
        }
    }

    /// `last_error` and the blocked gate together, for a turn that ends here.
    pub(super) fn block(&mut self, kind: Kind, deck: Option<u8>, message: impl Into<String>) {
        let message = message.into();
        self.last_error.clone_from(&message);
        self.gate(kind, Level::Blocked, deck, message);
    }

    /// The outgoing track's own prerequisites, checked before a pick is consumed: a tempo to plan
    /// against and a bar left before its end after the lead.
    pub(super) fn outgoing_ready(&mut self, info: &DeckInfo, out_beat: f64) -> bool {
        if !(info.bpm.is_finite() && info.bpm > 0.0) {
            self.block(
                Kind::Tempo,
                Some(info.deck),
                "the playing track has no usable tempo",
            );
            return false;
        }
        let bar = info.beats_per_bar();
        let earliest = (((out_beat + self.cfg.lead_beats.max(0.0)) / bar) - 1e-9).ceil() * bar;
        if earliest > info.length_beats {
            self.block(
                Kind::Room,
                Some(info.deck),
                "no room left to mix out of the playing track",
            );
            return false;
        }
        true
    }
}

/// The gate a refused plan reads as.
pub(super) fn plan_gate(error: &PlanError) -> (Kind, Option<u8>) {
    match *error {
        PlanError::NoGrid(d) => (Kind::Grid, Some(d)),
        PlanError::InvalidBpm(d) => (Kind::Tempo, Some(d)),
        PlanError::BpmRatio { .. } => (Kind::Tempo, None),
        PlanError::OutgoingTooShort { .. }
        | PlanError::IncomingTooShort { .. }
        | PlanError::NoRoom => (Kind::Room, None),
        PlanError::SameDeck => (Kind::FreeDeck, None),
    }
}
