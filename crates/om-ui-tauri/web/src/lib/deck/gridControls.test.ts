import { expect, test } from 'vitest';
import type { ControlSpec, Controls } from '../ipc';
import { gridActions, lowConfidenceNote, meterSpec } from './gridControls';

const spec = (label: string): ControlSpec => ({
  id: `deck.0.${label}`,
  min: 0,
  max: 1,
  default: 0,
  detent: null,
  kind: 'trigger',
  label,
  law: { kind: 'linear' },
  ticks: [],
  snap: null,
  readout: null,
  options: [],
});

const controls = (): Controls => ({
  'deck0.grid.x2': spec('Double'),
  'deck0.grid.nudge.back': spec('Back'),
  'deck0.grid.meter': {
    ...spec('Meter'),
    kind: 'choice',
    min: 3,
    max: 7,
    default: 4,
    options: [
      { value: 3, label: '3/4', hint: '3 beats per bar' },
      { value: 4, label: '4/4', hint: '4 beats per bar' },
    ],
  },
  'deck1.grid.half': spec('Half'),
});

test('grid actions are listed per deck and skip keys the shell does not expose', () => {
  expect(gridActions(controls(), 0).map((a) => a.key)).toEqual(['deck0.grid.x2', 'deck0.grid.nudge.back']);
  expect(gridActions(controls(), 1).map((a) => a.key)).toEqual(['deck1.grid.half']);
  expect(gridActions({}, 0)).toEqual([]);
});

test('the meter choice comes from the shell control spec', () => {
  const meter = meterSpec(controls(), 0);
  expect(meter?.kind).toBe('choice');
  expect(meter?.options.map((o) => o.label)).toEqual(['3/4', '4/4']);
  expect(meterSpec(controls(), 1)).toBeNull();
});

test('low confidence produces a check-the-grid note only when marked', () => {
  expect(lowConfidenceNote({ gridLowConfidence: false, gridConfidence: 0.9 })).toBeNull();
  expect(lowConfidenceNote({ gridLowConfidence: true, gridConfidence: 0.24 })).toBe('Low grid confidence (24%) — check the grid');
  expect(lowConfidenceNote({ gridLowConfidence: true, gridConfidence: null })).toBe('Check beat grid');
});
