//! Serato importer end to end: a `_Serato_` folder and tagged audio files are generated here from
//! the described layouts, then imported into a real library.

mod common;

use common::{save_tag, tag_of, write_flac, write_m4a, write_mp3, write_ogg, Tags, TempDir, RATE};
use lofty::config::WriteOptions;
use lofty::file::AudioFile;
use lofty::id3::v2::{BinaryFrame, Frame, FrameId, GeneralEncapsulatedObject, Id3v2Tag};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst};
use lofty::ogg::tag::VorbisComments;
use lofty::tag::{TagExt, TagType};
use lofty::TextEncoding;
use om_library::{
    core_migrations, import_library_file, CuePoint, ImportReport, ImportSource, ImportedLibrary,
    ImportedPlaylist, Library, LibraryImporter, LibraryImporterRegistry, OpenMode, SavedLoop,
    SeratoImporter, TrackRecord,
};
use proptest::prelude::*;
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};

// ---- Writers for the described layouts ----

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn record(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let length = (data.len() as u32).to_be_bytes();
    [&tag[..], &length, data].concat()
}

fn text(tag: &[u8; 4], value: &str) -> Vec<u8> {
    record(tag, &utf16(value))
}

fn track(fields: &[(&[u8; 4], &str)]) -> Vec<u8> {
    let data: Vec<u8> = fields.iter().flat_map(|(t, v)| text(t, v)).collect();
    record(b"otrk", &data)
}

fn database(tracks: &[Vec<u8>]) -> Vec<u8> {
    [text(b"vrsn", "2.0/Test"), tracks.concat()].concat()
}

fn crate_file(paths: &[&str]) -> Vec<u8> {
    let entries: Vec<u8> = paths.iter().flat_map(|p| track(&[(b"ptrk", p)])).collect();
    [text(b"vrsn", "1.0/Test"), entries].concat()
}

/// Without padding, a line feed after every 72 characters.
fn base64(data: &[u8]) -> Vec<u8> {
    const SET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for chunk in data.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| {
            (n << 8) | u32::from(*chunk.get(i).unwrap_or(&0))
        });
        let chars = (0..=chunk.len()).map(|i| SET[(n >> (18 - 6 * i)) as usize & 63]);
        out.extend(chars);
    }
    out.chunks(72).collect::<Vec<_>>().join(&b'\n')
}

fn entry(kind: &str, data: &[u8]) -> Vec<u8> {
    let length = (data.len() as u32).to_be_bytes();
    [kind.as_bytes(), &[0], &length, data].concat()
}

fn cue(index: u8, ms: u32, rgb: [u8; 3], name: &str) -> Vec<u8> {
    let head = [&[0, index][..], &ms.to_be_bytes(), &[0], &rgb, &[0, 0]].concat();
    entry("CUE", &[&head, name.as_bytes(), &[0]].concat())
}

fn saved_loop(index: u8, start: u32, end: u32, name: &str) -> Vec<u8> {
    let times = [start.to_be_bytes(), end.to_be_bytes()].concat();
    let colour = [0xff, 0xff, 0xff, 0xff, 0, 0x27, 0xaa, 0xe1];
    let head = [&[0, index][..], &times, &colour, &[0, 0]].concat();
    entry("LOOP", &[&head, name.as_bytes(), &[0]].concat())
}

fn markers2(entries: &[Vec<u8>]) -> Vec<u8> {
    let content = [&[1, 1][..], &entries.concat(), &[0]].concat();
    let mut tag = [&[1, 1][..], &base64(&content)].concat();
    tag.resize(tag.len().max(470), 0);
    tag
}

/// `Serato BeatGrid`: header, marker count, markers, footer.
fn beatgrid(markers: &[(f32, u32)]) -> Vec<u8> {
    let mut tag = vec![1, 0];
    tag.extend_from_slice(&(markers.len() as u32).to_be_bytes());
    for (position, tail) in markers {
        tag.extend_from_slice(&position.to_be_bytes());
        tag.extend_from_slice(&tail.to_be_bytes());
    }
    tag.push(0x37);
    tag
}

/// The markers every container test uses: cue at 1.5 s, unnamed cue at 0, loop from 2 s to 4 s.
fn sample_markers() -> Vec<u8> {
    markers2(&[
        entry("COLOR", &[0, 0x99, 0xff, 0x99]),
        cue(0, 1500, [0xcc, 0, 0], "Drop \u{e4}\u{df}"),
        cue(3, 0, [0, 0xcc, 0], ""),
        saved_loop(1, 2000, 4000, "Break"),
        entry("BPMLOCK", &[0]),
    ])
}

fn wrapped(name: &str, data: &[u8]) -> String {
    let head = [b"application/octet-stream\0\0", name.as_bytes(), &[0]].concat();
    String::from_utf8(base64(&[&head, data].concat())).unwrap()
}

fn geob(name: &str, data: &[u8]) -> Frame<'static> {
    let object = GeneralEncapsulatedObject::new(
        TextEncoding::Latin1,
        Some("application/octet-stream".to_owned()),
        None,
        Some(name.to_owned()),
        data.to_vec(),
    );
    let bytes = object.as_bytes(WriteOptions::default()).unwrap();
    let id = FrameId::Valid(Cow::Borrowed("GEOB"));
    Frame::Binary(BinaryFrame::new(id, bytes))
}

fn tag_id3(path: &Path, tags: &[(&str, &[u8])]) {
    let mut tag = Id3v2Tag::default();
    for (name, data) in tags {
        // Pushed as separate frames: lofty would replace one binary frame by the next.
        tag.insert(geob(name, data));
    }
    tag.save_to_path(path, WriteOptions::default()).unwrap();
}

fn tag_flac(path: &Path, fields: &[(&str, &str)]) {
    let mut comments = VorbisComments::default();
    for (field, value) in fields {
        comments.push((*field).to_owned(), (*value).to_owned());
    }
    comments
        .save_to_path(path, WriteOptions::default())
        .unwrap();
}

fn tag_mp4(path: &Path, value: AtomData) {
    let ident = AtomIdent::Freeform {
        mean: Cow::Borrowed("com.serato.dj"),
        name: Cow::Borrowed("markersv2"),
    };
    let mut atoms = Ilst::default();
    atoms.insert(Atom::new(ident, value));
    atoms.save_to_path(path, WriteOptions::default()).unwrap();
}

/// Not 44.1 kHz, so an import that fell back to the assumed rate would put the cues elsewhere.
const OTHER_RATE: i64 = 48_000;

/// MPEG-1 Layer III, 128 kbps, 48 kHz: 384 bytes per frame, silent bodies.
fn write_mp3_48k(path: &Path) {
    let mut frame = vec![0u8; 384];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x94, 0]);
    fs::write(path, frame.repeat(20)).unwrap();
}

/// The shared FLAC fixture with the rate in STREAMINFO (20 bits from byte 18) set to 48 kHz.
fn write_flac_48k(path: &Path) {
    write_flac(path, 5, &Tags::default());
    let mut data = fs::read(path).unwrap();
    let rate = (OTHER_RATE as u32) << 4;
    data[18..20].copy_from_slice(&rate.to_be_bytes()[1..3]);
    data[20] = (data[20] & 0x0f) | (rate as u8 & 0xf0);
    fs::write(path, data).unwrap();
}

/// A minimal AIFF: 8 kHz mono 16-bit silence.
fn write_aiff(path: &Path) {
    let chunk = |id: &[u8; 4], data: &[u8]| record(id, data);
    let rate = [0x40, 0x0b, 0xfa, 0, 0, 0, 0, 0, 0, 0]; // 8000 as an 80-bit float
    let common = [&[0, 1, 0, 0, 0, 8, 0, 16][..], &rate].concat();
    let sound = chunk(b"SSND", &[0; 24]);
    let body = [&b"AIFF"[..], &chunk(b"COMM", &common), &sound].concat();
    fs::write(path, chunk(b"FORM", &body)).unwrap();
}

// ---- A library on a "drive" (the temporary folder) ----

struct Drive {
    dir: TempDir,
}

impl Drive {
    fn new(tracks: &[Vec<u8>]) -> Self {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("_Serato_/Subcrates")).unwrap();
        fs::create_dir_all(dir.path().join("Music")).unwrap();
        fs::write(dir.path().join("_Serato_/database V2"), database(tracks)).unwrap();
        Self { dir }
    }

    /// One track per name, all in `Music`.
    fn with_files(names: &[&str]) -> Self {
        let tracks: Vec<Vec<u8>> = names
            .iter()
            .map(|n| track(&[(b"pfil", &format!("Music/{n}")), (b"tsng", n)]))
            .collect();
        Self::new(&tracks)
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("_Serato_")
    }

    fn music(&self, name: &str) -> PathBuf {
        self.dir.path().join("Music").join(name)
    }

    fn add_crate(&self, name: &str, paths: &[&str]) {
        let file = self.folder().join(format!("Subcrates/{name}.crate"));
        fs::write(file, crate_file(paths)).unwrap();
    }

    fn parse(&self) -> (ImportedLibrary, ImportReport) {
        let (mut data, mut report) = Default::default();
        let source = ImportSource::new(self.folder());
        SeratoImporter
            .parse(&source, &mut data, &mut report)
            .unwrap();
        (data, report)
    }
}

fn memory_library() -> Library {
    Library::open(":memory:", OpenMode::ReadWrite, core_migrations()).unwrap()
}

fn import(lib: &Library, path: &Path) -> ImportReport {
    let mut report = ImportReport::default();
    let registry = LibraryImporterRegistry::with_defaults();
    import_library_file(lib, &registry, path, &mut report).unwrap();
    report
}

fn stored(lib: &Library, path: &Path) -> TrackRecord {
    let found = lib.tracks().find_by_path(&path.to_string_lossy()).unwrap();
    found.expect("track imported")
}

fn marks(lib: &Library, path: &Path) -> (Vec<CuePoint>, Vec<SavedLoop>) {
    let id = stored(lib, path).id;
    (lib.cues().cues(id).unwrap(), lib.cues().loops(id).unwrap())
}

fn assert_sample_markers(lib: &Library, path: &Path, rate: i64) {
    let (cues, loops) = marks(lib, path);
    let seen: Vec<_> = cues
        .iter()
        .map(|c| (c.slot, c.position_frames, c.colour_argb, c.label.as_str()))
        .collect();
    let drop = (0, rate * 3 / 2, 0xffcc_0000, "Drop \u{e4}\u{df}");
    assert_eq!(seen, [drop, (3, 0, 0xff00_cc00, "")], "{path:?}");
    assert_eq!(loops.len(), 1, "{path:?}");
    let l = &loops[0];
    assert_eq!(
        (l.slot, l.start_frames, l.end_frames),
        (1, rate * 2, rate * 4)
    );
    assert_eq!((l.colour_argb, l.label.as_str()), (0xff27_aae1, "Break"));
    assert_eq!(stored(lib, path).colour_argb, 0xff99_ff99, "{path:?}");
}

// ---- Tracks ----

#[test]
fn track_fields_come_from_the_database() {
    let full = track(&[
        (b"ttyp", "mp3"),
        (b"pfil", "Music/N\u{e4}cht \u{1f3b5}.mp3"),
        (b"tsng", "Night"),
        (b"tart", "Artist"),
        (b"talb", "Album"),
        (b"tlen", "03:45.50"),
        (b"tbpm", "128.00"),
        (b"tkey", "Am"),
        (b"tadd", "1583298367"),
    ]);
    let drive = Drive::new(&[full]);
    let lib = memory_library();
    let report = import(&lib, &drive.folder());
    assert_eq!((report.tracks_added, report.tracks_skipped), (1, 0));
    let r = stored(&lib, &drive.music("N\u{e4}cht \u{1f3b5}.mp3"));
    assert_eq!((r.title.as_str(), r.artist.as_str()), ("Night", "Artist"));
    assert_eq!((r.album.as_str(), r.duration_sec), ("Album", 225.5));
    assert_eq!((r.bpm, r.camelot.as_str()), (Some(128.0), "8A"));
    assert_eq!(r.date_added_ms, 1_583_298_367_000);
}

#[test]
fn the_database_file_can_be_chosen_instead_of_the_folder() {
    let drive = Drive::with_files(&["a.mp3"]);
    let lib = memory_library();
    let report = import(&lib, &drive.folder().join("database V2"));
    assert_eq!(report.tracks_added, 1);
    stored(&lib, &drive.music("a.mp3"));
}

#[test]
fn unusable_tracks_are_counted_and_the_rest_imported() {
    let drive = Drive::new(&[
        track(&[(b"tsng", "no path")]),
        track(&[(b"pfil", "../../etc/passwd")]),
        track(&[(b"pfil", "Music/a.mp3"), (b"tsng", "first")]),
        track(&[(b"pfil", "/Music/a.mp3"), (b"tsng", "repeated")]),
    ]);
    let (data, report) = drive.parse();
    assert_eq!((data.tracks.len(), report.tracks_skipped), (1, 2));
    assert_eq!(data.tracks[0].record.title, "first");
}

#[test]
fn a_cut_off_database_keeps_the_tracks_before_the_cut() {
    let drive = Drive::with_files(&["a.mp3", "b.mp3"]);
    let file = drive.folder().join("database V2");
    let data = fs::read(&file).unwrap();
    fs::write(&file, &data[..data.len() - 3]).unwrap();
    let (data, report) = drive.parse();
    assert_eq!((data.tracks.len(), report.errors), (1, 2), "{report:?}");
    assert!(report.messages.iter().any(|m| m.contains("cut off")));
}

#[test]
fn a_folder_without_a_database_changes_nothing() {
    let drive = Drive::with_files(&["a.mp3"]);
    fs::remove_file(drive.folder().join("database V2")).unwrap();
    let lib = memory_library();
    let registry = LibraryImporterRegistry::with_defaults();
    let mut report = ImportReport::default();
    let result = import_library_file(&lib, &registry, &drive.folder(), &mut report);
    assert!(result.unwrap_err().to_string().contains("database V2"));
    let other = import_library_file(&lib, &registry, drive.dir.path(), &mut report);
    assert!(other.unwrap_err().to_string().contains("Unrecognised"));
    assert_eq!(lib.tracks().count().unwrap(), 0);
}

// ---- Cues ----

#[test]
fn id3_cues_and_loops_use_the_files_own_rate() {
    let drive = Drive::with_files(&["a.mp3", "b.aiff"]);
    write_mp3_48k(&drive.music("a.mp3"));
    write_aiff(&drive.music("b.aiff"));
    let lib = memory_library();
    for name in ["a.mp3", "b.aiff"] {
        tag_id3(
            &drive.music(name),
            &[("Serato Markers2", &sample_markers())],
        );
    }
    let report = import(&lib, &drive.folder());
    assert_eq!((report.cues_imported, report.errors), (6, 0));
    assert_sample_markers(&lib, &drive.music("a.mp3"), OTHER_RATE);
    assert_sample_markers(&lib, &drive.music("b.aiff"), RATE.into());
}

/// The older tag wins on position; the newer one supplies the name and the markers it lacks.
#[test]
fn both_id3_tags_are_combined() {
    let drive = Drive::with_files(&["a.mp3"]);
    write_mp3_48k(&drive.music("a.mp3"));
    let mut first = vec![2, 5, 0, 0, 0, 1, 0, 0, 0, 0x0f, 0x50];
    first.extend([
        0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 0, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f,
    ]);
    first.extend([6, 0x30, 0, 0, 1, 0, 7, 0x7f, 0x7f, 0x7f]);
    let second = sample_markers();
    let tags: [(&str, &[u8]); 2] = [("Serato Markers2", &second), ("Serato Markers_", &first)];
    tag_id3(&drive.music("a.mp3"), &tags);
    let (data, report) = drive.parse();
    assert_eq!((report.errors, data.tracks[0].cues.len()), (0, 3));
    let cue = &data.tracks[0].cues[0];
    assert_eq!((cue.num, cue.start_sec), (0, 2.0));
    assert_eq!(cue.label, "Drop \u{e4}\u{df}");
}

#[test]
fn flac_and_mp4_markers_are_unwrapped() {
    let drive = Drive::with_files(&["a.flac", "b.m4a", "c.m4a"]);
    let field = wrapped("Serato Markers2", &sample_markers());
    write_flac_48k(&drive.music("a.flac"));
    tag_flac(&drive.music("a.flac"), &[("SERATO_MARKERS_V2", &field)]);
    for name in ["b.m4a", "c.m4a"] {
        write_m4a(&drive.music(name), 5, &Tags::default());
    }
    tag_mp4(&drive.music("b.m4a"), AtomData::UTF8(field.clone()));
    let code = lofty::mp4::DataType::Reserved;
    let data = field.into_bytes();
    tag_mp4(&drive.music("c.m4a"), AtomData::Unknown { code, data });
    let lib = memory_library();
    let report = import(&lib, &drive.folder());
    assert_eq!((report.cues_imported, report.errors), (9, 0), "{report:?}");
    assert_sample_markers(&lib, &drive.music("a.flac"), OTHER_RATE);
    for name in ["b.m4a", "c.m4a"] {
        assert_sample_markers(&lib, &drive.music(name), RATE.into());
    }
}

#[test]
fn beatgrid_tag_imports_from_id3_and_flac() {
    let drive = Drive::with_files(&["a.mp3", "b.flac"]);
    write_mp3_48k(&drive.music("a.mp3"));
    write_flac_48k(&drive.music("b.flac"));
    let grid = beatgrid(&[(0.5, 4), (2.5, 120.0f32.to_bits())]);
    tag_id3(
        &drive.music("a.mp3"),
        &[
            ("Serato Markers2", &sample_markers()),
            ("Serato BeatGrid", &grid),
        ],
    );
    let wrapped_grid = wrapped("Serato BeatGrid", &grid);
    tag_flac(
        &drive.music("b.flac"),
        &[
            (
                "SERATO_MARKERS_V2",
                &wrapped("Serato Markers2", &sample_markers()),
            ),
            ("SERATO_BEATGRID", &wrapped_grid),
        ],
    );
    let lib = memory_library();
    let report = import(&lib, &drive.folder());
    assert_eq!(report.errors, 0, "{report:?}");
    for (name, rate) in [("a.mp3", OTHER_RATE as f64), ("b.flac", OTHER_RATE as f64)] {
        let track = stored(&lib, &drive.music(name));
        assert_eq!(track.colour_argb, 0xff99_ff99, "{name}");
        let built = track.beat_grid.expect("grid");
        assert_eq!(built.markers().len(), 2, "{name}");
        assert!((built.markers()[0].frame - 0.5 * rate).abs() < 0.01);
        assert!((built.bpm_at_frame(1.0 * rate) - 120.0).abs() < 1e-4);
        assert!((built.bpm_at_frame(3.0 * rate) - 120.0).abs() < 1e-4);
    }
}

#[test]
fn malformed_beatgrid_is_counted_and_does_not_fail_the_track() {
    let drive = Drive::with_files(&["a.mp3"]);
    write_mp3_48k(&drive.music("a.mp3"));
    tag_id3(&drive.music("a.mp3"), &[("Serato BeatGrid", b"junk")]);
    let (data, report) = drive.parse();
    assert_eq!(report.errors, 1);
    assert!(data.tracks[0].beat_grid.is_none());
}

#[test]
fn undescribed_containers_and_missing_files_are_reported_not_errors() {
    let drive = Drive::with_files(&["a.ogg", "gone.mp3"]);
    write_ogg(&drive.music("a.ogg"), 1, &Tags::default());
    let (data, report) = drive.parse();
    assert!(data.tracks.iter().all(|t| t.cues.is_empty()));
    assert_eq!(report.errors, 0);
    assert!(report
        .messages
        .iter()
        .any(|m| m.contains("1 audio files not found")));
    assert!(report
        .messages
        .iter()
        .any(|m| m.contains("1 files of a type")));
}

#[test]
fn bad_markers_are_counted_and_good_ones_kept() {
    let drive = Drive::with_files(&["a.mp3", "b.mp3"]);
    for name in ["a.mp3", "b.mp3"] {
        write_mp3(&drive.music(name), 20, &Tags::default());
    }
    let mixed = markers2(&[
        saved_loop(0, 4000, 4000, "no length"),
        entry("CUE", &[0, 1]),
        cue(2, 1000, [0; 3], "kept"),
    ]);
    tag_id3(&drive.music("a.mp3"), &[("Serato Markers2", &mixed)]);
    tag_id3(&drive.music("b.mp3"), &[("Serato Markers2", b"junk")]);
    let (data, report) = drive.parse();
    assert_eq!(report.errors, 3);
    assert_eq!(data.tracks[0].cues.len(), 1);
    assert_eq!(data.tracks[0].cues[0].label, "kept");
    assert!(data.tracks[1].cues.is_empty());
}

#[test]
fn a_tag_stuffed_with_markers_is_cut_short() {
    let drive = Drive::with_files(&["a.mp3"]);
    write_mp3_48k(&drive.music("a.mp3"));
    let many: Vec<Vec<u8>> = (0..300).map(|i| cue(9, i, [0; 3], "")).collect();
    tag_id3(
        &drive.music("a.mp3"),
        &[("Serato Markers2", &markers2(&many))],
    );
    assert_eq!(drive.parse().0.tracks[0].cues.len(), 256);
}

// ---- Crates ----

fn outline(nodes: &[ImportedPlaylist]) -> String {
    let one = |p: &ImportedPlaylist| match p.is_folder {
        true => format!("{}({})", p.name, outline(&p.children)),
        false => format!("{}={}", p.name, p.track_keys.len()),
    };
    nodes.iter().map(one).collect::<Vec<_>>().join(" ")
}

#[test]
fn crates_nest_and_keep_the_track_order() {
    let drive = Drive::with_files(&["a.mp3", "b.mp3"]);
    drive.add_crate("House", &["Music/b.mp3", "Music/a.mp3"]);
    drive.add_crate("House%%Deep", &["Music/a.mp3"]);
    drive.add_crate("Lost Parent%%Child", &["Music/a.mp3"]);
    drive.add_crate("Zero", &[]);
    let (data, _) = drive.parse();
    let expected = "House(House=2 Deep=1) Lost Parent(Child=1) Zero=0";
    assert_eq!(outline(&data.playlists), expected);
    let house = &data.playlists[0].children[0];
    assert_eq!(house.track_keys, ["Music/b.mp3", "Music/a.mp3"]);
}

#[test]
fn neworder_pref_gives_the_crate_order() {
    let drive = Drive::with_files(&["a.mp3"]);
    for name in ["A", "B", "C"] {
        drive.add_crate(name, &["Music/a.mp3"]);
    }
    let order = "[begin record]\n[crate]C\n[crate]Gone\n[crate]A\n[end record]\n";
    fs::write(drive.folder().join("neworder.pref"), utf16(order)).unwrap();
    assert_eq!(outline(&drive.parse().0.playlists), "C=1 A=1 B=1");
}

#[test]
fn smart_crates_and_unknown_entries_are_reported() {
    let drive = Drive::with_files(&["a.mp3"]);
    drive.add_crate("Mixed", &["Music/a.mp3", "Music/unknown.mp3", ""]);
    drive.add_crate(&"x%%".repeat(40), &[]);
    fs::create_dir(drive.folder().join("SmartCrates")).unwrap();
    fs::write(drive.folder().join("SmartCrates/New.scrate"), "rules").unwrap();
    let lib = memory_library();
    let report = import(&lib, &drive.folder());
    assert_eq!((report.entries_added, report.entries_skipped), (1, 2));
    assert_eq!(
        (report.playlists_created, report.errors),
        (1, 2),
        "{report:?}"
    );
    assert!(report
        .messages
        .iter()
        .any(|m| m.starts_with("1 smart crates")));
}

#[test]
fn crates_nested_too_deeply_are_refused() {
    let drive = Drive::with_files(&["a.mp3"]);
    drive.add_crate(&vec!["x"; 33].join("%%"), &["Music/a.mp3"]);
    drive.add_crate(&vec!["y"; 32].join("%%"), &["Music/a.mp3"]);
    let (data, report) = drive.parse();
    let names: Vec<&str> = data.playlists.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["y"]);
    assert!(report.messages.iter().any(|m| m.contains("unusable name")));
}

// ---- Merge ----

#[test]
fn local_data_wins_and_a_second_import_adds_nothing() {
    let drive = Drive::with_files(&["a.mp3"]);
    write_mp3(&drive.music("a.mp3"), 20, &Tags::default());
    tag_id3(
        &drive.music("a.mp3"),
        &[("Serato Markers2", &sample_markers())],
    );
    drive.add_crate("Crate", &["Music/a.mp3"]);
    let before = snapshot(drive.dir.path());
    let lib = memory_library();
    let local = TrackRecord {
        path: drive.music("a.mp3").to_string_lossy().into_owned(),
        title: "Mine".into(),
        ..TrackRecord::default()
    };
    lib.tracks().insert(&local).unwrap();
    let first = import(&lib, &drive.folder());
    assert_eq!((first.tracks_added, first.tracks_merged), (0, 1));
    assert_eq!(stored(&lib, &drive.music("a.mp3")).title, "Mine");
    let second = import(&lib, &drive.folder());
    assert_eq!((second.tracks_added, second.cues_imported), (0, 0));
    assert_eq!((second.playlists_created, second.entries_added), (0, 0));
    assert_eq!(snapshot(drive.dir.path()), before, "source is untouched");
}

fn snapshot(folder: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let files = walkdir::WalkDir::new(folder).sort_by_file_name();
    let files = files.into_iter().map(|e| e.unwrap().into_path());
    files
        .filter(|p| p.is_file())
        .map(|p| {
            (
                p.clone(),
                fs::read(&p).unwrap(),
                p.metadata().unwrap().modified().unwrap(),
            )
        })
        .collect()
}

// ---- Hostile input ----

/// Everything parsed must come out of the bytes that were there, whatever lengths they claim.
fn assert_survives(database: &[u8], crate_data: &[u8], order: &[u8], markers: &[u8]) {
    let drive = Drive::with_files(&["a.mp3"]);
    write_mp3(&drive.music("a.mp3"), 2, &Tags::default());
    tag_id3(
        &drive.music("a.mp3"),
        &[("Serato Markers2", markers), ("Serato Markers_", markers)],
    );
    fs::write(drive.folder().join("Subcrates/C.crate"), crate_data).unwrap();
    fs::write(drive.folder().join("neworder.pref"), order).unwrap();
    let (data, _) = drive.parse();
    assert!(data.tracks[0].cues.len() <= markers.len());
    let entries: usize = data.playlists.iter().map(|p| p.track_keys.len()).sum();
    assert!(entries <= crate_data.len() / 8);

    fs::write(drive.folder().join("database V2"), database).unwrap();
    let (mut data, mut report) = Default::default();
    let source = ImportSource::new(drive.folder());
    let _ = SeratoImporter.parse(&source, &mut data, &mut report);
    assert!(data.tracks.len() <= database.len() / 8);
}

/// A valid document with some bytes changed and the end cut off.
fn damaged(valid: Vec<u8>) -> impl Strategy<Value = Vec<u8>> {
    let size = valid.len();
    let edits = prop::collection::vec((0..size, any::<u8>()), 0..6);
    (edits, 0..=size).prop_map(move |(edits, end)| {
        let mut data = valid.clone();
        edits.iter().for_each(|(at, byte)| data[*at] = *byte);
        data.truncate(end);
        data
    })
}

fn valid_database() -> Vec<u8> {
    let fields: [(&[u8; 4], &str); 4] = [
        (b"pfil", "Music/a.mp3"),
        (b"tlen", "03:45.50"),
        (b"tbpm", "128.00"),
        (b"tkey", "Am"),
    ];
    database(&[track(&fields), track(&[(b"pfil", "Music/b.mp3")])])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn random_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..600),
        content in prop::collection::vec(any::<u8>(), 0..200),
    ) {
        let headed = [text(b"vrsn", "x"), bytes.clone()].concat();
        let markers = [&[1, 1][..], &base64(&[&[1, 1][..], &content].concat())].concat();
        assert_survives(&headed, &bytes, &bytes, &markers);
        assert_survives(&bytes, &headed, &bytes, &[&[2, 5][..], &bytes].concat());
    }

    #[test]
    fn damaged_files_never_panic(
        database in damaged(valid_database()),
        crate_data in damaged(crate_file(&["Music/a.mp3", "Music/b.mp3"])),
        markers in damaged(sample_markers()),
    ) {
        assert_survives(&database, &crate_data, &crate_data, &markers);
    }
}

// ---- Size ----

/// Run by hand in release: `cargo test --release -p om-library --test serato_import -- --ignored --nocapture`.
#[test]
#[ignore = "timing, not a check"]
fn time_a_large_library() {
    const TRACKS: usize = 20_000;
    let names: Vec<String> = (0..TRACKS).map(|i| format!("{i:05}.mp3")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let drive = Drive::with_files(&refs);
    let first = drive.music(refs[0]);
    write_mp3(&first, 400, &Tags::night_drive());
    save_tag(&first, &tag_of(TagType::Id3v2, &Tags::night_drive()));
    tag_id3(&first, &[("Serato Markers2", &sample_markers())]);
    for name in &refs[1..] {
        // Links, so the run needs no disk space for the audio.
        fs::hard_link(&first, drive.music(name)).unwrap();
    }
    let db = drive.dir.path().join("library.db");
    let lib = Library::open(db.to_str().unwrap(), OpenMode::ReadWrite, core_migrations()).unwrap();
    let start = std::time::Instant::now();
    drive.parse();
    let parsed = start.elapsed();
    let start = std::time::Instant::now();
    let report = import(&lib, &drive.folder());
    println!(
        "{TRACKS} tracks: parse {parsed:?}, whole import {:?}",
        start.elapsed()
    );
    assert_eq!(report.cues_imported, TRACKS * 3);
}

#[test]
fn generated_files_have_the_expected_rate() {
    let drive = Drive::with_files(&["b.aiff"]);
    write_aiff(&drive.music("b.aiff"));
    let file = common::reread(&drive.music("b.aiff"));
    assert_eq!(
        lofty::file::TaggedFile::properties(&file).sample_rate(),
        Some(RATE)
    );
}
