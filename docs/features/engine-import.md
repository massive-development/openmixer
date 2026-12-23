# Engine DJ import

`om-library`'s `EngineImporter` reads an `Engine Library` folder through the importer registry. The `Database2` folder or the `m.db` file inside it can be chosen instead. It never writes to the folder or to an audio file. Written from prose descriptions only (ADR 0001).

## What is read

| Data | Where | Source |
| --- | --- | --- |
| Folder places, `Database2/m.db` | `engine_folder.rs` | [1], [2] |
| Version 1 kept `m.db` directly in `Engine Library` | `engine_folder.rs` | [3] |
| Schema version and database id: `Information` | `engine_database.rs` | [4]; the id also [3] |
| Path: `Track.path`, relative to `Engine Library` | `engine_paths.rs` | [5], and the example in [4] |
| `Track.title`, `artist`, `album`, `genre`, `comment`, `year` | `engine_tracks.rs` | [4] |
| Length in seconds: `Track.length` | `engine_tracks.rs` | [4] |
| BPM: `Track.bpmAnalyzed`, else `Track.bpm` | `engine_tracks.rs` | [4] |
| Rating: `Track.rating`, 0 to 100, 20 points a star | `engine_tracks.rs` | [6] |
| Streaming tracks (skipped): `Track.streamingSource` | `engine_tracks.rs` | [4] |
| Playlist tree: `Playlist.title`, `parentListId` (0 = top), `nextListId` | `engine_playlists.rs` | [4], [7], [8] |
| Playlist tracks: `PlaylistEntity.listId`, `trackId`, `nextEntityId` | `engine_playlists.rs` | [4], [7] |
| Which database a playlist entry means: `PlaylistEntity.databaseUuid` | `engine_tracks.rs` | [4], [9]; empty and `0` [3] |
| A track's lasting identity: `Track.originDatabaseUuid`, `originTrackId` | `engine_tracks.rs` | [10] (its spelling differs), [4] |

1. <https://support.enginedj.com/support/solutions/articles/69000815206-engine-dj-fixing-and-preventing-engine-library-corruption>
2. <https://community.enginedj.com/t/reorganising-the-library/61245>
3. <https://community.enginedj.com/t/confirmed-engine-upgrade-database-to-2-0-issues/35440/26>
4. <https://gitlab.com/uoziod/enginius/-/blob/main/docs/ENGINE_DB_SCHEMA.md> (a document with tables and text, by someone who examined their own database; its code blocks and the project's code were not used)
5. <https://community.enginedj.com/t/confirmed-engine-upgrade-database-to-2-0-issues/35440?page=2>
6. <https://discuss.lexicondj.com/t/map-lexicon-field-to-engine-dj-rating/2754> (the text; the linked script was not opened)
7. <https://community.enginedj.com/t/library-on-multiple-drives-how-to-merge-some/63956>
8. <https://community.enginedj.com/t/70166/14>, also at <https://palinuro.me/posts/2026/08/engine-dj-5.0.0-drops-playlists-on-export-investigation-and-sql-fix/> (the text only; its SQL and code blocks were not used; describes schema 3.0.2)
9. <https://community.enginedj.com/t/omg-ive-just-realised-why-the-engine-dj-software-cant-relocate-tracks-easily/44787/8>
10. <https://support.enginedj.com/support/solutions/articles/69000834165-engine-dj-v3-0-support-for-third-party-database-tools> (the maker's own page; its query examples were not used)

Where sources disagree: [4] calls the rating "0-5" and [6] measured 0 to 100. [6] is used, because it describes an experiment; if [4] were right, ratings would be missing, not wrong. [4] says paths start at `Database2`, but its example and [5] say `Engine Library`; see below.

Inferred, not described: an entry is looked up by origin first and by `Track.id` only when it names this database (its own id, empty, or `0`); rows of a broken order list, including a loop, are kept but counted as damaged.

## Versions

Schemas 3.0.1 [4] and 3.0.2 [8] are described. Any other schema in major versions 2 or 3 is read when it has the needed tables and columns, and refused with the name of the missing one otherwise. Major version 4 and later, and schema major version 1, are refused; a version 1 library with a loose `m.db` gets its own message. A missing optional column is an empty field.

## Reading safely

Engine DJ may be running, and even a read-only SQLite connection can create or recover files beside the database. So `engine_snapshot.rs` reads `m.db`, `m.db-wal` and `m.db-journal` as plain files, copies them to a private temporary folder, and opens the copy. SQLite merges the log there, so the last changes are included. If a size or time changed during the copy it starts over, making at most three attempts in all (the first and two restarts), then asks the user to close Engine DJ. The copy is deleted afterwards. It needs as much temporary space as the database, up to a limit of 2 GiB.

The database is untrusted: only ordinary tables and stored columns are read (no views, virtual tables or computed columns). Caps: 500,000 tracks, 20,000 playlists, 2,000,000 playlist entries (entries of an unknown playlist are skipped at once), 64 KiB strings, and 32 levels of playlists. Playlists below the depth cap are counted and reported separately. A damaged table keeps the rows before the damage. Problems are counted in the report.

## Paths

Paths are relative and usually start with `../`. If more of up to 64 listed files are found from `Database2` than from `Engine Library`, `Database2` is used. If none is found, the import goes on from `Engine Library` and the report says so. The chosen folder's `.` and `..` are resolved first, so its drive and the climb guard agree. A path that is absolute or climbs above the drive is skipped, as is a path component ending in a space or dot or that Windows would read as `.` or `..`. The drive is the drive letter or network share on Windows, `/Volumes/<name>` on macOS, the mount folder on Linux, otherwise the system root.

Each drive has its own database, to be imported on its own. Playlist entries for tracks on another drive are counted as skipped. A library folder that was moved, copied elsewhere, or reached through a symbolic link gives wrong paths.

## What is not read

- **Hot cues and loops** (`quickCues`, `loops`): the only descriptions found are program code, or the Mixxx wiki, which is not cleared for use. The report says how many tracks have such data. Only the length of the column is checked (SQL `length()`); its bytes are neither copied nor decompressed.
- **Beat grids:** the only descriptions found are program code, or the Mixxx wiki, which is not cleared for use. No usable prose description of the encoding was found, so beat grids are not read even though the library now stores them ([library-import.md](library-import.md)).
- **Track colours:** no source names a track colour column in the engine database.
- **Key:** `Track.key` is a number, and no usable description says which key each number means.
- **Date added, last played:** no source gives the unit of these columns.
- **Play count:** no clear description. History (`hm.db`) is not read.
- **Smart playlists:** no description of the rules. They are counted in the report.
- **Streaming tracks:** they have no local file. They are counted as skipped. A `streamingSource` that cannot be read (not text, not UTF-8, or too long) is skipped too and counted as an error, because it could belong to a streaming track.

A playlist with both tracks and playlists in it becomes a folder whose first playlist has its name, because a library folder cannot hold tracks.
