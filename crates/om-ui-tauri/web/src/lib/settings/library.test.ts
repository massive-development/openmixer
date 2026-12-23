import { expect, test } from 'vitest';
import { canImport, importing, minutesOf, type LibrarySources } from './library';

test('an import runs while it reads or writes, and not before or after', () => {
  const at = (state: 'idle' | 'reading' | 'waitingForScan' | 'writing' | 'done' | 'failed') => importing({ state, line: '', problems: [] });
  expect([at('idle'), at('reading'), at('waitingForScan'), at('writing'), at('done'), at('failed')]).toEqual([false, true, true, true, false, false]);
});

test('imports stay offered without watchers, and only an in-memory library blocks them', () => {
  const sources = (over: Partial<LibrarySources>): LibrarySources => ({
    available: true,
    inMemory: false,
    folders: [],
    scanning: false,
    scan: '',
    importers: [],
    import: { state: 'idle', line: '', problems: [] },
    ...over,
  });
  // Watch service absent (`available` false) on a file-backed library: both import
  // buttons share `canImport`, so the import itself remains available.
  expect(canImport(sources({ available: false, inMemory: false }))).toBe(true);
  expect(canImport(sources({ available: true, inMemory: false }))).toBe(true);
  expect(canImport(sources({ available: false, inMemory: true }))).toBe(false);
});

test('only whole minutes are taken from the interval field', () => {
  expect(minutesOf(' 30 ')).toBe(30);
  expect(minutesOf('')).toBeNull();
  expect(minutesOf('2.5')).toBeNull();
  expect(minutesOf('soon')).toBeNull();
});
