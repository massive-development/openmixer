//! Which deck the audience is hearing, for the title sent to the server. A deck cued with its
//! fader down is not on air, and two equally loud decks do not take turns.

use om_core::{DeckSnapshot, EngineSnapshot, MixerSnapshot, XfaderAssign};

/// Below this a deck is not in the mix.
const AUDIBLE: f32 = 0.05;
/// How much louder another deck must be before the title moves to it.
const MARGIN: f32 = 0.1;

/// How loud `deck` is in the master, from its fader and side of the crossfader.
fn level(decks: &[DeckSnapshot], mixer: &MixerSnapshot, deck: usize) -> f32 {
    let playing = decks.get(deck).is_some_and(|d| d.playing);
    let Some(channel) = mixer.channels.get(deck).filter(|_| playing) else {
        return 0.0;
    };
    let side = match channel.assign {
        XfaderAssign::Thru => 1.0,
        XfaderAssign::Left => 1.0 - mixer.crossfader,
        XfaderAssign::Right => mixer.crossfader,
    };
    channel.fader * side
}

/// The deck on air; `current` is kept until another is clearly louder. `None` when nothing is
/// audible.
pub fn on_air(engine: &EngineSnapshot, current: Option<usize>) -> Option<usize> {
    pick(&engine.decks, &engine.mixer, current)
}

fn pick(decks: &[DeckSnapshot], mixer: &MixerSnapshot, current: Option<usize>) -> Option<usize> {
    let loudest = (0..decks.len())
        .map(|deck| (deck, level(decks, mixer, deck)))
        .filter(|&(_, level)| level > AUDIBLE)
        // The first of equals: `max_by` would take the last.
        .reduce(|best, next| if next.1 > best.1 { next } else { best })?;
    let held = current
        .map(|deck| (deck, level(decks, mixer, deck)))
        .filter(|&(_, level)| level > AUDIBLE && loudest.1 - level < MARGIN);
    Some(held.unwrap_or(loudest).0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::ChannelSnapshot;

    type Mix = (Vec<DeckSnapshot>, MixerSnapshot);

    fn mix(faders: [f32; 2], playing: [bool; 2]) -> Mix {
        let decks = playing.map(|playing| DeckSnapshot {
            playing,
            ..Default::default()
        });
        let channel = |fader| ChannelSnapshot {
            fader,
            ..Default::default()
        };
        let mixer = MixerSnapshot {
            channels: faders.map(channel).to_vec(),
            ..Default::default()
        };
        (decks.to_vec(), mixer)
    }

    fn on_air((decks, mixer): &Mix, current: Option<usize>) -> Option<usize> {
        pick(decks, mixer, current)
    }

    #[test]
    fn a_cued_or_stopped_deck_is_not_on_air() {
        assert_eq!(on_air(&mix([0.0, 1.0], [true, true]), Some(0)), Some(1));
        assert_eq!(on_air(&mix([1.0, 1.0], [false, true]), Some(0)), Some(1));
        assert_eq!(on_air(&mix([1.0, 1.0], [false, false]), Some(0)), None);
    }

    #[test]
    fn the_title_moves_only_to_a_clearly_louder_deck() {
        let equal = mix([1.0, 1.0], [true, true]);
        assert_eq!(on_air(&equal, None), Some(0));
        assert_eq!(on_air(&equal, Some(1)), Some(1));
        assert_eq!(on_air(&mix([0.95, 1.0], [true, true]), Some(0)), Some(0));
        assert_eq!(on_air(&mix([0.5, 1.0], [true, true]), Some(0)), Some(1));
    }

    #[test]
    fn the_crossfader_takes_a_side_off_air() {
        let (decks, mut mixer) = mix([1.0, 1.0], [true, true]);
        mixer.channels[0].assign = XfaderAssign::Left;
        mixer.channels[1].assign = XfaderAssign::Right;
        mixer.crossfader = 1.0;
        assert_eq!(pick(&decks, &mixer, Some(0)), Some(1));
        mixer.crossfader = 0.0;
        assert_eq!(pick(&decks, &mixer, Some(1)), Some(0));
    }
}
