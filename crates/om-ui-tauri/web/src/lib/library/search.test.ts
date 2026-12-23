import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ReplyGuard, SearchScheduler, SearchSession, SEARCH_DEBOUNCE_MS } from './search';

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

test('leaving the search box does not flush ahead of a row click', async () => {
  const calls: string[] = [];
  const busy: boolean[] = [];
  const session = new SearchSession(
    SEARCH_DEBOUNCE_MS,
    async (text) => {
      calls.push(text);
    },
    () => {},
    (value) => busy.push(value),
  );
  session.type('a');
  session.blur();
  expect(calls).toEqual([]);
  expect(session.isBusy).toBe(true);
  await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['a']);
  expect(session.isBusy).toBe(false);
  expect(busy).toEqual([true, false]);
});

test('Enter commits at once and cancels the debounce timer', async () => {
  const calls: string[] = [];
  const session = new SearchSession(
    SEARCH_DEBOUNCE_MS,
    async (text) => {
      calls.push(text);
    },
    () => {},
    () => {},
  );
  session.type('h');
  session.commit('house');
  expect(calls).toEqual(['house']);
  await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['house']);
  expect(session.isBusy).toBe(false);
});

test('old replies stay stale while newer typing is pending', async () => {
  const calls: string[] = [];
  let finishOld: (() => void) | null = null;
  const session = new SearchSession(
    SEARCH_DEBOUNCE_MS,
    (text) =>
      new Promise<void>((resolve) => {
        calls.push(text);
        if (text === 'a') finishOld = resolve;
        else resolve();
      }),
    () => {},
    () => {},
  );
  session.type('a');
  await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['a']);
  session.type('ab');
  finishOld!();
  await Promise.resolve();
  await Promise.resolve();
  expect(session.isBusy).toBe(true);
  await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
  expect(calls).toEqual(['a', 'ab']);
  expect(session.isBusy).toBe(false);
});

test('dispose cancels the timer and invalidates in-flight replies on unmount', async () => {
  const calls: string[] = [];
  let invalidated = 0;
  const session = new SearchSession(
    SEARCH_DEBOUNCE_MS,
    async (text) => {
      calls.push(text);
    },
    () => {
      invalidated++;
    },
    () => {},
  );
  session.type('unmounted');
  session.dispose();
  expect(invalidated).toBeGreaterThan(0);
  expect(session.isBusy).toBe(false);
  await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS * 2);
  expect(calls).toEqual([]);
});
