import { expect, test } from 'vitest';
import { filterTargets, groupTargets, pickTarget } from './targets';

const targets = [
  { id: 'deck.0.play', label: 'Deck 1 Play', group: 'Deck 1' },
  { id: 'deck.0.hotcue0', label: 'Deck 1 Hot cue 1', group: 'Deck 1 hot cues' },
  { id: 'mixer.ch0.eq.low', label: 'Channel 1 Low', group: 'Channel 1' },
];

test('a search needs every word, in the group, name or id', () => {
  expect(filterTargets(targets, '')).toEqual(targets);
  expect(filterTargets(targets, 'HOT  deck').map((t) => t.id)).toEqual(['deck.0.hotcue0']);
  expect(filterTargets(targets, 'eq.low').map((t) => t.id)).toEqual(['mixer.ch0.eq.low']);
  expect(filterTargets(targets, 'nothing')).toEqual([]);
});

test('groups keep the order of the list', () => {
  expect(groupTargets(targets).map((g) => [g.name, g.targets.length])).toEqual([
    ['Deck 1', 1],
    ['Deck 1 hot cues', 1],
    ['Channel 1', 1],
  ]);
});

test('a search keeps the chosen target while it shows, else takes the first', () => {
  expect(pickTarget(targets, 'mixer.ch0.eq.low')).toBe('mixer.ch0.eq.low');
  expect(pickTarget(targets, 'gone')).toBe('deck.0.play');
  expect(pickTarget([], 'deck.0.play')).toBe('');
});
