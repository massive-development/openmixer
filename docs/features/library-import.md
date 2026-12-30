# Rekordbox, Traktor and VirtualDJ import

`om-library` imports Rekordbox XML exports (`DJ_PLAYLISTS`), Traktor collections (`NML`) and
VirtualDJ databases (`VirtualDJ_Database`) through the importer registry. It never writes to the
source or to an audio file. Written from public prose descriptions, official format notes and
community samples only (ADR 0001).

## Shared storage and precedence

Beat grids and track colours use the shared import model:

- `ImportedBeatGrid` has one or more `ImportedBeatMarker`s in seconds (`start_sec`, `bpm`, optional
  1-based `beat_in_bar`) and a `beats_per_bar`. `import_grid.rs` converts it to the library's
  frame-based `BeatGridModel` at the track's sample rate (44100 when unknown; valid rates are
  finite 8 kHz to 384 kHz; a nonzero out-of-range rate refuses the grid with a report error). The
  first marker anchors the beat grid; later markers keep beats continuous, using `beat_in_bar`
  only to nudge a near beat onto its bar phase. Grid anchors may be slightly negative (a downbeat
  before the file starts) and are kept; BPM bounds are 10..=1000 inclusive, shared with
  `BeatGridModel`.
- The writer stores the grid as JSON in `tracks.beat_grid` and the colour as opaque ARGB
  (`0xFFRRGGBB`; 0 = none) in `tracks.colour_argb`. Migration 9 adds both columns with defaults;
  older databases open unchanged. An imported grid that cannot be built is counted in the report's
  errors with the track path instead of being dropped silently.
- **BPM rule:** `tracks.bpm` follows the stored grid's first tempo whenever a grid is stored
  (writer, insert, `set_colour_and_grid`, merge and scan refresh). A source's separate BPM tag
  (Rekordbox `AverageBpm`) only fills a row without a usable grid. Clearing a grid leaves BPM as it
  was.
- A stored library grid wins over automatic analysis. `LibraryServices::analysis_for`,
  `has_beat_grid` and `phrase_for` use it before the analysis cache; `apply_prep_results` keeps
  its BPM and still writes key, waveform and structure. Analysis still runs for the other
  analysers. `TrackAnalysis::analysed` treats a valid stored grid as satisfying tempo once a
  waveform exists, so imported-grid tracks are not re-requested for tempo alone; a missing waveform
  still queues analysis.
- Merge policy is the usual one: local data wins and imports fill gaps. An existing local colour
  or beat grid is kept; an absent one is filled, and the BPM column is then brought in line with
  whichever grid wins. Re-import is idempotent. A folder scan's row update leaves colour, grid and
  the stored grid's BPM untouched, including when the file content changes and analysis reruns.
- Background analysis discovery treats a stored grid as needing only the waveform/key: the prep
  queue selects tracks with no BPM or with a stored grid and no queue row, import completion
  queues them, and an ingest pass queues a grid track it refreshes. Analysis then keeps the grid
  and its BPM.

## Imported values and library safety

- BPM and key supplied by another program are marked in `tracks.imported_fields` (bits `IMPORTED_BPM`, `IMPORTED_KEY`); analysis only fills empty values and never replaces them, including after a content change from a tag edit. Rows that predate schema 14 are inferred from their unhashed state or stored grid.
- Import paths are spelled as the disk lists them (matched case-insensitively against the folder), so the same file is not listed twice after a folder scan on macOS or Windows.
- Moving or renaming a file keeps its row when the content hash matches and the old file is gone; tracks of an unplugged watched drive stay missing rather than being claimed by copies.
- Before upgrading a file library, migration writes `library.db.v<N>.bak` with `VACUUM INTO` (keep last two). Schema 14 marks imported values; schema 15 adds `COLLATE NOCASE` indexes for title, artist, album and genre so deep pages sort without a full sort.

## Rekordbox XML

| Data | Where | Source |
| --- | --- | --- |
| Track fields, path, `TEMPO` BPM fallback | `rekordbox_importer.rs` | existing fields; [1], [2] |
| Beat grid: `TEMPO` `Inizio` (seconds), `Bpm`, `Metro` (beats per bar), `Battito` (1-based beat in bar); several for tempo changes | `rekordbox_importer.rs` | [1], [2], [3] |
| Track colour: `Colour="0xRRGGBB"` | `rekordbox_importer.rs` | [1], [3] |

1. <https://cdn.rekordbox.com/files/20200410160904/xml_format_list.pdf> — official
   "XML file format for playlists sharing" (10 April 2020), cited through the prose transcription
   at <https://github.com/naari3/rekordbox-xml/blob/main/docs/data-structures.md> (text and
   tables only; its code was not used)
2. <https://getspektra.app/guides/rekordbox-xml> — prose field guide checked against Rekordbox
   7.2.18 (Colour as `0x` + RRGGBB, TEMPO beat-grid attributes, BeatGrid export preference)
3. <https://github.com/unohee/382095407d07c397aa3e70222094e4b0> — sample Rekordbox XML and NML
   (sample data only)

`AverageBpm` is kept as the track BPM only while no usable `TEMPO` grid exists; once a grid is
built, its first `Bpm` becomes `tracks.bpm` (see the BPM rule above).

## Traktor `collection.nml`

| Data | Where | Source |
| --- | --- | --- |
| Grid markers: `CUE_V2 TYPE="4"` at `START` ms; optional child `GRID BPM`, else entry `TEMPO BPM` | `traktor_grid.rs` | [4], [5], [6] |
| Beat grid anchor is beat 1; further `TYPE="4"` markers are tempo changes; negative `START` anchors are kept | `traktor_grid.rs` | [4], [5], [6] |

4. <https://github.com/toddkeebs/traktor-cue-cleanup> — README prose format notes (the script was
   not opened): `TYPE="4"` is the real beat-grid marker, with a `GRID BPM` child; `START` is
   milliseconds
5. <https://mixgoat.com/guides/traktor-library-files-explained> — prose description of
   `collection.nml` entries, `TEMPO` and `CUE_V2` grid markers
6. <https://lexicondj.com/manual/import-traktor> — prose mapping of Traktor beat markers as
   beatgrid markers (with or without a hot-cue slot)

Traktor's track colour (`INFO COLOR`) is not imported: sources show a small palette index (for
example `COLOR="1"`) rather than RGB, and no public prose table mapping the indices to colours was
found; the importer does not guess.

## VirtualDJ `database.xml`

| Data | Where | Source |
| --- | --- | --- |
| Track colour: `Infos UserColor` decimal ARGB | `virtualdj_importer.rs` | [7], [8] |
| Grid anchors: `Poi Type="beatgrid"` at `Pos` seconds; optional `Bpm`, else `Scan Bpm` (or `Tags Bpm`) converted from seconds per beat | `virtualdj_importer.rs` | [7], [8], [9] |

7. <https://virtualdj.com/wiki/VDJ_database.html> — official VDJPedia database structure, attribute
   lists and the BPM conversion (`Bpm = 1 / Scan->Bpm * 60`)
8. <https://mixgoat.com/guides/how-to-back-up-virtualdj-library> — prose guide: `Poi Type=beatgrid`
   is the grid anchor; `Infos` carries the track data
9. <https://github.com/monomadic/virtualdj-api-reference/blob/master/docs/Application%20Internals.md>
   — prose example of a `beatgrid` POI with `Pos` and `Bpm`, and decimal ARGB colour

Inferred, not described: `Infos UserColor` uses the same decimal ARGB encoding as POI `Color`
(the wiki names the attribute but not its encoding; values such as `4294901760` are `0xFFFF0000`);
a `beatgrid` POI's `Bpm` attribute is displayed BPM, unlike `Scan Bpm` (seconds per beat), because
published examples show `Bpm="128.000000"` beside `Scan Bpm="0.468750"`. Missing `Pos` is treated
like a cue's missing `Pos` (0); an unusable position drops the anchor. When a grid POI omits `Bpm`,
the importer falls back to `Scan Bpm`, then `Tags Bpm` (the same order as track BPM); negative
anchors are kept.

## Not read

- **iTunes:** the plist has no beat-grid or track-colour field in the data read here.
- **Engine DJ:** see [engine-import.md](engine-import.md); no cleared description of its
  beat-grid blob was found, and the format has no track colour.
- **Serato:** beat grids and track colours are read from the documented `Serato BeatGrid` and
  `Serato Markers2` tags; see [serato-import.md](serato-import.md).
- **Traktor track colour:** palette index with no public mapping (above).
- **Rekordbox Multiple `TEMPO` meters:** the first valid `Metro` sets beats per bar for the track;
  later meter changes are not modelled because the library grid has one beats-per-bar value.

## Clean-room record

Only public prose, official format documentation and sample files were used, as cited above and in
[serato-import.md](serato-import.md) and [engine-import.md](engine-import.md). No other DJ
application's or library's source code was read or copied.

Incidental exposure during research: web search result snippets surfaced source or notes from
other projects (`kLOsk/dub` format notes, `mixxxdj/mixxx` `traktorfeature.cpp`, `bvandrc/serato-tools`,
`chrisle/serato-connect`, `serato-tools` PyPI). A format-notes document from `kLOsk/dub`
(`docs/spec/LIBRARY-FORMATS.md`) was fetched while searching; it is prose, no code from that
project was opened or used, and its unique claims were not relied on (the formats here come from
the cited sources and fixtures). No source file of another DJ application or conversion library
was opened or copied.

## Analysis results, loudness and replaced files

- Schema 16 adds `tracks.loudness_lufs` and `tracks.true_peak_dbtp`. The built-in `loudness` analyser measures EBU R128 integrated loudness and true peak with `ebur128` (mono analysis is metered as duplicated stereo channels so auto gain matches stereo playback); `apply_prep_results` writes them through a narrow DAO update.
- Analysis results are keyed by the file hash captured when the job started. If the row's non-empty `content_hash` differs when results arrive (the file was replaced while analysis ran), `apply_prep_results` returns `PrepOutcome::Stale`, writes nothing, and the prep queue puts the row back at the front of the queue so the new content is analysed.
- User grid corrections (`deck.<d>.grid.x2`, `grid.half`, `grid.downbeat`, `grid.nudge.back`, `grid.nudge.forward`, `grid.meter`) on a loaded track are persisted to `tracks.beat_grid` (marked manual) and `tracks.bpm`; the stored grid wins over analysis on the next load and clears the analysed low-confidence mark.
- The Library settings `autoGain` preference (schema 15, off by default) applies `om_analysis::auto_gain_db`: toward -14 LUFS, never past -1 dBTP, bounded to ±12 dB, as the deck channel trim on track load.
