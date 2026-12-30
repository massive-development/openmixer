import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { LibraryBrowser, POLL_MS } from './browser.svelte';
import { libraryView, onLibraryBrowsed, type LibraryView } from './ipc';

vi.mock('./ipc', () => ({ libraryView: vi.fn(), onLibraryBrowsed: vi.fn(() => Promise.resolve(() => {})) }));

const view = { status: '3 tracks' } as LibraryView;
const poll = vi.mocked(libraryView);

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  poll.mockReset();
});

test('a reply slower than the poll still shows, and no request is stacked behind it', async () => {
  poll.mockImplementation(() => new Promise((done) => setTimeout(() => done(view), 3 * POLL_MS)));
  const browser = new LibraryBrowser();
  const stop = browser.start();
  await vi.advanceTimersByTimeAsync(3 * POLL_MS - 1);
  expect(poll).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(browser.view).toBe(view);
  stop();
});

test('a failed action stays on screen past the polls until an action succeeds', async () => {
  poll.mockResolvedValue(view);
  const browser = new LibraryBrowser();
  await browser.run(() => Promise.reject(new Error('disk is read-only')));
  await browser.refresh();
  expect(browser.failure).toContain('disk is read-only');
  expect(browser.problem).toBeNull();
  await browser.run(() => Promise.resolve(view));
  expect(browser.failure).toBeNull();
});

test('asks at once when a controller moves the selection, after any reply on its way', async () => {
  let browsed = (): void => {};
  vi.mocked(onLibraryBrowsed).mockImplementation((cb) => {
    browsed = cb;
    return Promise.resolve(() => {});
  });
  let answer = (_: LibraryView): void => {};
  poll.mockReset();
  poll.mockImplementation(() => new Promise((resolve) => (answer = resolve)));
  const browser = new LibraryBrowser();
  const stop = browser.start();
  browsed();
  browsed();
  expect(poll).toHaveBeenCalledTimes(1);
  answer(view);
  await vi.advanceTimersByTimeAsync(0);
  expect(browser.view).toBe(view);
  expect(poll).toHaveBeenCalledTimes(2);
  stop();
});
