//! Traktor playlist tree: `NODE TYPE="FOLDER"` holds `SUBNODES/NODE`, `NODE TYPE="PLAYLIST"` holds
//! `PLAYLIST/ENTRY/PRIMARYKEY`, whose `KEY` is the track's volume, directory and file.

use crate::import_model::{ImportReport, ImportedPlaylist};
use crate::xml::XmlElement;

const ROOT_NAME: &str = "$ROOT";
/// Why: folders are read and written recursively, so a hostile file must not set the depth.
const MAX_FOLDER_DEPTH: usize = 64;

pub fn read_playlists(playlists: &XmlElement, report: &mut ImportReport) -> Vec<ImportedPlaylist> {
    let mut out = Vec::new();
    for node in playlists.children_named("NODE") {
        let Some(read) = read_node(node, 0, report) else {
            continue;
        };
        // The $ROOT folder is only a container.
        if read.is_folder && read.name == ROOT_NAME {
            out.extend(read.children);
        } else {
            out.push(read);
        }
    }
    out
}

fn read_node(
    node: &XmlElement,
    depth: usize,
    report: &mut ImportReport,
) -> Option<ImportedPlaylist> {
    let name = node.string_attribute("NAME");
    if depth > MAX_FOLDER_DEPTH {
        report.errors += 1;
        report.note(format!("playlist {name} is nested too deeply"));
        return None;
    }
    match node.attribute("TYPE") {
        Some("FOLDER") => Some(read_folder(node, name, depth, report)),
        Some("PLAYLIST") => Some(read_playlist(node, name)),
        _ => {
            report.entries_skipped += 1;
            report.note(format!("skipped playlist {name}: unsupported type"));
            None
        }
    }
}

fn read_folder(
    node: &XmlElement,
    name: String,
    depth: usize,
    report: &mut ImportReport,
) -> ImportedPlaylist {
    let children = node
        .children_named("SUBNODES")
        .flat_map(|s| s.children_named("NODE"))
        .filter_map(|child| read_node(child, depth + 1, report))
        .collect();
    ImportedPlaylist {
        name,
        is_folder: true,
        children,
        track_keys: Vec::new(),
    }
}

fn read_playlist(node: &XmlElement, name: String) -> ImportedPlaylist {
    let track_keys = node
        .children_named("PLAYLIST")
        .flat_map(|p| p.children_named("ENTRY"))
        .map(entry_key)
        .collect();
    ImportedPlaylist {
        name,
        track_keys,
        ..ImportedPlaylist::default()
    }
}

/// "" when the entry names no track; the writer then counts it as skipped.
fn entry_key(entry: &XmlElement) -> String {
    entry
        .child_by_name("PRIMARYKEY")
        .map(|key| key.string_attribute("KEY"))
        .unwrap_or_default()
}
