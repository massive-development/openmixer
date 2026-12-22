# Sync

Matches a follower deck to a leader. Runs on the control clock only; the audio thread sees nothing but a rate. Code: `crates/om-engine/src/sync.rs` and `sync/`.

## Modes

| `sync.mode` | Stored as | Does |
|---|---|---|
| 0 | `beat` (default) | tempo, and the beats together |
| 1 | `bar` | also the first beats of the bars |
| 2 | `phrase` | also the phrase starts; the bar while either deck has no usable phrase |
| 3 | `tempo` | tempo only, the phase is never nudged |

Units that never line up (a 3/4 bar against a 4/4 bar) fall back to the beat, phrases that never line up to the bar.

Phrases come in through `DjEngine::set_phrase(deck, Option<PhraseGrid>)`. Nothing calls it yet, so phrase mode locks to the bar today. Call it after `set_grid`: a new grid drops the phrase, which was counted on the old one.

## Half and double tempo

A follower takes half, the same or double the leader's tempo, whichever changes it least by ratio (`om_core::TempoMatch`, shared with the Automix planner). Phase is compared in follower beats: the leader's position and units are scaled by the match first.

- A playing deck keeps its multiple for as long as the leader and both grids stay the same.
- Under a new leader, a playing deck takes the multiple nearest to what is sounding.
- A stopped deck may change its mind, but only for a choice better by 0.1 octave.

## Leader

1. An explicit pick (`deck.<d>.sync.master`, `sync.leader`, Automix) leads until it is released, another is picked, or its track is replaced or unloaded. A stop or a touch does not end it: followers hold their last rate while it is stopped.
2. Otherwise the current leader stays, unless it has been stopped for a second, lost its grid, or its playhead is being moved, and another deck can take over.
3. Otherwise another deck with a grid that plays, is not being handled and has a follower (or is the only one playing). Decks with their own sync off go first, then the one that has played longest.

Nobody leads while no deck has sync on. A deck that lost the lead does not take it back by itself, so two decks cannot trade places without a new move by the user.

**Handling** is defined once, in `sync/handling.rs`: for one second after a seek, a hot cue jump, a load or unload, or a move of the deck's own tempo control. Moving the current leader's tempo does not cost it the lead: that is how a DJ changes the tempo of the set. There is no jog or scratch input yet; it belongs there when it comes.

## Keeping sync on

`sync.keep.pause`, `sync.keep.jump` and `sync.keep.load` are on by default, which is how sync behaved before they existed. Running out at the end of a track is not a pause; loop wraps, stem hand-overs and the end of slip are not jumps.

## Settings

Stored in the `sync` section of the preferences (`mode`, `keepOnPause`, `keepOnJump`, `keepOnLoad`). A file without it reads with the defaults, so the schema version did not change.
