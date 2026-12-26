import { expect, test } from 'vitest';
import { deckOf } from './selected';

const inside = (deck: string | null) =>
  ({ closest: () => (deck === null ? null : { getAttribute: () => deck }) }) as unknown as EventTarget;

test('a press inside a deck region picks that deck; anywhere else keeps the choice', () => {
  expect(deckOf(inside('1'))).toBe(1);
  expect(deckOf(inside(null))).toBeNull();
  expect(deckOf(null)).toBeNull();
  expect(deckOf({} as EventTarget)).toBeNull();
});
