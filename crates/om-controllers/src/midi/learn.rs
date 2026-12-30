//! MIDI learn: arm a target id, the next CC, note or pitch bend becomes a [`Mapping`] for it.
//! The mapper owns one and installs the result.

use crate::mapping::{LearnRequest, LearnSlot, LearnType};
use crate::midi::event::{MidiEvent, MidiKind};
use crate::midi::map::{MapMode, Mapping};

#[derive(Debug, Default)]
pub struct MidiLearn {
    slot: LearnSlot,
}

impl MidiLearn {
    pub fn new() -> Self {
        Self::default()
    }

    /// Arms with `request`. An empty target disarms.
    pub fn arm(&self, request: LearnRequest) {
        self.slot.arm(request);
    }

    pub fn cancel(&self) {
        self.slot.cancel();
    }

    pub fn is_armed(&self) -> bool {
        self.slot.is_armed()
    }

    pub fn request(&self) -> LearnRequest {
        self.slot.request()
    }

    /// MIDI thread: returns the new mapping and disarms, or nothing (not armed, or an event that
    /// cannot bind, such as a note-off). The event is consumed whenever a mapping is returned.
    /// `commit` runs before learn reads as disarmed.
    pub fn capture(
        &self,
        e: &MidiEvent,
        shift: bool,
        commit: impl FnOnce(&Mapping),
    ) -> Option<Mapping> {
        if e.kind == MidiKind::Note && !e.note_on {
            return None;
        }
        self.slot.take(|request| {
            let mut m = Mapping {
                kind: e.kind,
                channel: if request.any_channel { 0 } else { e.channel },
                number: e.number,
                target: request.target.clone(),
                mode: mode_for(request.learn_type, e.kind),
                min: request.min,
                max: request.max,
                initial: request.initial,
                invert: request.invert,
                center: request.center,
                step: request.step_or_default(),
                shift,
                ..Mapping::default()
            };
            m.pickup = request.pickup
                && matches!(m.mode, MapMode::Absolute | MapMode::Absolute14);
            // An unresolvable pair stays armed: the user can wiggle another control.
            (m.mode != MapMode::Absolute14 || resolve14(&mut m)).then(|| {
                commit(&m);
                m
            })
        })
    }
}

fn mode_for(t: LearnType, kind: MidiKind) -> MapMode {
    match t {
        LearnType::Relative => MapMode::Relative,
        LearnType::RelativeTwosComplement => MapMode::RelativeTwosComplement,
        LearnType::Button => MapMode::Button,
        LearnType::Toggle => MapMode::Toggle,
        LearnType::Absolute14 => MapMode::Absolute14,
        LearnType::Absolute => MapMode::Absolute,
        LearnType::Auto => {
            if kind == MidiKind::Note {
                MapMode::Button
            } else {
                MapMode::Absolute
            }
        }
    }
}

/// Absolute14 binds the MSB (0-31) with its LSB 32 higher; a control that sent the LSB first is
/// accepted too.
fn resolve14(m: &mut Mapping) -> bool {
    if m.kind != MidiKind::Cc {
        return false;
    }
    if (32..64).contains(&m.number) {
        m.number -= 32;
    }
    if m.number >= 32 {
        return false;
    }
    m.lsb_number = m.number + 32;
    true
}
