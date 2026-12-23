//! Traktor and VirtualDJ importers: exact field, cue and playlist values, re-import and junk input.
//! Fixtures are read from fixtures/import at the workspace root.

mod common;

use common::{write_wav, Tags, TempDir, RATE};
use om_library::{
    core_migrations, import_library_file, CueKind, ImportReport, ImportSource, ImportWriter,
    ImportedCue, ImportedLibrary, ItunesImporter, Library, LibraryImporter,
    LibraryImporterRegistry, OpenMode, RekordboxImporter, TrackRecord, TraktorImporter,
    VirtualDjImporter, FIRST_MEMORY_SLOT,
};
use std::path::{Path, PathBuf};

const TRAKTOR: &str = "traktor_small.nml";
const VIRTUALDJ: &str = "virtualdj_small.xml";
const GLASS: &str = "/Users/dj/Music/Glass Harbour.wav";
const COMET: &str = "/music/Techno/Slow Comet.flac";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/import")
        .join(name)
}

/// Paths come back with native separators.
fn native(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    }
}

fn memory_library() -> Library {
    Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).unwrap()
}

fn parse_text(importer: &dyn LibraryImporter, xml: &str) -> (ImportedLibrary, ImportReport) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("library.xml");
    std::fs::write(&file, xml).unwrap();
    let source = ImportSource::new(file);
    let (mut data, mut report) = Default::default();
    importer.parse(&source, &mut data, &mut report).unwrap();
    (data, report)
}

fn parse(importer: &dyn LibraryImporter, name: &str) -> (ImportedLibrary, ImportReport) {
    parse_text(importer, &std::fs::read_to_string(fixture(name)).unwrap())
}

fn import(lib: &Library, name: &str) -> ImportReport {
    let mut report = ImportReport::default();
    let registry = LibraryImporterRegistry::with_defaults();
    import_library_file(lib, &registry, &fixture(name), &mut report).unwrap();
    report
}

fn stored(lib: &Library, path: &str) -> TrackRecord {
    let found = lib.tracks().find_by_path(&native(path)).unwrap();
    found.expect("track imported")
}

/// (slot, frame, label, colour)
fn stored_cues(lib: &Library, id: i64) -> Vec<(i32, i64, String, u32)> {
    let cues = lib.cues().cues(id).unwrap().into_iter();
    cues.map(|c| (c.slot, c.position_frames, c.label, c.colour_argb))
        .collect()
}

/// (slot, start frame, end frame, label)
fn stored_loops(lib: &Library, id: i64) -> Vec<(i32, i64, i64, String)> {
    let loops = lib.cues().loops(id).unwrap().into_iter();
    loops
        .map(|l| (l.slot, l.start_frames, l.end_frames, l.label))
        .collect()
}

/// Every playlist as (path of names, track titles in order), depth first.
fn playlists(lib: &Library) -> Vec<(String, Vec<String>)> {
    fn walk(lib: &Library, parent: Option<i64>, at: &str, out: &mut Vec<(String, Vec<String>)>) {
        for p in lib.playlists().children(parent).unwrap() {
            let name = format!("{at}/{}", p.name);
            let entries = lib.playlists().entries(p.id).unwrap();
            let titles = entries
                .iter()
                .map(|e| lib.tracks().find_by_id(e.track_id).unwrap().unwrap().title);
            out.push((name.clone(), titles.collect()));
            walk(lib, Some(p.id), &name, out);
        }
    }
    let mut out = Vec::new();
    walk(lib, None, "", &mut out);
    out
}

fn cue(num: i32, start_sec: f64, label: &str, colour_argb: u32) -> ImportedCue {
    ImportedCue {
        kind: CueKind::Cue,
        num,
        start_sec,
        end_sec: 0.0,
        label: label.into(),
        colour_argb,
    }
}

fn saved_loop(num: i32, start_sec: f64, end_sec: f64, label: &str, colour: u32) -> ImportedCue {
    ImportedCue {
        kind: CueKind::Loop,
        end_sec,
        ..cue(num, start_sec, label, colour)
    }
}

fn assert_reimport_adds_nothing(name: &str) {
    let lib = memory_library();
    let first = import(&lib, name);
    let before = playlists(&lib);
    let tracks = lib.tracks().count().unwrap();
    let second = import(&lib, name);
    assert_eq!(second.tracks_added, 0);
    assert_eq!(second.tracks_merged, first.tracks_added);
    assert_eq!(second.cues_imported, 0);
    assert_eq!(second.playlists_created, 0);
    assert_eq!(second.entries_added, 0);
    assert_eq!(lib.tracks().count().unwrap(), tracks);
    assert_eq!(playlists(&lib), before);
}

#[test]
fn each_document_is_claimed_by_exactly_one_importer() {
    let importers: [&dyn LibraryImporter; 4] = [
        &ItunesImporter,
        &RekordboxImporter,
        &TraktorImporter,
        &VirtualDjImporter,
    ];
    let documents = [
        "itunes_small.xml",
        "rekordbox_small.xml",
        TRAKTOR,
        VIRTUALDJ,
    ];
    for (d, document) in documents.iter().enumerate() {
        let source = ImportSource::new(fixture(document));
        for (i, importer) in importers.iter().enumerate() {
            assert_eq!(importer.recognises(&source), i == d, "{document}, {i}");
        }
    }
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("other.xml");
    std::fs::write(&file, "<nml/>").unwrap();
    let other = ImportSource::new(file);
    assert!(importers.iter().all(|i| !i.recognises(&other)));
}

#[test]
fn traktor_track_fields() {
    let (data, report) = parse(&TraktorImporter, TRAKTOR);
    assert_eq!(data.tracks.len(), 3);
    assert_eq!(report.tracks_skipped, 1);
    let want = TrackRecord {
        path: native(GLASS),
        title: "Glass Harbour".into(),
        artist: "Fixture Artist".into(),
        album: "Fixture EP".into(),
        genre: "Techno".into(),
        comment: "first & best".into(),
        year: 2006,
        duration_sec: 422.0,
        bpm: Some(125.5),
        key: "Cm".into(), // Open Key 10m
        camelot: "5A".into(),
        rating: 4,
        play_count: 20,
        date_added_ms: 1_272_672_000_000,        // 2010-05-01
        last_played_ms: Some(1_286_841_600_000), // 2010-10-12
        ..TrackRecord::default()
    };
    assert_eq!(data.tracks[0].record, want);
    assert_eq!(data.tracks[0].record.colour_argb, 0);
    let grid = data.tracks[0].beat_grid.as_ref().expect("AutoGrid");
    assert_eq!(grid.beats_per_bar, 4);
    assert_eq!(grid.markers.len(), 1);
    assert!((grid.markers[0].start_sec - 0.0965).abs() < 1e-9);
    assert!((grid.markers[0].bpm - 125.5).abs() < 1e-9);
    assert_eq!(grid.markers[0].beat_in_bar, Some(1));
    assert!(data.tracks[1].beat_grid.is_none()); // junk TEMPO and no grid marker
    let paths: Vec<_> = data.tracks.iter().map(|t| t.record.path.clone()).collect();
    assert_eq!(paths[1], native("C:/Music/House/Paper Lanterns.mp3"));
    assert_eq!(paths[2], native("/Volumes/USBSTICK/Sets/stick.flac"));
}

#[test]
fn traktor_cues_and_loops() {
    let (data, _) = parse(&TraktorImporter, TRAKTOR);
    let want = vec![
        cue(0, 1.5, "Intro", 0),
        cue(1, 2.0, "", 0), // a load marker on a pad is still a pad
        saved_loop(2, 60.0, 75.25, "Roll", 0),
        cue(-1, 90.0, "", 0),
    ];
    assert_eq!(data.tracks[0].cues, want);
}

#[test]
fn traktor_junk_is_counted_and_the_rest_survives() {
    let (data, report) = parse(&TraktorImporter, TRAKTOR);
    let bad = &data.tracks[1];
    assert_eq!(report.errors, 6);
    assert_eq!(bad.cues, vec![cue(-1, 4.0, "Good", 0)]); // pad 99 does not exist
    assert_eq!(bad.record.key, "C#m");
    assert_eq!(bad.record.camelot, "12A");
    assert_eq!(bad.record.bpm, None);
    assert_eq!(bad.record.rating, 0);
    assert_eq!(bad.record.play_count, 0);
    assert_eq!(bad.record.duration_sec, 0.0);
    assert_eq!(bad.record.year, 0);
    assert_eq!(bad.record.date_added_ms, 0);
}

#[test]
fn traktor_import_writes_cues_and_ordered_playlists() {
    let lib = memory_library();
    let report = import(&lib, TRAKTOR);
    assert_eq!(report.tracks_added, 3);
    assert_eq!(report.cues_imported, 5);
    assert_eq!(report.playlists_created, 3);
    assert_eq!(report.entries_added, 4);
    assert_eq!(report.entries_skipped, 3); // unknown node, missing track, entry without a key
    let id = stored(&lib, GLASS).id;
    let want = vec![
        (0, 66_150, "Intro".to_owned(), 0),
        (1, 88_200, String::new(), 0),
        (FIRST_MEMORY_SLOT, 3_969_000, String::new(), 0),
    ];
    assert_eq!(stored_cues(&lib, id), want);
    let roll = (2, 2_646_000, 3_318_525, "Roll".to_owned());
    assert_eq!(stored_loops(&lib, id), vec![roll]);
    let stored_glass = stored(&lib, GLASS);
    assert_eq!(stored_glass.colour_argb, 0);
    let grid = stored_glass.beat_grid.expect("imported grid");
    assert!(grid.is_manual());
    assert!((grid.bpm() - 125.5).abs() < 1e-9);
    assert_eq!(grid.beats_per_bar(), 4);
    assert!((grid.markers()[0].frame - 0.0965 * 44_100.0).abs() < 0.01);
    let peak = ["Paper Lanterns", "On The Stick", "Glass Harbour"];
    let want = vec![
        ("/Club".to_owned(), vec![]),
        (
            "/Club/Peak Time".to_owned(),
            peak.map(String::from).to_vec(),
        ),
        ("/Openers".to_owned(), vec!["Glass Harbour".to_owned()]),
    ];
    assert_eq!(playlists(&lib), want);
}

#[test]
fn traktor_reimport_adds_nothing() {
    assert_reimport_adds_nothing(TRAKTOR);
}

/// `depth` folders inside each other, with a normal playlist beside them.
fn nested_folders(depth: usize) -> String {
    let open = "<NODE TYPE=\"FOLDER\" NAME=\"f\"><SUBNODES>".repeat(depth);
    let close = "</SUBNODES></NODE>".repeat(depth);
    let sibling = "<NODE TYPE=\"PLAYLIST\" NAME=\"After\"/>";
    format!("<NML><PLAYLISTS><NODE TYPE=\"FOLDER\" NAME=\"$ROOT\"><SUBNODES>{open}{close}{sibling}</SUBNODES></NODE></PLAYLISTS></NML>")
}

#[test]
fn traktor_very_deep_folders_are_cut_and_siblings_survive() {
    let (data, report) = parse_text(&TraktorImporter, &nested_folders(50_000));
    assert_eq!(report.errors, 1);
    assert_eq!(data.playlists.len(), 2);
    assert_eq!(data.playlists[1].name, "After");
    let lib = memory_library();
    let mut written = ImportReport::default();
    ImportWriter::new(&lib, &mut written).write(&data).unwrap();
    assert_eq!(written.playlists_created, 65); // 64 folders and "After"
}

#[test]
fn virtualdj_track_fields() {
    let (data, report) = parse(&VirtualDjImporter, VIRTUALDJ);
    assert_eq!(data.tracks.len(), 2);
    assert_eq!(report.tracks_skipped, 3); // stream, drive-relative path, no path
    let want = TrackRecord {
        path: native(COMET),
        title: "Slow Comet".into(),
        artist: "Fixture Artist".into(),
        album: "Fixture EP".into(),
        genre: "Techno".into(),
        comment: "warm & slow".into(),
        year: 2021,
        duration_sec: 300.25,
        bpm: Some(128.0), // 60 / 0.46875
        key: "Am".into(),
        camelot: "8A".into(),
        rating: 4,
        play_count: 7,
        date_added_ms: 1_583_298_367_000,
        last_played_ms: Some(1_583_384_767_000),
        colour_argb: 0xffff_0000,
        ..TrackRecord::default()
    };
    assert_eq!(data.tracks[0].record, want);
    let grid = data.tracks[0].beat_grid.as_ref().expect("beatgrid Poi");
    assert_eq!(grid.beats_per_bar, 4);
    assert_eq!(grid.markers.len(), 1);
    assert!((grid.markers[0].start_sec - 0.05).abs() < 1e-9);
    assert!((grid.markers[0].bpm - 128.0).abs() < 1e-9);
    assert_eq!(grid.markers[0].beat_in_bar, Some(1));
    assert!(data.playlists.is_empty());
    assert!(data.tracks[1].beat_grid.is_none());
}

#[test]
fn virtualdj_cues_and_loops() {
    let (data, _) = parse(&VirtualDjImporter, VIRTUALDJ);
    let want = vec![
        cue(0, 0.0, "Start", 0), // no Pos means 0
        cue(2, 32.5, "Drop", 0xffff_0000),
        cue(-1, 64.0, "Ninth", 0),
        saved_loop(1, 96.0, 99.75, "Eight Beats", 0xff00_0080), // 8 beats at 128 BPM
        saved_loop(2, 120.0, 124.5, "", 0),
    ];
    assert_eq!(data.tracks[0].cues, want);
}

#[test]
fn virtualdj_junk_is_counted_and_the_rest_survives() {
    let (data, report) = parse(&VirtualDjImporter, VIRTUALDJ);
    let bad = &data.tracks[1];
    assert_eq!(bad.record.path, native("D:/Music/Copper Tide.mp3"));
    assert_eq!(report.errors, 7);
    assert_eq!(bad.cues, vec![cue(-1, 12.5, "Good", 0)]);
    assert_eq!(bad.record.key, "Am"); // Scan key 8A, no tag key
    assert_eq!(bad.record.bpm, None);
    assert_eq!(bad.record.rating, 5);
    assert_eq!(bad.record.year, 0);
    assert_eq!(bad.record.duration_sec, 0.0);
    assert_eq!(bad.record.play_count, i32::MAX);
    assert_eq!(bad.record.date_added_ms, 0);
    assert_eq!(bad.record.last_played_ms, None);
}

#[test]
fn virtualdj_import_writes_cues_and_loops() {
    let lib = memory_library();
    let report = import(&lib, VIRTUALDJ);
    assert_eq!(report.tracks_added, 2);
    assert_eq!(report.cues_imported, 6);
    let id = stored(&lib, COMET).id;
    let want = vec![
        (0, 0, "Start".to_owned(), 0),
        (2, 1_433_250, "Drop".to_owned(), 0xffff_0000),
        (FIRST_MEMORY_SLOT, 2_822_400, "Ninth".to_owned(), 0),
    ];
    assert_eq!(stored_cues(&lib, id), want);
    let want = vec![
        (1, 4_233_600, 4_398_975, "Eight Beats".to_owned()),
        (2, 5_292_000, 5_490_450, String::new()),
    ];
    assert_eq!(stored_loops(&lib, id), want);
    let stored_comet = stored(&lib, COMET);
    assert_eq!(stored_comet.colour_argb, 0xffff_0000);
    let grid = stored_comet.beat_grid.expect("imported grid");
    assert!((grid.bpm() - 128.0).abs() < 1e-9);
    assert!((grid.markers()[0].frame - 0.05 * 44_100.0).abs() < 0.01);
}

/// Neither format gives a sample rate, and cues are stored in the file's own frames.
#[test]
fn cues_use_the_sample_rate_of_the_audio_file() {
    let dir = TempDir::new().unwrap();
    let wav = write_wav(&dir.path().join("a.wav"), 3.0, &Tags::default(), 440.0);
    let xml = dir.path().join("database.xml");
    let song = format!(
        r#"<VirtualDJ_Database><Song FilePath="{}"><Poi Pos="2.0" Type="cue" Num="1"/></Song></VirtualDJ_Database>"#,
        wav.display()
    );
    std::fs::write(&xml, song).unwrap();

    let lib = memory_library();
    let registry = LibraryImporterRegistry::with_defaults();
    let mut report = ImportReport::default();
    import_library_file(&lib, &registry, &xml, &mut report).unwrap();

    let track = lib.tracks().find_by_path(&wav.to_string_lossy()).unwrap();
    let id = track.expect("track imported").id;
    let want = vec![(0, 2 * i64::from(RATE), String::new(), 0)];
    assert_eq!(stored_cues(&lib, id), want);
}

#[test]
fn virtualdj_reimport_adds_nothing() {
    assert_reimport_adds_nothing(VIRTUALDJ);
}

#[test]
fn virtualdj_grid_falls_back_to_tags_bpm_and_keeps_a_negative_anchor() {
    let xml = r#"<VirtualDJ_Database Version="8.2">
      <Song FilePath="/music/a.wav">
        <Scan Bpm="0"/>
        <Tags Bpm="0.5"/>
        <Poi Type="beatgrid" Pos="-0.05"/>
      </Song>
    </VirtualDJ_Database>"#;
    let (data, report) = parse_text(&VirtualDjImporter, xml);
    assert_eq!(report.errors, 0, "{report:?}");
    let grid = data.tracks[0].beat_grid.as_ref().expect("grid");
    assert_eq!(grid.markers.len(), 1);
    assert!((grid.markers[0].start_sec + 0.05).abs() < 1e-9);
    assert!((grid.markers[0].bpm - 120.0).abs() < 1e-9);
}

#[test]
fn multiple_grid_markers_use_the_audio_files_sample_rate_end_to_end() {
    let dir = TempDir::new().unwrap();
    let wav = write_wav(&dir.path().join("a.wav"), 1.0, &Tags::default(), 440.0);
    let path = wav.to_string_lossy().into_owned();

    let vdj = format!(
        r#"<VirtualDJ_Database><Song FilePath="{path}">
          <Scan Bpm="0.5"/>
          <Poi Type="beatgrid" Pos="-0.05"/>
          <Poi Type="beatgrid" Pos="1.5" Bpm="90"/>
        </Song></VirtualDJ_Database>"#
    );
    let vdj_path = dir.path().join("database.xml");
    std::fs::write(&vdj_path, vdj).unwrap();
    let lib = memory_library();
    let mut report = ImportReport::default();
    import_library_file(
        &lib,
        &LibraryImporterRegistry::with_defaults(),
        &vdj_path,
        &mut report,
    )
    .unwrap();
    let row = stored(&lib, &path);
    let grid = row.beat_grid.expect("grid");
    assert_eq!(grid.markers().len(), 2);
    assert!((grid.markers()[0].frame + 0.05 * RATE as f64).abs() < 0.01);
    assert!((grid.markers()[1].frame - 1.5 * RATE as f64).abs() < 0.01);
    assert!((grid.bpm_at_frame(0.0) - 120.0).abs() < 1e-9);
    assert!((grid.bpm_at_frame(2.0 * RATE as f64) - 90.0).abs() < 1e-9);
    assert_eq!(row.bpm, Some(120.0));

    let parent = wav.parent().unwrap().to_string_lossy().into_owned();
    let dir_body = parent.trim_matches('/').replace('/', "/:");
    let dir_traktor = format!("/:{dir_body}/:");
    let nml = format!(
        r#"<NML><COLLECTION><ENTRY TITLE="X">
          <LOCATION DIR="{dir_traktor}" FILE="a.wav" VOLUME=""></LOCATION>
          <TEMPO BPM="125"/>
          <CUE_V2 TYPE="4" START="-100" HOTCUE="-1"/>
          <CUE_V2 TYPE="4" START="2000" HOTCUE="-1"><GRID BPM="130"/></CUE_V2>
        </ENTRY></COLLECTION></NML>"#
    );
    let nml_path = dir.path().join("collection.nml");
    std::fs::write(&nml_path, nml).unwrap();
    let lib = memory_library();
    let mut report = ImportReport::default();
    import_library_file(
        &lib,
        &LibraryImporterRegistry::with_defaults(),
        &nml_path,
        &mut report,
    )
    .unwrap();
    let row = stored(&lib, &path);
    let grid = row.beat_grid.expect("grid");
    assert_eq!(grid.markers().len(), 2);
    assert!((grid.markers()[0].frame + 0.1 * RATE as f64).abs() < 0.01);
    assert!((grid.markers()[1].frame - 2.0 * RATE as f64).abs() < 0.01);
    assert!((grid.bpm_at_frame(0.0) - 125.0).abs() < 1e-9);
    assert!((grid.bpm_at_frame(3.0 * RATE as f64) - 130.0).abs() < 1e-9);
    assert_eq!(row.bpm, Some(125.0));
}
