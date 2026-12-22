import { expect, test } from 'vitest';
import type { FxRack } from '../ipc';
import { onRight, partName, rackName, rackOrder, rackTint, startUnit, tempoLines, unitsOn, withRack } from './fx';

const unit = (name: string, enabled = false) => ({ name, enabled, enableKey: `${name}.enable`, tempo: '', knobs: [] });
const rack = (channel: number | null, on: number[] = []): FxRack => ({
  channel,
  units: ['Echo', 'Reverb', 'Gate'].map((name, i) => unit(name, on.includes(i))),
});
const channels = (racks: FxRack[]) => racks.map((r) => r.channel);

test('the racks mirror around the master', () => {
  expect(channels(rackOrder([null, 0, 1].map((c) => rack(c))))).toEqual([0, null, 1]);
  expect(channels(rackOrder([null, 0, 1, 2, 3].map((c) => rack(c))))).toEqual([2, 0, null, 1, 3]);
  expect([null, 0, 1].map((c) => onRight(rack(c)))).toEqual([false, false, true]);
});

test('an event replaces only the rack it reports on', () => {
  const before = [rack(null), rack(0), rack(1)];
  const after = withRack(before, rack(0, [1]));
  expect(channels(after)).toEqual([null, 0, 1]);
  expect(after[1].units[1].enabled).toBe(true);
  expect([after[0], after[2]]).toEqual([before[0], before[2]]);
  expect(channels(withRack([rack(null)], rack(3)))).toEqual([null, 3]);
});

test('units that are on are counted over every rack', () => {
  expect(unitsOn([rack(null), rack(0)])).toBe(0);
  expect(unitsOn([rack(null, [2]), rack(0, [0, 1])])).toBe(3);
});

test('a rack opens on its first running unit, else on its first', () => {
  expect(startUnit(rack(0))).toBe(0);
  expect(startUnit(rack(0, [2]))).toBe(2);
});

test('the tempo prints on two lines', () => {
  const echo = { ...unit('Echo'), tempo: '120.0 BPM    1 beat = 500 ms' };
  expect(tempoLines(echo)).toEqual(['120.0 BPM', '1 beat = 500 ms']);
});

test('a rack is named and coloured by its deck, the master by neither', () => {
  expect([rackName(rack(1)), rackTint(rack(1))]).toEqual(['Channel B', 'var(--om-accent-1)']);
  expect([rackName(rack(null)), rackTint(rack(null))]).toEqual(['Master', 'var(--om-text-primary)']);
  expect(partName(rack(0), unit('Echo'), 'Feedback')).toBe('Channel A Echo feedback');
});
