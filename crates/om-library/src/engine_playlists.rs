//! The `Playlist` tree and its `PlaylistEntity` rows. Both keep their order as a linked list:
//! every row names the next one, and the last names 0.

use crate::engine_database::{integer, text, EngineDatabase, Table};
use crate::engine_tracks::{track_key, TrackIndex};
use crate::error::ImportError;
use crate::import_model::{ImportReport, ImportedPlaylist};
use crate::playlist_tree::{playlist_or_folder, MAX_LEVELS};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Siblings are compared by name when they are written.
const MAX_PLAYLISTS: usize = 20_000;
const MAX_ENTRIES: usize = 5_000_000;
const ROOT: i64 = 0;

const PLAYLIST: Table = Table {
    name: "Playlist",
    required: &["id", "title", "parentListId", "nextListId"],
};
const ENTRY: Table = Table {
    name: "PlaylistEntity",
    required: &["id", "listId", "trackId", "nextEntityId"],
};

struct Link<T> {
    id: i64,
    next: i64,
    value: T,
}

/// Rows by the id of the playlist that owns them.
type ByOwner<T> = BTreeMap<i64, Vec<Link<T>>>;

/// Rows not yet placed in the tree.
struct Rows {
    titles: ByOwner<String>,
    /// `None` = a track this database does not have; kept so that the chain stays whole.
    entries: ByOwner<Option<i64>>,
}

pub fn read_playlists(
    database: &EngineDatabase,
    tracks: &TrackIndex,
    report: &mut ImportReport,
) -> Result<Vec<ImportedPlaylist>, ImportError> {
    let mut rows = Rows {
        titles: read_titles(database, report)?,
        entries: read_entries(database, tracks, report)?,
    };
    let playlists = children_of(ROOT, 0, &mut rows, report);
    let lost: usize = rows.titles.values().map(Vec::len).sum();
    if lost > 0 {
        report.errors += lost;
        report.note(format!("{lost} playlists have no usable parent"));
    }
    report.entries_skipped += rows.entries.values().map(Vec::len).sum::<usize>();
    Ok(playlists)
}

fn read_titles(
    database: &EngineDatabase,
    report: &mut ImportReport,
) -> Result<ByOwner<String>, ImportError> {
    let mut titles: ByOwner<String> = BTreeMap::new();
    let end = database.read(&PLAYLIST, PLAYLIST.required, MAX_PLAYLISTS, |row| {
        let title = text(row, 1).ok().flatten().filter(|t| !t.trim().is_empty());
        let (Some(id), Some(value), Some(parent)) = (integer(row, 0), title, integer(row, 2))
        else {
            report.errors += 1;
            report.note("skipped a playlist without a usable name or parent");
            return;
        };
        let next = integer(row, 3).unwrap_or(0);
        titles
            .entry(parent)
            .or_default()
            .push(Link { id, next, value });
    })?;
    end.note(PLAYLIST.name, report);
    Ok(titles)
}

fn read_entries(
    database: &EngineDatabase,
    tracks: &TrackIndex,
    report: &mut ImportReport,
) -> Result<ByOwner<Option<i64>>, ImportError> {
    let mut entries: ByOwner<Option<i64>> = BTreeMap::new();
    let wanted = ["id", "listId", "trackId", "nextEntityId", "databaseUuid"];
    let end = database.read(&ENTRY, &wanted, MAX_ENTRIES, |row| {
        let (Some(id), Some(list)) = (integer(row, 0), integer(row, 1)) else {
            report.entries_skipped += 1;
            return;
        };
        let uuid = text(row, 4).map(Option::unwrap_or_default);
        let track = uuid.ok().zip(integer(row, 2));
        entries.entry(list).or_default().push(Link {
            id,
            next: integer(row, 3).unwrap_or(0),
            value: track.and_then(|(uuid, id)| tracks.find(&uuid, id)),
        });
    })?;
    end.note(ENTRY.name, report);
    Ok(entries)
}

/// Every row is taken out once, so a loop of parents ends. Rows below the level limit stay.
fn children_of(
    parent: i64,
    level: usize,
    rows: &mut Rows,
    report: &mut ImportReport,
) -> Vec<ImportedPlaylist> {
    if level == MAX_LEVELS {
        return Vec::new();
    }
    let siblings = rows.titles.remove(&parent).unwrap_or_default();
    let ordered = in_order(siblings, "the playlist list", report);
    let mut out = Vec::with_capacity(ordered.len());
    for (id, title) in ordered {
        let track_keys = entries_of(id, &title, rows, report);
        let children = children_of(id, level + 1, rows, report);
        out.push(playlist_or_folder(title, track_keys, children));
    }
    out
}

fn entries_of(id: i64, title: &str, rows: &mut Rows, report: &mut ImportReport) -> Vec<String> {
    let entries = rows.entries.remove(&id).unwrap_or_default();
    let total = entries.len();
    let ordered = in_order(entries, title, report);
    let keys: Vec<String> = ordered
        .into_iter()
        .filter_map(|(_, t)| t.map(track_key))
        .collect();
    report.entries_skipped += total - keys.len();
    keys
}

fn in_order<T>(links: Vec<Link<T>>, what: &str, report: &mut ImportReport) -> Vec<(i64, T)> {
    let (ordered, is_whole) = follow_links(links);
    if !is_whole {
        report.errors += 1;
        report.note(format!("the order of {what} is damaged"));
    }
    ordered
}

/// The ids and values in linked order, and whether that was one whole chain. Rows of broken chains
/// are kept: first the chains with a start, in row order, then whatever is left.
fn follow_links<T>(links: Vec<Link<T>>) -> (Vec<(i64, T)>, bool) {
    let places: HashMap<i64, usize> = links.iter().enumerate().map(|(i, l)| (l.id, i)).collect();
    let followers: HashSet<i64> = links.iter().map(|l| l.next).collect();
    let starts: Vec<usize> = (0..links.len())
        .filter(|&i| !followers.contains(&links[i].id))
        .collect();
    let total = links.len();
    let mut left: Vec<Option<Link<T>>> = links.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(total);
    for &start in &starts {
        let mut at = Some(start);
        while let Some(link) = at.and_then(|i| left[i].take()) {
            at = places.get(&link.next).copied();
            out.push((link.id, link.value));
        }
    }
    let is_whole = out.len() == total && starts.len() <= 1;
    out.extend(left.into_iter().flatten().map(|l| (l.id, l.value)));
    (out, is_whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(links: &[(i64, i64)]) -> (Vec<i64>, bool) {
        let links = links.iter().map(|&(id, next)| Link {
            id,
            next,
            value: (),
        });
        let (ordered, is_whole) = follow_links(links.collect());
        (ordered.into_iter().map(|(id, ())| id).collect(), is_whole)
    }

    #[test]
    fn a_whole_chain_gives_the_order() {
        assert_eq!(order(&[(1, 0), (2, 3), (3, 1)]), (vec![2, 3, 1], true));
        assert_eq!(order(&[]), (vec![], true));
    }

    #[test]
    fn broken_chains_lose_nothing() {
        // Two starts, a loop, a row that names itself, and a repeated id.
        assert_eq!(order(&[(1, 0), (2, 0)]), (vec![1, 2], false));
        assert_eq!(order(&[(1, 2), (2, 1), (3, 0)]), (vec![3, 1, 2], false));
        assert_eq!(order(&[(1, 1)]), (vec![1], false));
        assert_eq!(order(&[(1, 0), (1, 0)]).0.len(), 2);
    }
}
