//! Which source frame a deck is sounding, kept by the audio thread for the FX racks. The deck renders
//! first and the racks read later in the same callback on the same thread, so plain relaxed atomics
//! cannot be read torn. Other threads want [`Deck::position_frames`](super::Deck::position_frames).

use om_core::atomic::AtomicF64;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// What a deck played in its last block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Heard {
    /// Source frame, with its fraction, of the block's last output frame.
    pub frame: f64,
    /// Source frames per output frame.
    pub step: f64,
}

#[derive(Debug, Default)]
pub(crate) struct DeckClock {
    running: AtomicBool,
    frame: AtomicF64,
    step: AtomicF64,
}

impl DeckClock {
    /// Audio thread, once per rendered block. `None` when the deck did not play the whole block.
    pub fn publish(&self, heard: Option<Heard>) {
        if let Some(heard) = heard {
            self.frame.store(heard.frame);
            self.step.store(heard.step);
        }
        self.running.store(heard.is_some(), Relaxed);
    }

    /// Audio thread, after the deck has rendered the block.
    pub fn heard(&self) -> Option<Heard> {
        self.running.load(Relaxed).then(|| Heard {
            frame: self.frame.load(),
            step: self.step.load(),
        })
    }
}
