//! Serato crates: one `.crate` file per crate in `Subcrates`, its tracks in `ptrk` records. The
//! file name holds the nesting (`Parent%%Child.crate`) and `neworder.pref` the display order.

use crate::import_model::{ImportReport, ImportedPlaylist};
use crate::serato_database::note_truncated;
use crate::serato_drive::relative_path;
use crate::serato_folder::{files_in, read_capped};
use crate::serato_records::{decode_utf16, records, utf16_text, Record, Truncated};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const LEVEL_SEPARATOR: &str = "%%";
/// Playlist trees are walked recursively.
const MAX_LEVELS: usize = 32;

/// A crate can hold tracks and crates at once; a library playlist cannot.
#[derive(Default)]
struct CrateNode {
    name: String,
    /// `None` for a parent that has no file of its own.
    tracks: Option<Vec<String>>,
    children: Vec<CrateNode>,
}

/// All crates as playlists and folders, in Serato's order. Track keys are drive-relative paths.
pub fn read_crates(folder: &Path, report: &mut ImportReport) -> Vec<ImportedPlaylist> {
    let mut top = CrateNode::default();
    for (name, file) in ordered_crates(folder) {
        let levels: Vec<&str> = name.split(LEVEL_SEPARATOR).collect();
        if levels.len() > MAX_LEVELS || levels.iter().any(|l| l.trim().is_empty()) {
            reject_crate(report, &name, "unusable name");
            continue;
        }
        match read_capped(&file) {
            Ok(data) => {
                descend(&mut top, &levels).tracks = Some(crate_tracks(&data, &name, report))
            }
            Err(e) => reject_crate(report, &name, &e.to_string()),
        }
    }
    note_smart_crates(folder, report);
    top.children.into_iter().map(playlist_from).collect()
}

fn reject_crate(report: &mut ImportReport, name: &str, why: &str) {
    report.errors += 1;
    report.note(format!("skipped crate {name}: {why}"));
}

/// No usable description of their rules was found, and a guess could give wrong playlists.
fn note_smart_crates(folder: &Path, report: &mut ImportReport) {
    let count = files_in(folder, "SmartCrates", "scrate").len();
    if count > 0 {
        report.note(format!("{count} smart crates were not imported"));
    }
}

/// Crate names and files: the listed ones first in that order, the rest by name.
fn ordered_crates(folder: &Path) -> Vec<(String, PathBuf)> {
    let order = listed_order(folder);
    let place = |name: &str| order.get(name).copied().unwrap_or(usize::MAX);
    let mut crates: Vec<(String, PathBuf)> = files_in(folder, "Subcrates", "crate")
        .into_iter()
        .filter_map(|file| Some((file.file_stem()?.to_string_lossy().into_owned(), file)))
        .collect();
    // Stable, so unlisted crates keep their name order.
    crates.sort_by_key(|(name, _)| place(name));
    crates
}

/// Empty when `neworder.pref` is missing: Serato rebuilds it, so it is not a problem.
fn listed_order(folder: &Path) -> BTreeMap<String, usize> {
    let data = read_capped(&folder.join("neworder.pref")).unwrap_or_default();
    let text = decode_utf16(&data);
    let names = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("[crate]"));
    names.enumerate().map(|(i, n)| (n.to_owned(), i)).collect()
}

/// The node for `levels`, with any missing parents created.
fn descend<'a>(top: &'a mut CrateNode, levels: &[&str]) -> &'a mut CrateNode {
    levels.iter().fold(top, |node, level| {
        let found = node.children.iter().position(|c| c.name == *level);
        let at = found.unwrap_or_else(|| {
            node.children.push(CrateNode {
                name: (*level).to_owned(),
                ..CrateNode::default()
            });
            node.children.len() - 1
        });
        &mut node.children[at]
    })
}

fn crate_tracks(data: &[u8], name: &str, report: &mut ImportReport) -> Vec<String> {
    let mut keys = Vec::new();
    for record in records(data) {
        match record {
            Ok(r) if r.tag == *b"otrk" => match track_key(&r) {
                Some(key) => keys.push(key),
                None => report.entries_skipped += 1,
            },
            Ok(_) => {}
            Err(Truncated) => note_truncated(report, &format!("crate {name}")),
        }
    }
    keys
}

fn track_key(track: &Record<'_>) -> Option<String> {
    let mut fields = records(track.data).map_while(Result::ok);
    let path = fields.find(|f| f.tag == *b"ptrk")?;
    relative_path(&utf16_text(path.data)?)
}

/// A crate with both tracks and children becomes a folder whose first playlist has its name.
fn playlist_from(node: CrateNode) -> ImportedPlaylist {
    let own = node.tracks.map(|track_keys| ImportedPlaylist {
        name: node.name.clone(),
        track_keys,
        ..ImportedPlaylist::default()
    });
    if node.children.is_empty() {
        return own.unwrap_or_default();
    }
    let own = own.filter(|p| !p.track_keys.is_empty());
    let children = node.children.into_iter().map(playlist_from);
    ImportedPlaylist {
        name: node.name,
        is_folder: true,
        children: own.into_iter().chain(children).collect(),
        ..ImportedPlaylist::default()
    }
}
