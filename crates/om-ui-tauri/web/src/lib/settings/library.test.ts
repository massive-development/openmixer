import { expect, test } from 'vitest';
import { importing, minutesOf } from './library';

test('an import runs while it reads or writes, and not before or after', () => {
  const at = (state: 'idle' | 'reading' | 'waitingForScan' | 'writing' | 'done' | 'failed') => importing({ state, line: '', problems: [] });
  expect([at('idle'), at('reading'), at('waitingForScan'), at('writing'), at('done'), at('failed')]).toEqual([false, true, true, true, false, false]);
});

test('only whole minutes are taken from the interval field', () => {
  expect(minutesOf(' 30 ')).toBe(30);
  expect(minutesOf('')).toBeNull();
  expect(minutesOf('2.5')).toBeNull();
  expect(minutesOf('soon')).toBeNull();
});
