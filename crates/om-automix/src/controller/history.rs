//! What each deck did since its track was loaded, so a deck the DJ mixed out of by hand is told
//! apart from one cued for the next mix. Fed on every step, also while automix is off.

use om_core::DeckSnapshot;

/// Every deck's past; see [`History::played_out`].
#[derive(Debug, Default)]
pub(super) struct History(Vec<Past>);

#[derive(Debug, Clone, Default)]
struct Past {
    len: i64,
    /// When the track first played. `None` again once the user puts the stopped deck elsewhere.
    started: Option<f64>,
    /// When it stopped, while it is stopped.
    stopped: Option<f64>,
    /// The press that stopped it also moved the playhead, as CUE does.
    rewound: bool,
    /// Where the playhead was, last seen moving or settling.
    at: i64,
}

impl History {
    /// Takes one look at the decks at `now`. A press that stops a deck may move its playhead for
    /// `settle` seconds more: seeks are acknowledged late.
    pub(super) fn observe(&mut self, now: f64, decks: &[DeckSnapshot], settle: f64) {
        self.0.resize_with(decks.len(), Past::default);
        for (past, deck) in self.0.iter_mut().zip(decks) {
            past.observe(now, deck, settle);
        }
    }

    /// Whether `deck` holds a track that played before `current` took over from it, and that nobody
    /// cued again. A deck sent back to its cue before `current` started was prepared, not played.
    pub(super) fn played_out(&self, deck: u8, current: u8) -> bool {
        let past = |d: u8| self.0.get(usize::from(d));
        let (Some(deck), Some(current)) = (past(deck), past(current).and_then(|p| p.started))
        else {
            return false;
        };
        let prepared = deck.rewound && deck.stopped.is_some_and(|at| at < current);
        deck.started.is_some_and(|at| at < current) && !prepared
    }
}

impl Past {
    fn observe(&mut self, now: f64, deck: &DeckSnapshot, settle: f64) {
        if !deck.loaded || deck.length_frames != self.len {
            *self = Self {
                len: deck.length_frames,
                ..Self::default()
            };
        }
        if !deck.loaded {
            return;
        }
        if deck.playing {
            self.started.get_or_insert(now);
            self.stopped = None;
            self.rewound = false;
            self.at = deck.position_frames;
            return;
        }
        let (Some(_), stopped) = (self.started, *self.stopped.get_or_insert(now)) else {
            return;
        };
        // A quarter of a second: a nudge of the platter is no new cue.
        let jumped = (deck.position_frames - self.at).abs()
            > (deck.file_sample_rate.max(8000.0) * 0.25) as i64;
        if now - stopped <= settle {
            self.rewound |= jumped;
            self.at = deck.position_frames;
        } else if jumped {
            self.started = None;
        }
    }
}
