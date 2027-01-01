import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';

/** Which sidebar line this is; headings (`playlists`, `folders`, `watches`) are not selectable. */
export type SidebarKind =
  | 'all'
  | 'history'
  | 'playlists'
  | 'folder'
  | 'playlist'
  | 'watches'
  | 'watch'
  | 'prep'
  | 'missing';

export interface SidebarLine {
  /** Position in the flattened tree; kept as the list key, not used for selection. */
  index: number;
  depth: number;
  kind: SidebarKind;
  label: string;
  playlistId: number;
  /** Watch-folder path; empty for other kinds. */
  path: string;
  selected: boolean;
  selectable: boolean;
}

export interface Column {
  id: number;
  title: string;
  sortable: boolean;
  /** Width in px; 0 shares what the fixed columns leave. */
  width: number;
  numeric: boolean;
  /** Hidden in windows narrower than this; 0 always shows. */
  minWindowW: number;
}

/** How well a row's track mixes with the reference deck: key and tempo, key only, or neither. */
export type MixLevel = 'strong' | 'key' | 'none';

export interface Row {
  row: number;
  trackId: number;
  /** One string per column of the view. */
  cells: string[];
  compatible: boolean;
  mix: MixLevel;
  selected: boolean;
  /** The deck the track is loaded on. */
  onDeck: number | null;
  /** Why the track would not load, in words. */
  error: string | null;
  /** Imported track colour as ARGB; null when the track has none. */
  colourArgb: number | null;
  /** Analysis progress `0..1` while queued or running; null otherwise. */
  preparing: number | null;
  /** The file is gone: the row can be located at a new path or removed. */
  missing: boolean;
}

export interface Naming {
  prompt: string;
  text: string;
}

export interface TrackAnalysis {
  title: string;
  artist: string;
  bpm: number | null;
  key: string;
  camelot: string;
  durationSec: number;
  analysed: boolean;
  prep: 'queued' | 'running' | 'failed' | null;
}

/** The analysis display: the prep queue's state and what is known of the first selected track. */
export interface Analysis {
  queued: number;
  running: number;
  failed: number;
  /** Mean progress of the running tracks, `0..1`. */
  progress: number;
  track: TrackAnalysis | null;
}

/** One recorded play in the history view. */
export interface HistoryEntry {
  playId: number;
  trackId: number;
  /** Unix milliseconds when the play was recorded. */
  playedMs: number;
  /** Deck recorded with the play, when known. */
  deck: number | null;
  title: string;
  artist: string;
  bpm: number | null;
  key: string;
  camelot: string;
  durationSec: number;
  /** Deck the track is loaded on now, if any. */
  onDeck: number | null;
  error: string | null;
}

/** The history view: one page of the newest plays, its offset, out of `total`, or the read error. */
export interface HistoryView {
  limit: number;
  /** Index of the first entry in this page within the whole history. */
  offset: number;
  total: number;
  entries: HistoryEntry[];
  /** Why the history could not be read; absent when it could. */
  error: string | null;
}

/** The selected track's full metadata for the detail pane. */
export interface TrackDetail {
  trackId: number;
  title: string;
  artist: string;
  album: string;
  genre: string;
  year: number;
  durationSec: number;
  bpm: number | null;
  key: string;
  camelot: string;
  rating: number;
  playCount: number;
  dateAddedMs: number;
  lastPlayedMs: number | null;
  comment: string;
  path: string;
  /** The track's file is gone. */
  missing: boolean;
}

/** Everything the browser shows, in one answer. */
export interface LibraryView {
  sidebar: SidebarLine[];
  columns: Column[];
  search: string;
  placeholder: string;
  naming: Naming | null;
  status: string;
  statusIsError: boolean;
  rowCount: number;
  selected: number[];
  /** Counts controller moves of the selection. */
  browsed: number;
  /** Column id and direction (true ascending) of the last header click. */
  sort: [number, boolean] | null;
  stemsAvailable: boolean;
  stemsInFlight: number;
  /** The index of `rows[0]`. */
  first: number;
  rows: Row[];
  analysis: Analysis;
  /** Present only while the History node is selected. */
  history: HistoryView | null;
  /** The selected track's metadata, when one is selected in the table. */
  detail: TrackDetail | null;
  /** Set when the library runs in memory because its file could not be used. */
  notice: string | null;
}

/** The rows to draw: `count` from `first`. */
export interface RowWindow {
  first: number;
  count: number;
}

/** What a key did in the browser. */
export type KeyOutcome = 'search' | 'moved' | 'activated' | 'edited' | 'ignored';

/** The name box's actions: start one, change its text, finish or drop it. */
export type NameAction = 'new-playlist' | 'new-folder' | 'rename' | 'text' | 'submit' | 'cancel';

type View = Promise<LibraryView>;

export const libraryView = (window: RowWindow): View => invoke('library_view', { window });
export const librarySearch = (text: string, window: RowWindow): View =>
  invoke('library_search', { text, window });
export const libraryClearSearch = (window: RowWindow): View => invoke('library_clear_search', { window });
export const librarySelectSidebar = (
  kind: SidebarKind,
  playlistId: number,
  path: string,
  window: RowWindow,
): View => invoke('library_select_sidebar', { kind, playlistId, path, window });
export const librarySort = (column: number, window: RowWindow): View => invoke('library_sort', { column, window });
export const librarySelectRow = (row: number, extend: boolean, window: RowWindow): View =>
  invoke('library_select_row', { row, extend, window });
export const libraryKey = (key: string, window: RowWindow): Promise<[KeyOutcome, LibraryView]> =>
  invoke('library_key', { key, window });
export const libraryActivate = (row: number, window: RowWindow): View => invoke('library_activate', { row, window });
export const libraryLoad = (deck: number, trackId: number, window: RowWindow): View =>
  invoke('library_load', { deck, trackId, window });
export const libraryHistoryLoad = (trackId: number, window: RowWindow): View =>
  invoke('library_history_load', { trackId, window });
export const libraryHistoryMore = (window: RowWindow): View => invoke('library_history_more', { window });
export const libraryHistoryNewer = (window: RowWindow): View => invoke('library_history_newer', { window });
export const libraryAnalyse = (window: RowWindow): View => invoke('library_analyse', { window });
export const libraryStems = (cancel: boolean, window: RowWindow): View => invoke('library_stems', { cancel, window });
export const libraryName = (action: NameAction, text: string | null, window: RowWindow): View =>
  invoke('library_name', { action, text, window });
export const libraryDeletePlaylist = (window: RowWindow): View => invoke('library_delete_playlist', { window });
export const libraryRemoveFromPlaylist = (window: RowWindow): View =>
  invoke('library_remove_from_playlist', { window });
export const libraryLocateTrack = (trackId: number, path: string, window: RowWindow): View =>
  invoke('library_locate_track', { trackId, path, window });
export const libraryRemoveTrack = (trackId: number, window: RowWindow): View =>
  invoke('library_remove_track', { trackId, window });
export const libraryDropOnPlaylist = (playlistId: number, trackId: number, window: RowWindow): View =>
  invoke('library_drop_on_playlist', { playlistId, trackId, window });
export const libraryDropPlaylist = (playlistId: number, folder: number | null, window: RowWindow): View =>
  invoke('library_drop_playlist', { playlistId, folder, window });
export const libraryDropOnRow = (source: number, target: number, window: RowWindow): View =>
  invoke('library_drop_on_row', { source, target, window });
export const libraryCopy = (): Promise<string> => invoke('library_copy');

/** A controller moved the selection. */
export function onLibraryBrowsed(cb: () => void): Promise<UnlistenFn> {
  return listen('library-browsed', () => cb());
}
