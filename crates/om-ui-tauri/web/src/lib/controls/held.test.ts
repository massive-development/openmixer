import { expect, test } from 'vitest';
import { PressHold } from './held';

function recorder(): { held: PressHold<number>; log: string[] } {
  const log: string[] = [];
  const held = new PressHold<number>(
    (k) => log.push(`down ${k}`),
    (k) => log.push(`up ${k}`),
  );
  return { held, log };
}

test('a press is sent once and released once', () => {
  const { held, log } = recorder();
  held.press(1);
  held.press(1);
  held.release(1);
  held.release();
  expect(log).toEqual(['down 1', 'up 1']);
});

test('a second press releases the first, and a stale release does nothing', () => {
  const { held, log } = recorder();
  held.press(1);
  held.press(2);
  held.release(1);
  held.release();
  expect(log).toEqual(['down 1', 'up 1', 'down 2', 'up 2']);
});
