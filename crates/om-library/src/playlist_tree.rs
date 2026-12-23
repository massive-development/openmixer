//! Playlist trees of formats whose playlists can hold tracks and playlists at once.

use crate::import_model::ImportedPlaylist;

/// Playlist trees are walked recursively.
pub const MAX_LEVELS: usize = 32;

/// A library folder cannot hold tracks, so a node with both becomes a folder whose first playlist
/// has the node's name and tracks.
pub fn playlist_or_folder(
    name: String,
    track_keys: Vec<String>,
    children: Vec<ImportedPlaylist>,
) -> ImportedPlaylist {
    let own = ImportedPlaylist {
        name: name.clone(),
        track_keys,
        ..ImportedPlaylist::default()
    };
    if children.is_empty() {
        return own;
    }
    let own = Some(own).filter(|p| !p.track_keys.is_empty());
    ImportedPlaylist {
        name,
        is_folder: true,
        children: own.into_iter().chain(children).collect(),
        ..ImportedPlaylist::default()
    }
}
