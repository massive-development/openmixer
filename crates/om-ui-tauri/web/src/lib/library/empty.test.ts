import { expect, test } from 'vitest';
import { emptyText } from './empty';

test('an empty library is not a failed search', () => {
  expect(emptyText('all', '')).toBe('Your library is empty. Add a music folder in Settings → Library.');
  expect(emptyText(undefined, '  ')).toContain('library is empty');
  expect(emptyText('all', 'daft')).toBe('No tracks match “daft”');
});

test('other sources say what is empty', () => {
  expect(emptyText('playlist', '')).toBe('This playlist is empty.');
  expect(emptyText('prep', '')).toBe('The prep queue is empty.');
  expect(emptyText('watch', '')).toContain('watch folders');
  expect(emptyText('folder', 'x')).toContain('Folders hold playlists');
});
