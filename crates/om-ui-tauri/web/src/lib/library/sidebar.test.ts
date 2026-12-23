import { expect, test } from 'vitest';
import { nextLineIndex } from './sidebar';

test('sidebar arrow keys move between selectable rows and clamp at the ends', () => {
  expect(nextLineIndex(1, 4, 'ArrowDown')).toBe(2);
  expect(nextLineIndex(3, 4, 'ArrowDown')).toBe(3);
  expect(nextLineIndex(1, 4, 'ArrowUp')).toBe(0);
  expect(nextLineIndex(0, 4, 'ArrowUp')).toBe(0);
  expect(nextLineIndex(2, 4, 'Home')).toBe(0);
  expect(nextLineIndex(2, 4, 'End')).toBe(3);
});

test('other keys or an empty list do not move the sidebar focus', () => {
  expect(nextLineIndex(1, 4, 'Enter')).toBeNull();
  expect(nextLineIndex(0, 0, 'ArrowDown')).toBeNull();
  expect(nextLineIndex(-1, 4, 'ArrowDown')).toBeNull();
});
