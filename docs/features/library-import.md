# Rekordbox, Traktor and VirtualDJ import

`om-library` imports Rekordbox XML exports (`DJ_PLAYLISTS`), Traktor collections (`NML`) and
VirtualDJ databases (`VirtualDJ_Database`) through the importer registry. It never writes to the
source or to an audio file. Written from public prose descriptions, official format notes and
community samples only (ADR 0001).

## Shared storage and precedence

Beat grids and track colours use the shared import model:

- `ImportedBeatGrid` has one or more `ImportedBeatMarker`s in seconds (`start_sec`, `bpm`, optional
  1-based `beat_in_bar`) and a `beats_per_bar`. `import_grid.rs` converts it to the library's
  frame-based `BeatGridModel` at the track's sample rate (44100 when unknown). The first marker
  anchors the beat grid; later markers keep beats continuous, using `beat_in_bar` only to nudge a
  near beat onto its bar phase.
- The writer stores the grid as JSON in `tracks.beat_grid` and the colour as ARGB in
  `tracks.colour_argb` (0 = none). Migration 9 adds both columns with defaults; older databases
  open unchanged.
- A stored library grid wins over automatic analysis. `LibraryServices::analysis_for`,
  `has_beat_grid` and `phrase_for` use it before the analysis cache; `apply_prep_results` keeps
  its BPM and still writes key, waveform and structure. Analysis still runs for the other
  analysers.
- Merge policy is the usual one: local data wins and imports fill gaps. An existing local colour
  or beat grid is kept; an absent one is filled. Re-import is idempotent. A folder scan's row
  update leaves colour and grid untouched.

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

## Traktor `collection.nml`

| Data | Where | Source |
| --- | --- | --- |
| Grid markers: `CUE_V2 TYPE="4"` at `START` ms; optional child `GRID BPM`, else entry `TEMPO BPM` | `traktor_grid.rs` | [4], [5], [6] |
| Beat grid anchor is beat 1; further `TYPE="4"` markers are tempo changes | `traktor_grid.rs` | [4], [5], [6] |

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
| Grid anchors: `Poi Type="beatgrid"` at `Pos` seconds; optional `Bpm`, else `Scan Bpm` converted from seconds per beat | `virtualdj_importer.rs` | [7], [8], [9] |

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
like a cue's missing `Pos` (0); an unusable position drops the anchor.

## Not read

- **iTunes:** the plist has no beat-grid or track-colour field in the data read here.
- **Engine DJ:** see [engine-import.md](engine-import.md); no public prose description of its
  beat-grid blob or a track-colour column was found, so neither is read.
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
project was opened or used, and its unique claims were not relied on. No source file of another
DJ application or conversion library was opened.
