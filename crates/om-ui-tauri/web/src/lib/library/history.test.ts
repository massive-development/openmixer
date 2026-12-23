import { expect, test } from 'vitest';
import {
  bpmLabel,
  dateLabel,
  HISTORY_EMPTY,
  historySummary,
  keyLabel,
  LoadGate,
  PageGuard,
  playedLabel,
  ratingStars,
} from './history';

// The web tsconfig omits Node types; this test only needs TZ to exercise DST day boundaries.
declare const process: { env: { TZ?: string } };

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
  expect(historySummary(0)).toBe('No recent plays');
  expect(historySummary(1)).toBe('1 recent play');
  expect(historySummary(4)).toBe('4 recent plays');
  expect(historySummary(100)).toBe('100 recent plays');
  expect(historySummary(100, 50)).toBe('Showing 1-50 of 100 plays');
  expect(historySummary(105, 100)).toBe('Showing 1-100 of 105 plays');
  expect(historySummary(105, 5, 100)).toBe('Showing 101-105 of 105 plays');
  expect(HISTORY_EMPTY).toContain('No plays recorded yet');
});

test('yesterday follows the calendar day across DST transitions', () => {
  const previous = process.env.TZ;
  process.env.TZ = 'America/New_York';
  try {
    // 2026-11-01 is a 25-hour fall-back day in New York.
    const now = new Date(2026, 10, 2, 12, 0).getTime();
    const yesterday = new Date(2026, 10, 1, 23, 30).getTime();
    expect(playedLabel(yesterday, now)).toBe('Yesterday 23:30');
    expect(dateLabel(yesterday, now)).toBe('Yesterday');
    // 2026-03-08 is a 23-hour spring-forward day.
    const springNow = new Date(2026, 2, 9, 12, 0).getTime();
    const springYesterday = new Date(2026, 2, 8, 0, 15).getTime();
    expect(playedLabel(springYesterday, springNow)).toBe('Yesterday 00:15');
    expect(dateLabel(springYesterday, springNow)).toBe('Yesterday');
  } finally {
    process.env.TZ = previous;
  }
});

test('the load gate stops a double-click load but allows a later or different one', () => {
  let now = 1000;
  const gate = new LoadGate(500, () => now);
  expect(gate.allow(7)).toBe(true);
  now = 1100;
  expect(gate.allow(7)).toBe(false);
  now = 1200;
  expect(gate.allow(8)).toBe(true);
  now = 1800;
  expect(gate.allow(7)).toBe(true);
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

test('rapid Older/Newer clicks queue only one page request and disable the buttons', async () => {
  const busy: boolean[] = [];
  let calls = 0;
  let finish: (() => void) | null = null;
  const guard = new PageGuard((state) => busy.push(state));
  const request = (): Promise<void> => {
    calls++;
    return new Promise<void>((resolve) => {
      finish = resolve;
    });
  };
  const first = guard.run(request);
  const second = guard.run(request);
  expect(calls).toBe(1);
  expect(guard.busy).toBe(true);
  expect(busy).toEqual([true]);
  finish!();
  await first;
  await second;
  expect(guard.busy).toBe(false);
  expect(busy).toEqual([true, false]);
  await guard.run(async () => {
    calls++;
  });
  expect(calls).toBe(2);
});
