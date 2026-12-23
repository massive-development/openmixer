# Serato import

`om-library`'s `SeratoImporter` reads a `_Serato_` folder, or the `database V2` file inside it, through the importer registry. It never writes to the folder or to an audio file. Written from prose descriptions only (ADR 0001).

## What is read

| Data | Where | Source |
| --- | --- | --- |
| Record layout (tag, length, UTF-16 big-endian text) | `serato_records.rs` | [1], [2] |
| Track path `pfil`, title `tsng`, artist `tart`, album `talb`, length `tlen`, BPM `tbpm` | `serato_database.rs` | [1], [2] |
| Key `tkey` | `serato_database.rs` | [2] |
| Date added `tadd`, `uadd` | `serato_database.rs` | [1] |
| Crate tracks `otrk` / `ptrk` | `serato_crates.rs` | [1], [2] |
| Nested crates (`Parent%%Child.crate`) | `serato_crates.rs` | [3] |
| Crate order (`neworder.pref`) | `serato_crates.rs` | [1] |
| Folder places and contents | `serato_folder.rs`, `serato_drive.rs` | [4], [5] |
| Tag containers: ID3 GEOB (MP3, AIFF), FLAC comment, MP4 atoms | `serato_tags.rs` | [6] |
| Cues and loops with name and colour (`Serato Markers2`) | `serato_markers.rs` | [7] |
| Track colour (`COLOR` entry in `Serato Markers2`: RGB) | `serato_markers.rs` | [7] |
| Beat grid (`Serato BeatGrid` tag: markers, beat counts between them, terminal BPM) | `serato_beatgrid.rs`, `serato_tags.rs` | [9] |
| First 5 cues and 9 loops (`Serato Markers_`), preferred over the above | `serato_markers.rs` | [8] |

1. <https://gist.github.com/emetselaar/5b5afdc9eb949a8ecc56ef33c82bac9d> (the text and tables; its code was not read)
2. <https://zenn.dev/ryok/articles/serato-dj-path-fixer-zenn> (the text and tables; its code was not read)
3. <https://mixgoat.com/guides/organize-serato-library-crates>, <https://vibesdj.io/dj-tools/serato-crate-reader>
4. <https://support.serato.com/hc/en-us/articles/204022904-What-is-in-the-Serato-folder>
5. <https://cratecleaner.com/guides/serato-folder-explained/>
6. <https://github.com/Holzhaus/serato-tags/blob/main/docs/fileformats.md>
7. <https://github.com/Holzhaus/serato-tags/blob/main/docs/serato_markers2.md>, and `writeup.md` beside it
8. <https://github.com/Holzhaus/serato-tags/blob/main/docs/serato_markers_.md>
9. <https://github.com/Holzhaus/serato-tags/blob/main/docs/serato_beatgrid.md>

Inferred, not described: `Serato Markers_` entries are numbered by their place (cues 0 to 4, then loops 0 to 8); black there means "no colour"; colours are opaque; an hour part may precede `MM:SS`; crates missing from `neworder.pref` follow the listed ones by name. For `Serato Markers2` `COLOR`, the entry is four bytes where the leading byte is ignored (usually zero) and the next three are RGB in that order; importing replaces any source alpha with opaque `0xFF`. For `Serato BeatGrid`, the first marker is treated as the downbeat, a non-terminal marker's tempo is `beats till next * 60 / seconds to next`, the terminal marker's BPM applies from it onward, the stored footer byte is ignored, and a marker position may be slightly negative; the count is capped at 10,000, the byte length must be exact, and unsorted, duplicate, NaN/inf or out-of-range values reject the tag (counted as an error).

## Which drive

Paths are stored without the drive. The folder's place gives it: the drive letter or network share on Windows, `/Volumes/<name>` on macOS, the folder above `Users/<name>/Music` for a system drive, otherwise the folder that holds `_Serato_`. Up to 64 listed files are then looked up; if a folder further up holds more of them, it is used instead. This covers a Music folder in an unusual place and Linux mounts. If none is found, the import goes on with the usual root and the report says so.

It cannot resolve a copied or backed-up `_Serato_` folder away from its drive, or files moved since Serato last saw them. Each drive has its own `_Serato_` folder, to be imported on its own.

## What is not read

- **Smart crates:** no usable description of the rules. They are counted in the report.
- **Ratings, genre, year, comment, play count:** no usable description of a field. A folder scan fills genre, year and comment from the audio file's own tags.
- **Cues in Ogg Vorbis, WAV and raw AAC:** [6] says Ogg differs, gives no layout for WAV, and puts AAC data in separate XML files. Such files are counted in the report.
- **Serato 4's `master.sqlite`:** not read. [5] says Serato 4 still writes `database V2` when it quits.

A crate with both tracks and subcrates becomes a folder whose first playlist has the crate's name, because a library folder cannot hold tracks.
