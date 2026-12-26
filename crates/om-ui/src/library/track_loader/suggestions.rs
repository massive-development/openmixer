//! The loaded deck's suggested cues (#316): listing them, and the DJ's two answers. Accepting
//! takes the first empty pad; nothing the track already has is moved or replaced.

use om_core::param_id::HOTCUES_PER_DECK;
use om_engine::DjEngine;
use om_library::{CuePoint, Library, LibraryError};

use super::TrackLoader;
use crate::library::cue_suggestions::{suggest_vocal_cues, SuggestionInput, SUGGESTED_CUE_LABEL};

/// Why a suggestion could not be accepted or dismissed.
#[derive(Debug, thiserror::Error)]
pub enum SuggestionError {
    /// The deck changed or the spot got a cue since the suggestion was shown.
    #[error("that suggestion is no longer there")]
    Gone,
    #[error("no empty hot cue pad")]
    NoEmptyPad,
    #[error(transparent)]
    Library(#[from] LibraryError),
}

impl TrackLoader {
    /// Cue positions (source frames) suggested for the track in `deck`; empty without one.
    pub fn cue_suggestions(&self, engine: &DjEngine, library: &Library, deck: usize) -> Vec<i64> {
        self.try_cue_suggestions(engine, library, deck)
            .unwrap_or_else(|error| {
                eprintln!("library: could not read the cues for suggestions: {error}");
                Vec::new()
            })
    }

    fn try_cue_suggestions(
        &self,
        engine: &DjEngine,
        library: &Library,
        deck: usize,
    ) -> Result<Vec<i64>, LibraryError> {
        let (Some(track), Some(vocal), Some(snapshot)) = (
            self.loaded_track(deck),
            self.vocal_activity(deck),
            engine.deck_snapshot(deck),
        ) else {
            return Ok(Vec::new());
        };
        // The live pads first: an edit may not have reached the database yet.
        let mut taken: Vec<i64> = snapshot.hotcues.iter().copied().flatten().collect();
        taken.extend(snapshot.main_cue);
        let dao = library.cues();
        taken.extend(dao.cues(track.id)?.iter().map(|c| c.position_frames));
        taken.extend(dao.dismissed_suggestions(track.id)?);
        let grid = engine.deck_control(deck).grid();
        Ok(suggest_vocal_cues(&SuggestionInput {
            vocal,
            sample_rate: snapshot.file_sample_rate,
            num_frames: snapshot.length_frames,
            grid: grid.as_deref(),
            taken: &taken,
        }))
    }

    /// Saves the suggestion at `frame` of track `track_id` on the first empty pad; the pad index.
    pub fn accept_cue_suggestion(
        &mut self,
        engine: &DjEngine,
        library: &Library,
        deck: usize,
        track_id: i64,
        frame: i64,
    ) -> Result<usize, SuggestionError> {
        self.check_suggested(engine, library, deck, track_id, frame)?;
        // Pad edits not yet written decide which slots are really empty.
        self.save_cue_edits(engine, library, deck);
        let slot = empty_pad(engine, library, deck, track_id)?;
        // The row goes first so the saver keeps its label when it sees the new pad.
        library.cues().set_cue(&CuePoint {
            track_id,
            slot: i32::try_from(slot).map_err(|_| SuggestionError::NoEmptyPad)?,
            position_frames: frame,
            colour_argb: 0,
            label: SUGGESTED_CUE_LABEL.into(),
        })?;
        engine.deck(deck).set_hotcue(slot, frame);
        Ok(slot)
    }

    /// Hides the suggestion at `frame` of track `track_id` for good.
    pub fn dismiss_cue_suggestion(
        &mut self,
        engine: &DjEngine,
        library: &Library,
        deck: usize,
        track_id: i64,
        frame: i64,
    ) -> Result<(), SuggestionError> {
        self.check_suggested(engine, library, deck, track_id, frame)?;
        library.cues().dismiss_suggestion(track_id, frame)?;
        Ok(())
    }

    fn check_suggested(
        &self,
        engine: &DjEngine,
        library: &Library,
        deck: usize,
        track_id: i64,
        frame: i64,
    ) -> Result<(), SuggestionError> {
        let same_track = self.loaded_track(deck).is_some_and(|t| t.id == track_id);
        let listed = same_track
            && self
                .try_cue_suggestions(engine, library, deck)?
                .contains(&frame);
        if listed {
            Ok(())
        } else {
            Err(SuggestionError::Gone)
        }
    }
}

/// The first pad with neither a live cue nor a saved row.
fn empty_pad(
    engine: &DjEngine,
    library: &Library,
    deck: usize,
    track_id: i64,
) -> Result<usize, SuggestionError> {
    let saved = library.cues().cues(track_id)?;
    (0..usize::from(HOTCUES_PER_DECK))
        .find(|&slot| {
            engine.deck(deck).hotcue(slot).is_none()
                && !saved.iter().any(|c| usize::try_from(c.slot) == Ok(slot))
        })
        .ok_or(SuggestionError::NoEmptyPad)
}
