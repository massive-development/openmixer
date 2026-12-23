import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ReplyGuard, SearchScheduler, SEARCH_DEBOUNCE_MS } from './search';

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

test('typing waits for the debounce and only the last text runs', () => {
  const calls: string[] = [];
  const scheduler = new SearchScheduler(SEARCH_DEBOUNCE_MS, (text) => calls.push(text));
  scheduler.schedule('h');
  vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS - 1);
  scheduler.schedule('ho');
  scheduler.schedule('hou');
  vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS - 1);
  expect(calls).toEqual([]);
  expect(scheduler.pending).toBe(true);
  vi.advanceTimersByTime(1);
  expect(calls).toEqual(['hou']);
  expect(scheduler.pending).toBe(false);
});

test('flush cancels the waiting call and runs now, cancel drops it', () => {
  const calls: string[] = [];
  const scheduler = new SearchScheduler(SEARCH_DEBOUNCE_MS, (text) => calls.push(text));
  scheduler.schedule('a');
  scheduler.flush('ab');
  expect(calls).toEqual(['ab']);
  vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['ab']);

  scheduler.schedule('abc');
  scheduler.cancel();
  expect(scheduler.pending).toBe(false);
  vi.advanceTimersByTime(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['ab']);
});

test('an older reply is dropped once newer text invalidates it', () => {
  const guard = new ReplyGuard();
  const first = guard.next();
  const second = guard.next();
  expect(guard.accept(first)).toBe(false);
  expect(guard.accept(second)).toBe(true);
  guard.invalidate();
  expect(guard.accept(second)).toBe(false);
  const third = guard.next();
  expect(guard.accept(third)).toBe(true);
});
