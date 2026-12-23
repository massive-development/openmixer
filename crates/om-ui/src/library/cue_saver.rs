//! Keeps the cues of the track on each deck in the library: the eight hotcues and the main cue.
//! Any cue change (a pad, MIDI, the Cue button, a plugin, a test) reaches the deck as a state
//! change, so the saver compares each deck's bank and main cue with what it last wrote or applied,
//! and writes only what differs. Control thread only.

use om_core::param_id::HOTCUES_PER_DECK;
use om_core::DeckSnapshot;
use om_library::{CueDao, CuePoint, Library, LibraryError};

/// One deck's hotcue bank, as the snapshot reports it.
pub type Cues = [Option<i64>; HOTCUES_PER_DECK as usize];

/// Reserved cue table slot for a track's main cue; outside the hotcue and memory-cue ranges.
pub const MAIN_CUE_SLOT: i32 = i32::MAX;

/// One deck's cues, as the snapshot reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeckCues {
    pub hotcues: Cues,
    pub main_cue: Option<i64>,
}

impl DeckCues {
    pub fn from_snapshot(snapshot: &DeckSnapshot) -> Self {
        Self {
            hotcues: snapshot.hotcues,
            main_cue: snapshot.main_cue,
        }
    }
}

/// What a deck is bound to: the track, and the cues as last written or applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Binding {
    track_id: i64,
    last: DeckCues,
}

/// Per-deck write-back of cue edits to the loaded track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSaver {
    bound: Vec<Option<Binding>>,
    /// Edits of tracks that left their deck while the library was busy, oldest first.
    parked: Vec<(Binding, DeckCues)>,
}

impl CueSaver {
    pub fn new(num_decks: usize) -> Self {
        Self {
            bound: vec![None; num_decks],
            parked: Vec::new(),
        }
    }

    /// Binds `deck` to `track_id`. `cues` is what the deck holds now, after the saved cues were
    /// applied, so loading them writes nothing back. Out-of-range decks are ignored.
    pub fn bind(&mut self, deck: usize, track_id: i64, cues: DeckCues) {
        if let Some(slot) = self.bound.get_mut(deck) {
            *slot = Some(Binding {
                track_id,
                last: cues,
            });
        }
    }

    /// Stops writing for `deck`, for example when the deck is unloaded.
    pub fn unbind(&mut self, deck: usize) {
        if let Some(slot) = self.bound.get_mut(deck) {
            *slot = None;
        }
    }

    /// Writes every cue of `deck` that differs from the bound state, then remembers `cues` as the
    /// new baseline. A cue whose write fails keeps its old baseline, so the next call retries it.
    /// Returns how many cues were written; a deck with no bound track writes nothing.
    pub fn save_changes(
        &mut self,
        deck: usize,
        cues: DeckCues,
        library: &Library,
    ) -> Result<usize, LibraryError> {
        match self.bound.get_mut(deck).and_then(Option::as_mut) {
            Some(binding) => write_changes(binding, cues, library),
            None => Ok(0),
        }
    }

    /// Parks the cue edits of a deck whose track is leaving while the library is busy. Call
    /// [`Self::save_parked`] once the library is writable again.
    pub fn park(&mut self, deck: usize, cues: DeckCues) {
        if let Some(binding) = self.bound.get(deck).copied().flatten() {
            self.parked.push((binding, cues));
        }
    }

    /// Writes the parked edits. While the library is still busy they stay parked; edits that fail
    /// for another reason (their track is gone) are dropped and reported.
    pub fn save_parked(&mut self, library: &Library) -> Result<(), LibraryError> {
        while let Some((binding, cues)) = self.parked.first_mut() {
            let result = write_changes(binding, *cues, library);
            if matches!(result, Err(LibraryError::Busy)) {
                return Ok(());
            }
            self.parked.remove(0);
            result?;
        }
        Ok(())
    }
}

/// Writes every cue that differs from the binding's state, one row at a time, and remembers it.
fn write_changes(
    binding: &mut Binding,
    cues: DeckCues,
    library: &Library,
) -> Result<usize, LibraryError> {
    let dao = CueDao::new(library.database());
    let mut written = 0;
    for (index, now) in cues.hotcues.iter().copied().enumerate() {
        if now == binding.last.hotcues[index] {
            continue;
        }
        let slot = i32::try_from(index).unwrap_or(i32::MAX);
        write_slot(&dao, binding.track_id, slot, now)?;
        binding.last.hotcues[index] = now;
        written += 1;
    }
    if cues.main_cue != binding.last.main_cue {
        write_slot(&dao, binding.track_id, MAIN_CUE_SLOT, cues.main_cue)?;
        binding.last.main_cue = cues.main_cue;
        written += 1;
    }
    Ok(written)
}

/// Writes or clears one cue row; an existing row's colour and label survive a moved position.
fn write_slot(
    dao: &CueDao<'_>,
    track_id: i64,
    slot: i32,
    position: Option<i64>,
) -> Result<(), LibraryError> {
    match position {
        Some(position_frames) => {
            // Keep what the row already has (colour and label come from the library, not the deck),
            // and write only the position.
            let (colour_argb, label) = dao
                .cues(track_id)?
                .into_iter()
                .find(|c| c.slot == slot)
                .map(|c| (c.colour_argb, c.label))
                .unwrap_or_default();
            dao.set_cue(&CuePoint {
                track_id,
                slot,
                position_frames,
                colour_argb,
                label,
            })
        }
        None => dao.clear_cue(track_id, slot),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_library::{core_migrations, OpenMode, TrackRecord};

    fn library_with_track() -> (Library, i64) {
        let lib = Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).expect("open");
        let id = lib
            .tracks()
            .insert(&TrackRecord {
                path: "/m/a.wav".into(),
                ..TrackRecord::default()
            })
            .expect("insert");
        (lib, id)
    }

    fn bank(cues: Cues) -> DeckCues {
        DeckCues {
            hotcues: cues,
            main_cue: None,
        }
    }

    fn saved(lib: &Library, id: i64) -> Vec<(i32, i64)> {
        lib.cues()
            .cues(id)
            .expect("cues")
            .into_iter()
            .map(|c| (c.slot, c.position_frames))
            .collect()
    }

    #[test]
    fn set_writes_a_row_and_clear_deletes_it() {
        let (lib, id) = library_with_track();
        let mut saver = CueSaver::new(2);
        saver.bind(0, id, bank([None; 8]));

        let mut cues = [None; 8];
        cues[3] = Some(44_100);
        assert_eq!(saver.save_changes(0, bank(cues), &lib).unwrap(), 1);
        assert_eq!(saved(&lib, id), vec![(3, 44_100)]);

        cues[3] = None;
        assert_eq!(saver.save_changes(0, bank(cues), &lib).unwrap(), 1);
        assert!(saved(&lib, id).is_empty(), "row deleted");
    }

    #[test]
    fn main_cue_writes_to_its_reserved_slot_and_clear_deletes_it() {
        let (lib, id) = library_with_track();
        let mut saver = CueSaver::new(1);
        saver.bind(0, id, DeckCues::default());

        let cues = DeckCues {
            hotcues: [None; 8],
            main_cue: Some(9_000),
        };
        assert_eq!(saver.save_changes(0, cues, &lib).unwrap(), 1);
        assert_eq!(saved(&lib, id), vec![(MAIN_CUE_SLOT, 9_000)]);
        assert_eq!(saver.save_changes(0, cues, &lib).unwrap(), 0);

        let cleared = DeckCues::default();
        assert_eq!(saver.save_changes(0, cleared, &lib).unwrap(), 1);
        assert!(saved(&lib, id).is_empty());
    }

    #[test]
    fn unchanged_bank_writes_nothing_and_moving_a_cue_replaces_it() {
        let (lib, id) = library_with_track();
        let mut saver = CueSaver::new(1);
        saver.bind(0, id, bank([None; 8]));
        let mut cues = [None; 8];
        cues[0] = Some(10);
        saver.save_changes(0, bank(cues), &lib).unwrap();
        assert_eq!(saver.save_changes(0, bank(cues), &lib).unwrap(), 0);

        cues[0] = Some(20);
        assert_eq!(saver.save_changes(0, bank(cues), &lib).unwrap(), 1);
        assert_eq!(saved(&lib, id), vec![(0, 20)]);
    }

    #[test]
    fn existing_label_and_colour_survive_a_moved_cue() {
        let (lib, id) = library_with_track();
        lib.cues()
            .set_cue(&CuePoint {
                track_id: id,
                slot: 1,
                position_frames: 5,
                colour_argb: 0xFF00_FF00,
                label: "drop".into(),
            })
            .unwrap();
        let mut saver = CueSaver::new(1);
        let mut cues = [None; 8];
        cues[1] = Some(5);
        saver.bind(0, id, bank(cues));

        cues[1] = Some(99);
        saver.save_changes(0, bank(cues), &lib).unwrap();
        let cue = lib.cues().cues(id).unwrap().remove(0);
        assert_eq!((cue.position_frames, cue.colour_argb), (99, 0xFF00_FF00));
        assert_eq!(cue.label, "drop");
    }

    #[test]
    fn applied_cues_are_not_written_back_and_unbound_decks_write_nothing() {
        let (lib, id) = library_with_track();
        lib.cues()
            .set_cue(&CuePoint {
                track_id: id,
                slot: 4,
                position_frames: 7,
                ..CuePoint::default()
            })
            .unwrap();
        let mut saver = CueSaver::new(2);
        let mut applied = [None; 8];
        applied[4] = Some(7);
        saver.bind(0, id, bank(applied));
        assert_eq!(saver.save_changes(0, bank(applied), &lib).unwrap(), 0);
        assert_eq!(saver.save_changes(1, bank([Some(1); 8]), &lib).unwrap(), 0);

        saver.unbind(0);
        assert_eq!(saver.save_changes(0, bank([None; 8]), &lib).unwrap(), 0);
        assert_eq!(saved(&lib, id), vec![(4, 7)], "untouched");
    }
}
