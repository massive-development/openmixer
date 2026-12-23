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
/// Enough for a large library with every track in many playlists, and bounded in memory.
const MAX_ENTRIES: usize = 2_000_000;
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
    let (titles, known) = read_titles(database, report)?;
    let mut rows = Rows {
        titles,
        entries: read_entries(database, tracks, &known, report)?,
    };
    let mut too_deep = 0;
    let playlists = children_of(ROOT, 0, &mut rows, report, &mut too_deep);
    if too_deep > 0 {
        report.errors += too_deep;
        report.note(format!(
            "{too_deep} playlists are nested deeper than {MAX_LEVELS} levels and were skipped"
        ));
    }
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
) -> Result<(ByOwner<String>, HashSet<i64>), ImportError> {
    let mut titles: ByOwner<String> = BTreeMap::new();
    let mut ids = HashSet::new();
    let end = database.read(&PLAYLIST, PLAYLIST.required, MAX_PLAYLISTS, |row| {
        let title = text(row, 1).ok().flatten().filter(|t| !t.trim().is_empty());
        let (Some(id), Some(value), Some(parent)) = (integer(row, 0), title, integer(row, 2))
        else {
            report.errors += 1;
            report.note("skipped a playlist without a usable name or parent");
            return;
        };
        let next = integer(row, 3).unwrap_or(0);
        ids.insert(id);
        titles
            .entry(parent)
            .or_default()
            .push(Link { id, next, value });
    })?;
    end.note(PLAYLIST.name, report);
    Ok((titles, ids))
}

fn read_entries(
    database: &EngineDatabase,
    tracks: &TrackIndex,
    known_lists: &HashSet<i64>,
    report: &mut ImportReport,
) -> Result<ByOwner<Option<i64>>, ImportError> {
    let mut entries: ByOwner<Option<i64>> = BTreeMap::new();
    let wanted = ["id", "listId", "trackId", "nextEntityId", "databaseUuid"];
    let end = database.read(&ENTRY, &wanted, MAX_ENTRIES, |row| {
        let (Some(id), Some(list)) = (integer(row, 0), integer(row, 1)) else {
            report.entries_skipped += 1;
            return;
        };
        // Entries in other programs' lists (or in a damaged one) cannot be placed. Dropping them
        // here keeps memory bounded by the playlist count rather than by the row count.
        if !known_lists.contains(&list) {
            report.entries_skipped += 1;
            return;
        }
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
    too_deep: &mut usize,
) -> Vec<ImportedPlaylist> {
    if level == MAX_LEVELS {
        skip_below(parent, rows, report, too_deep);
        return Vec::new();
    }
    let siblings = rows.titles.remove(&parent).unwrap_or_default();
    let ordered = in_order(siblings, "the playlist list", report);
    let mut out = Vec::with_capacity(ordered.len());
    for (id, title) in ordered {
        let track_keys = entries_of(id, &title, rows, report);
        let children = children_of(id, level + 1, rows, report, too_deep);
        out.push(playlist_or_folder(title, track_keys, children));
    }
    out
}

/// Takes the playlists below `parent` and their entries out of the tree, counting them.
fn skip_below(parent: i64, rows: &mut Rows, report: &mut ImportReport, too_deep: &mut usize) {
    let mut stack: Vec<i64> = children_ids(rows.titles.remove(&parent));
    while let Some(id) = stack.pop() {
        *too_deep += 1;
        stack.extend(children_ids(rows.titles.remove(&id)));
        report.entries_skipped += rows.entries.remove(&id).map_or(0, |e| e.len());
    }
}

fn children_ids(links: Option<Vec<Link<String>>>) -> Vec<i64> {
    links
        .unwrap_or_default()
        .into_iter()
        .map(|l| l.id)
        .collect()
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
    let mut damaged = false;
    for &start in &starts {
        let mut at = Some(start);
        while let Some(link) = at.and_then(|i| left[i].take()) {
            // 0 ends a list; it is never a row id.
            let next = (link.next != 0)
                .then(|| places.get(&link.next).copied())
                .flatten();
            // A link that names no row, or a row already passed, ends a damaged chain.
            if link.next != 0 && (next.is_none() || next.is_some_and(|i| left[i].is_none())) {
                damaged = true;
            }
            at = next;
            out.push((link.id, link.value));
        }
    }
    let is_whole = out.len() == total && starts.len() <= 1 && !damaged;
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
        // Every row is reached from the start, but the chain loops back: not a whole order.
        assert_eq!(order(&[(1, 2), (2, 3), (3, 2)]), (vec![1, 2, 3], false));
        // The last link names no row.
        assert_eq!(order(&[(1, 2), (2, 99)]), (vec![1, 2], false));
    }
}
