import { invoke } from '@tauri-apps/api/core';
import type { View } from './devices';

/** The stored scan preferences. */
export interface LibraryPrefs {
  scanOnStart: boolean;
  scanIntervalMinutes: number;
  maxIntervalMinutes: number;
  autoGain: boolean;
}

export type LibraryPrefsChange =
  | { field: 'scanOnStart'; value: boolean }
  | { field: 'scanIntervalMinutes'; value: number }
  | { field: 'autoGain'; value: boolean };

/** Where the last import stands; `line` says it in words. */
export interface ImportState {
  state: 'idle' | 'reading' | 'waitingForScan' | 'writing' | 'done' | 'failed';
  line: string;
  /** The first few entries that did not come over, and why. */
  problems: string[];
}

/** Where the library's tracks come from. */
export interface LibrarySources {
  /** False when there is no watch service; gates folder and scan controls only, never the import. */
  available: boolean;
  /** True only for a library running in memory; the sole case that blocks importing. */
  inMemory: boolean;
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
  | { field: 'import'; value: string }
  | { field: 'reanalyseGrids' };

export const libraryPrefs = (): Promise<LibraryPrefs> => invoke('library_prefs');

/** Applies one edit (stored and clamped on the main thread, then an interval edit pushed to the
 * running library); the preferences afterwards. */
export const libraryPrefsChange = async (change: LibraryPrefsChange): Promise<LibraryPrefs> => {
  const prefs = await invoke<LibraryPrefs>('library_prefs_change', { change });
  if (change.field === 'scanIntervalMinutes') {
    await invoke('library_apply_scan_interval', { minutes: prefs.scanIntervalMinutes });
  }
  return prefs;
};

export const librarySources = (): Promise<View<LibrarySources>> => invoke('library_sources');

export const librarySourcesChange = (change: LibrarySourcesChange): Promise<View<LibrarySources>> =>
  invoke('library_sources_change', { change });

/** Whether importing is offered: a file-backed library takes the background merge even when
 * its watch service is absent (`available` gates scans and folders, not imports); only an
 * in-memory library blocks it. */
export const canImport = (sources: Pick<LibrarySources, 'inMemory'>): boolean => !sources.inMemory;

/** Whether an import runs, so that a second one cannot start. */
export const importing = (state: ImportState): boolean =>
  state.state === 'reading' || state.state === 'waitingForScan' || state.state === 'writing';

/** The minutes typed, or null for what is not a whole number of minutes (Rust clamps the range). */
export function minutesOf(text: string): number | null {
  const minutes = Number(text.trim());
  return text.trim() !== '' && Number.isInteger(minutes) ? minutes : null;
}
