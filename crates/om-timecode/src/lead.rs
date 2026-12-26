//! Which deck the timecode follows. The lead keeps it while it is heard, so a transition does not
//! flip the desk back and forth; it moves on when the lead stops or is faded out.

/// Channel gain (fader times crossfader) below which a deck counts as not heard.
const AUDIBLE: f32 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Candidate {
    pub loaded: bool,
    pub playing: bool,
    pub gain: f32,
}

impl Candidate {
    fn heard(self) -> bool {
        self.loaded && self.playing && self.gain >= AUDIBLE
    }
}

#[derive(Debug, Default)]
pub struct LeadSelector {
    lead: Option<usize>,
}

impl LeadSelector {
    /// `pinned` is the deck the user fixed timecode to; `None` chooses automatically.
    pub fn choose(&mut self, pinned: Option<usize>, decks: &[Candidate]) -> Option<usize> {
        self.lead = match pinned {
            Some(deck) => Some(deck).filter(|&d| decks.get(d).is_some_and(|c| c.loaded)),
            None => self.automatic(decks),
        };
        self.lead
    }

    fn automatic(&self, decks: &[Candidate]) -> Option<usize> {
        let current = self
            .lead
            .filter(|&d| decks.get(d).is_some_and(|c| c.loaded));
        if current.is_some_and(|d| decks[d].heard()) {
            return current;
        }
        // Loudest heard deck, the lowest number winning a tie.
        let mut loudest: Option<usize> = None;
        for (i, deck) in decks.iter().enumerate() {
            if deck.heard() && loudest.is_none_or(|l| deck.gain > decks[l].gain) {
                loudest = Some(i);
            }
        }
        // A paused lead holds the desk until another deck is heard.
        loudest
            .or(current)
            .or_else(|| decks.iter().position(|c| c.loaded && c.playing))
            // Nothing playing yet: locate the desk to the first loaded deck.
            .or_else(|| decks.iter().position(|c| c.loaded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deck(playing: bool, gain: f32) -> Candidate {
        Candidate {
            loaded: true,
            playing,
            gain,
        }
    }

    #[test]
    fn the_lead_hands_over_only_when_it_stops_or_fades_out() {
        let mut s = LeadSelector::default();
        assert_eq!(
            s.choose(None, &[deck(true, 0.5), deck(false, 1.0)]),
            Some(0)
        );
        // A louder second deck does not take over mid-mix.
        assert_eq!(s.choose(None, &[deck(true, 0.5), deck(true, 1.0)]), Some(0));
        assert_eq!(s.choose(None, &[deck(true, 0.0), deck(true, 1.0)]), Some(1));
        assert_eq!(
            s.choose(None, &[deck(true, 1.0), deck(false, 1.0)]),
            Some(0)
        );
    }

    #[test]
    fn a_paused_lead_holds_and_a_pin_wins() {
        let mut s = LeadSelector::default();
        assert_eq!(
            s.choose(None, &[deck(false, 1.0), deck(true, 1.0)]),
            Some(1)
        );
        assert_eq!(
            s.choose(None, &[deck(false, 1.0), deck(false, 1.0)]),
            Some(1)
        );
        assert_eq!(
            s.choose(Some(0), &[deck(false, 0.0), deck(true, 1.0)]),
            Some(0)
        );
        assert_eq!(s.choose(Some(0), &[Candidate::default()]), None);
        assert_eq!(s.choose(None, &[Candidate::default()]), None);
    }
}
