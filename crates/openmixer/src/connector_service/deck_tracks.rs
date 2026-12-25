//! The text of each deck's loaded track. The library lives on the window's control thread, so that
//! thread copies what changed here and the connector reads it from its own.

use om_connector::TrackMeta;
use om_core::sync::LockExt;
use om_library::TrackRecord;
use om_ui::library::TrackLoader;
use std::sync::{Arc, Mutex};

/// What is known about the track on a deck.
pub type TrackLookup = Arc<dyn Fn(usize) -> Option<TrackMeta> + Send + Sync>;

/// Indexed by deck.
#[derive(Debug, Default)]
pub struct DeckTracks(Mutex<Vec<Option<TrackMeta>>>);

impl DeckTracks {
    pub fn lookup(self: &Arc<Self>) -> TrackLookup {
        let tracks = Arc::clone(self);
        Arc::new(move |deck| tracks.get(deck))
    }

    pub fn get(&self, deck: usize) -> Option<TrackMeta> {
        self.0.lock_unpoisoned().get(deck).cloned().flatten()
    }

    /// Takes in what `loader` holds on each of the first `decks` decks. Cheap enough for every
    /// control tick: nothing is copied while nothing changed.
    pub fn refresh(&self, loader: &TrackLoader, decks: usize) {
        for deck in 0..decks {
            self.set(deck, loader.loaded_track(deck));
        }
    }

    pub fn set(&self, deck: usize, track: Option<&TrackRecord>) {
        let mut tracks = self.0.lock_unpoisoned();
        if tracks.len() <= deck {
            tracks.resize(deck + 1, None);
        }
        if !same(tracks[deck].as_ref(), track) {
            tracks[deck] = track.map(meta);
        }
    }
}

/// One notation, Camelot when the key is known that way.
fn key_of(track: &TrackRecord) -> &str {
    if track.camelot.is_empty() {
        &track.key
    } else {
        &track.camelot
    }
}

/// Analysis fills in BPM and key after a load, so the fields are compared, not only the id.
fn same(cached: Option<&TrackMeta>, track: Option<&TrackRecord>) -> bool {
    match (cached, track) {
        (None, None) => true,
        (Some(m), Some(t)) => {
            m.id == Some(t.id)
                && m.title == t.title
                && m.artist == t.artist
                && m.bpm == t.bpm
                && m.key == key_of(t)
        }
        _ => false,
    }
}

fn meta(track: &TrackRecord) -> TrackMeta {
    TrackMeta {
        id: Some(track.id),
        title: track.title.clone(),
        artist: track.artist.clone(),
        bpm: track.bpm,
        key: key_of(track).to_owned(),
        // Read from the engine's grid when the state is built.
        beat: None,
    }
}
