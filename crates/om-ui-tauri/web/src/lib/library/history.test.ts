import { expect, test } from 'vitest';
import {
  bpmLabel,
  dateLabel,
  HISTORY_EMPTY,
  historySummary,
  keyLabel,
  playedLabel,
  ratingStars,
} from './history';

const local = (y: number, m: number, d: number, h = 0, min = 0): number => new Date(y, m - 1, d, h, min).getTime();

test('a play reads as today, yesterday or a dated clock', () => {
  const now = local(2026, 12, 23, 12, 0);
  expect(playedLabel(local(2026, 12, 23, 10, 42), now)).toBe('Today 10:42');
  expect(playedLabel(local(2026, 12, 22, 18, 5), now)).toBe('Yesterday 18:05');
  const older = playedLabel(local(2026, 12, 20, 9, 7), now);
  expect(older).toContain('09:07');
  expect(older).not.toContain('Today');
  expect(playedLabel(0, now)).toBe('—');
});

test('a date label keeps today and yesterday in words', () => {
  const now = local(2026, 12, 23, 12, 0);
  expect(dateLabel(local(2026, 12, 23, 1, 0), now)).toBe('Today');
  expect(dateLabel(local(2026, 12, 22, 23, 0), now)).toBe('Yesterday');
  expect(dateLabel(null, now)).toBe('—');
});

test('the history count is in words', () => {
  expect(historySummary(0, 100)).toBe('No recent plays');
  expect(historySummary(1, 100)).toBe('1 recent play');
  expect(historySummary(4, 100)).toBe('4 recent plays');
  expect(historySummary(100, 100)).toBe('Latest 100 plays');
  expect(HISTORY_EMPTY).toContain('No plays recorded yet');
});

test('metadata labels fall back to a dash and ratings speak their value', () => {
  expect(bpmLabel(null)).toBe('—');
  expect(bpmLabel(0)).toBe('—');
  expect(bpmLabel(124.04)).toBe('124.0');
  expect(keyLabel('8A', 'Am')).toBe('8A');
  expect(keyLabel('', 'Am')).toBe('Am');
  expect(keyLabel(' ', '')).toBe('—');
  expect(ratingStars(3)).toEqual({ glyph: '★★★☆☆', label: '3 of 5 stars' });
  expect(ratingStars(9).glyph).toBe('★★★★★');
});
