//! What the app offers must decode: the library's extensions and the Load dialog's list.

use om_engine::deck::SourceReader;
use om_library::{LoftyMetadataReader, MetadataReader};
use om_testing::formats;
use om_testing::fs::TempDir;
use om_testing::wav::write_pcm16_wav;
use std::path::Path;

fn write(path: &Path, extension: &str) {
    match extension {
        "wav" => write_pcm16_wav(path, 2, 44_100, &[0; 2_000]),
        "aif" | "aiff" => formats::write_aiff_pcm16(path, 2, 44_100, &[0; 2_000]),
        "flac" => formats::write_flac(path, 44_100, [0, 0], 1_000),
        "ogg" | "oga" => formats::write_ogg_vorbis(path, 2, 44_100, 9),
        "mp3" => formats::write_mp3(path, 8),
        "m4a" | "m4b" | "mp4" => formats::write_aac_m4a(path, 2, 8),
        "aac" => formats::write_aac_adts(path, 2, 8),
        other => panic!("no fixture for the offered extension {other}"),
    }
}

#[test]
fn every_library_extension_decodes() {
    let dir = TempDir::new("om-offered");
    for extension in LoftyMetadataReader.extensions() {
        let path = dir.path().join(format!("track.{extension}"));
        write(&path, extension);
        let mut reader = SourceReader::open(&path).unwrap_or_else(|e| panic!("{extension}: {e}"));
        let mut frames = [[0.0; 2]; 64];
        assert_eq!(reader.read_stereo(0, &mut frames), 64, "{extension}");
    }
}

/// The window's Load dialog cannot ask the library, so its list is held to it here.
#[test]
fn load_dialog_offers_the_library_extensions() {
    let source = include_str!("../../om-ui-tauri/web/src/lib/loading.svelte.ts");
    let list = source
        .split_once("AUDIO_EXTENSIONS = [")
        .and_then(|(_, rest)| rest.split_once("];"))
        .map(|(list, _)| list)
        .expect("AUDIO_EXTENSIONS");
    let mut offered: Vec<&str> = list
        .split(',')
        .map(|item| item.trim().trim_matches('\''))
        .filter(|item| !item.is_empty())
        .collect();
    let mut read = LoftyMetadataReader.extensions().to_vec();
    offered.sort_unstable();
    read.sort_unstable();
    assert_eq!(offered, read);
}
