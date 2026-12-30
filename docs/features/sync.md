# Sync

Matches a follower deck to a leader and keeps it aligned while it plays. Runs on the control clock only; the audio thread sees nothing but an effective rate. Code: `crates/om-engine/src/sync.rs` and `sync/`.

## Tempo fader and temporary correction

The user's tempo fader is `Deck::rate` (`deck.<d>.rate`). Sync never writes it. A follower gets a temporary multiplier (`Deck::set_rate_correction`) on top of the fader; the audio side plays at `Deck::effective_rate` = fader × correction. Turning a deck's sync off releases the correction, so the deck returns to the fader the user left it at. A deck that holds a leader's role with sync still on keeps its last correction (automix hands the lead over this way); a stop or a touch does not clear it either.

`DeckSnapshot` carries both `rate` (the fader) and `effective_rate` (what sounds). The snapshot packet carries both too, and BPM and remaining-time estimates follow `effective_rate`. Automix uses `effective_rate` for its planner and beat-progress/seek math while `deck.<d>.rate` readback stays the fader rate.

## Per-deck sync state

`SyncState` is derived by the control step and exposed as `DeckSnapshot::sync_state` and the read id `deck.<d>.sync.state`:

| Code | State | Meaning |
|---|---|---|
| 0 | `Off` | Sync is off on this deck. |
| 1 | `Armed` | Sync is on but there is nothing to align yet: a grid, a leader, or a playing leader is missing. A synced leader with no grid is also `Armed`. |
| 2 | `TempoMatched` | Following the leader's tempo (or leading it) without phase locked: tempo-only mode, stopped deck, handling hold, a stopped synced leader or one moving its playhead, or still converging. |
| 3 | `Locked` | Following, playing, not held, and phase error is within `LOCK_TOLERANCE` (0.02 beats). A synced leader playing with a grid is `Locked` to its own beat. |

## Phase lock

A playing follower is steered by its steerable phase error in beats:

```
nudge = clamp(PHASE_GAIN * error, -MAX_NUDGE, MAX_NUDGE)
effective_rate = base_rate * (1 + nudge)
```

`MAX_NUDGE` is 0.20 and `PHASE_GAIN` is 1.0; errors below `DEADBAND` (0.002 beats) get no nudge. This closes beat and bar errors in seconds instead of the old five-percent cap's tens of seconds to minutes. `LOCK_TOLERANCE` is 0.02 beats, well above the deadband so a converged deck settles as `Locked`.

**Tempo is the tempo at the playhead.** On a track whose grid changes tempo, both decks' tempos are read at their playheads (`BeatGrid::bpm_at`), and so is the tempo that beat-synced effects follow.

**Short loops are not chased.** While either deck plays a loop shorter than half a beat (under 0.49 beats), the follower keeps the tempo match but gets no phase nudge: there is no phase to steer by, and chasing one would hold the rate at the nudge limit.

**A leader that stops** (or is unloaded) takes the phase with it. A follower that was being nudged goes back to the plain tempo-matched rate and stays there; it is not left at the nudged rate.

**Phrase mode moves to the phrase in one step.** `PhaseLock::error` reports the distance to the phrase and `PhaseLock::steerable` reports the part inside the bar. When the distance has a whole-bar component (for example the follower is one bar or more off the phrase), the control step asks for a one-step playhead alignment to the frame of the phrase-aligned beat (`Deck::realign_at`, which is not a user jump and does not count as handling). The target must be inside the track (`0 <= frame < length_frames` when the length is known); an out-of-range target is skipped and the deck keeps bar steering, so a start case can become valid once playback reaches the target while an end case never jumps off the end. Rate steering then closes only the part inside the bar. A deck that is looping is not moved out of its loop: a whole-phrase offset is skipped and the deck keeps bar steering, so it reads `TempoMatched` for that offset, while sub-bar error can still steer and reach `Locked` inside the loop. `realign_at` refuses a target outside an active loop so a loop change racing the plan cannot exit the loop. Alignments wait while a reposition handshake is pending (`reposition_pending`) and have a short cooldown (`REALIGN_COOLDOWN`, 0.15 s), so a pending seek is not reissued every tick. `Sync::apply` claims the deck against its control revision under the control reposition lock, so a user seek or load between the snapshot/plan and the apply skips the stale sync rate/alignment rather than overwriting the user's move.

`Sync::step` returns only rates and drops one-step phrase jumps; production runs `Sync::apply`, which carries them out. Both consume the same one-shot triggers and cooldowns.

## Modes

| `sync.mode` | Stored as | Does |
|---|---|---|
| 0 | `beat` (default) | tempo, and the beats together |
| 1 | `bar` | also the first beats of the bars |
| 2 | `phrase` | tempo, the bar, and the phrase (moves to the phrase in one step) |
| 3 | `tempo` | tempo only, the phase is never nudged |

Units that never line up (a 3/4 bar against a 4/4 bar) fall back to the beat, phrases that never line up to the bar.

The track loader gives each deck its phrases with its grid (`LibraryServices::phrase_for`, from the [structure analysis](../crates.md)), through `DjEngine::set_phrase(deck, Option<PhraseGrid>)`. Call it after `set_grid`: a new grid drops the phrase, which was counted on the old one. When only the structure is analysed again, the loader sets the phrase and leaves the grid, because a new grid makes a playing deck choose its tempo multiple again.

## Jumps, loops and the handling hold

**Handling** is defined once, in `sync/handling.rs`: for one second after a seek, a hot cue jump, a load or unload, or a move of the deck's own tempo control. Phase correction is held while the follower is being handled (tempo matching still applies) or while the current leader's playhead is being moved, so sync does not chase a seek or hot cue run. When the hold ends, the quicker correction or a phrase alignment pulls the deck back into `Locked`. A follower jump with `sync.keep.jump` off turns sync off instead, and `sync.keep.load` and `sync.keep.pause` turn it off on their events. Loop wraps, stem hand-overs and slipping are not handling, so a loop wrap off the beat is corrected immediately.

Moving the current leader's tempo does not cost it the lead: that is how a DJ changes the tempo of the set. For beatmatching by hand, `deck.N.nudge.back` and `deck.N.nudge.forward` (the − and + buttons under the tempo fader, and MIDI learn targets) bend the playback rate by 4% while held; the tempo fader does not move. There is no jog wheel or scratch input yet; it belongs in `sync/handling.rs` as a playhead move when it comes.

## Auto-sync triggers

The deck's Sync switch arms sync. Two events then engage or re-align it without pressing Sync again:

- **Beat grid ready on load**: `Sync::set_grid(Some(grid))` marks the grid ready; if sync is on and a leader is playing, the deck matches tempo and aligns as soon as the grid is there. With `sync.keep.load` off, loading the track already turned sync off, so the grid does not bring it back.
- **Play pressed**: a stopped deck starting to play triggers a quick alignment (`DeckTouches::plays`), even inside the handling hold left by the load or cue. With `sync.keep.pause` off, pausing turned sync off, so play does not bring it back.

Turning sync on (`deck.<d>.sync`) also requests the same immediate alignment. A trigger is one-shot and short-lived: it is consumed when the alignment is issued or reached, is cleared when the deck becomes the leader, is disabled, or gets a new handling move (seek, hot cue, load or tempo change), and expires with the one-second handling hold. These triggers only speed up or permit alignment of a deck whose sync is on; they never turn sync on for a deck that did not ask for it, and a grid arriving on a disabled deck does not arm an alignment.

## Half and double tempo

A follower takes half, the same or double the leader's tempo, whichever changes it least by ratio (`om_core::TempoMatch`, shared with the Automix planner). Phase is compared in follower beats: the leader's position and units are scaled by the match first.

- A playing deck keeps its multiple for as long as the leader and both grids stay the same.
- Under a new leader, a playing deck takes the multiple nearest to what is sounding.
- A stopped deck may change its mind, but only for a choice better by 0.1 octave.

## Leader

1. An explicit pick (`deck.<d>.sync.master`, `sync.leader`, Automix) leads until it is released, another is picked, or its track is replaced or unloaded. A stop or a touch does not end it: followers hold their last effective rate while it is stopped.
2. Otherwise the current leader stays, unless it has been stopped for a second, lost its grid, or its playhead is being moved, and another deck can take over.
3. Otherwise another deck with a grid that plays, is not being handled and has a follower (or is the only one playing). Decks with their own sync off go first, then the one that has played longest.

Nobody leads while no deck has sync on. A deck that lost the lead does not take it back by itself, so two decks cannot trade places without a new move by the user.

## Keeping sync on

`sync.keep.pause`, `sync.keep.jump` and `sync.keep.load` are on by default, which is how sync behaved before they existed. Running out at the end of a track is not a pause; loop wraps, stem hand-overs and the end of slip are not jumps.

## Settings

Stored in the `sync` section of the preferences (`mode`, `keepOnPause`, `keepOnJump`, `keepOnLoad`). A file without it reads with the defaults, so the schema version did not change. The Tauri Settings → Sync page shows and edits the mode and the keep-sync-on flags through `om_ui::settings::sync` (`docs/features/tauri-trial.md`); a MIDI map can change them for the session without saving.

## Old beat grids

BPM analyser version 1 grids could sit half a beat late. A track with only such a grid gets a new one when it is loaded on a deck or picked by automix, or all at once with **Settings → Library → Re-analyse old beat grids** (`LibraryServices::reanalyse_old_grids`). Tracks with a stored library grid (imported) are left alone, because that grid wins over analysis.

The analysis cache holds one result per analyser, so storing a BPM result keeps the one it replaces under `bpm-previous`. Once the new grid exists, the track's hot cues, memory cues, main cue and saved loops move off the old one (`om_analysis::follow_frame` and `follow_loop`), once, and a deck holding the track reloads them:

- Positions are audio frames and the audio does not move, so a cue set by ear (more than 10 ms from any old beat) stays where it is.
- A cue on an old beat goes to the nearest new beat, the earlier one on a tie.
- A loop starting on an old beat goes the same way and keeps its length in beats when its end was on a sixteenth.

A track re-analysed by a release before this one has already lost its old grid, so its cues stay as they are.
