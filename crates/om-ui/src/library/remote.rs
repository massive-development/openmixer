//! Library browse and load requests from control surfaces. A MIDI or HID thread only records
//! them; the thread that owns the browser applies them on its next tick.

use super::hub::LibraryPanel;
use om_core::param_id::{LibraryParam, MAX_DECKS};
use om_core::{ParamId, ParamTarget};
use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};

/// The most rows one tick moves; a spinning encoder cannot queue more than the table can follow.
const MAX_STEPS: i64 = 500;

/// The `library.*` target.
#[derive(Debug, Default)]
pub struct LibraryRemote {
    /// Rows still to move; negative is up.
    steps: AtomicI64,
    /// One bit per deck waiting for a load.
    loads: AtomicU8,
}

impl LibraryRemote {
    /// Applies what arrived since the last call: the moves first, so a load takes the new row.
    /// While History is shown the table is hidden, so requests are dropped.
    pub fn apply(&self, panel: &mut LibraryPanel) {
        let steps = self
            .steps
            .swap(0, Ordering::AcqRel)
            .clamp(-MAX_STEPS, MAX_STEPS);
        let loads = self.loads.swap(0, Ordering::AcqRel);
        if panel.is_history() {
            return;
        }
        if steps != 0 && panel.move_selection(steps) {
            panel.browsed += 1;
        }
        for deck in (0..MAX_DECKS).filter(|d| loads & (1 << d) != 0) {
            if usize::from(deck) < panel.browser.num_decks() {
                panel.load_selected(usize::from(deck));
            }
        }
    }
}

impl ParamTarget for LibraryRemote {
    fn set_param(&self, id: &ParamId, value: f64) -> bool {
        let ParamId::Library(p) = id else {
            return false;
        };
        let steps = match p {
            LibraryParam::Browse if value.is_finite() => value.round() as i64,
            LibraryParam::BrowseUp if value >= 0.5 => -1,
            LibraryParam::BrowseDown if value >= 0.5 => 1,
            LibraryParam::Load(deck) if value >= 0.5 && *deck < MAX_DECKS => {
                self.loads.fetch_or(1 << deck, Ordering::AcqRel);
                0
            }
            _ => 0,
        };
        self.steps.fetch_add(steps, Ordering::AcqRel);
        true
    }
}
