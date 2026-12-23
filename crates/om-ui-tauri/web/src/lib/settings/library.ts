import { invoke } from '@tauri-apps/api/core';
import type { View } from './devices';

/** The stored scan preferences. */
export interface LibraryPrefs {
  scanOnStart: boolean;
  scanIntervalMinutes: number;
  maxIntervalMinutes: number;
}

export type LibraryPrefsChange = { field: 'scanOnStart'; value: boolean } | { field: 'scanIntervalMinutes'; value: number };

/** Where the last import stands; `line` says it in words. */
export interface ImportState {
  state: 'idle' | 'reading' | 'waitingForScan' | 'writing' | 'done' | 'failed';
  line: string;
  /** The first few entries that did not come over, and why. */
  problems: string[];
}

/** Where the library's tracks come from. */
export interface LibrarySources {
  /** False for a library without a file, which has no watch folders. */
  available: boolean;
  folders: string[];
  scanning: boolean;
  /** What the last scan found; empty before the first one ends. */
  scan: string;
  /** The programs whose libraries can be imported. */
  importers: string[];
  import: ImportState;
}

export type LibrarySourcesChange =
  | { field: 'addFolder'; value: string }
  | { field: 'removeFolder'; value: string }
  | { field: 'rescan' }
  | { field: 'import'; value: string };

export const libraryPrefs = (): Promise<LibraryPrefs> => invoke('library_prefs');

/** Applies one edit (stored, clamped, pushed to the running library); the preferences afterwards. */
export const libraryPrefsChange = (change: LibraryPrefsChange): Promise<LibraryPrefs> => invoke('library_prefs_change', { change });

export const librarySources = (): Promise<View<LibrarySources>> => invoke('library_sources');

export const librarySourcesChange = (change: LibrarySourcesChange): Promise<View<LibrarySources>> =>
  invoke('library_sources_change', { change });

/** Whether an import runs, so that a second one cannot start. */
export const importing = (state: ImportState): boolean =>
  state.state === 'reading' || state.state === 'waitingForScan' || state.state === 'writing';

/** The minutes typed, or null for what is not a whole number of minutes (Rust clamps the range). */
export function minutesOf(text: string): number | null {
  const minutes = Number(text.trim());
  return text.trim() !== '' && Number.isInteger(minutes) ? minutes : null;
}
