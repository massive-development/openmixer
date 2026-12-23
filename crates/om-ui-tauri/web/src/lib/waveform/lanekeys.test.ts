import { expect, test } from 'vitest';
import type { ZoomPlan } from '../ipc';
import { laneKey, type LaneKeyState } from './lanekeys';
import { EMERGENCY_ZOOM_PLAN, zoomStepAfterWheel } from './view';

const RATE = 48_000;
// 120 BPM: a beat is half a second.
const BEAT = RATE / 2;
const zoom: ZoomPlan = {
  levels: [
    { seconds: 4, label: '4 s' },
    { seconds: 8, label: '8 s' },
    { seconds: 16, label: '16 s' },
    { seconds: 32, label: '32 s' },
  ],
  defaultStep: 1,
  source: 'seconds',
};
const gridded: LaneKeyState = {
  frame: 10 * RATE,
  length: 60 * RATE,
  sampleRate: RATE,
  bpm: 120,
  firstBeatFrame: 1_000,
  zoom,
  zoomStep: 1,
};
const plain: LaneKeyState = { ...gridded, bpm: null, firstBeatFrame: null };

test('arrows move one beat on a grid, four with Shift', () => {
  expect(laneKey('ArrowRight', false, gridded)).toEqual({ kind: 'seek', frame: 10 * RATE + BEAT });
  expect(laneKey('ArrowLeft', false, gridded)).toEqual({ kind: 'seek', frame: 10 * RATE - BEAT });
  expect(laneKey('ArrowRight', true, gridded)).toEqual({ kind: 'seek', frame: 10 * RATE + 4 * BEAT });
  expect(laneKey('ArrowLeft', true, gridded)).toEqual({ kind: 'seek', frame: 10 * RATE - 4 * BEAT });
});

test('without a grid the arrows move half a second, two with Shift', () => {
  expect(laneKey('ArrowRight', false, plain)).toEqual({ kind: 'seek', frame: 10.5 * RATE });
  expect(laneKey('ArrowLeft', true, plain)).toEqual({ kind: 'seek', frame: 8 * RATE });
  // A tempo without beat 0 is no grid.
  expect(laneKey('ArrowRight', false, { ...gridded, firstBeatFrame: null })).toEqual({ kind: 'seek', frame: 10.5 * RATE });
  expect(laneKey('ArrowRight', false, { ...gridded, bpm: 0 })).toEqual({ kind: 'seek', frame: 10.5 * RATE });
});

test('a seek stays inside the track, as the scrub does', () => {
  expect(laneKey('ArrowLeft', true, { ...plain, frame: RATE })).toEqual({ kind: 'seek', frame: 0 });
  expect(laneKey('ArrowRight', true, { ...plain, frame: 59.5 * RATE })).toEqual({ kind: 'seek', frame: 60 * RATE - 1 });
  expect(laneKey('Home', false, gridded)).toEqual({ kind: 'seek', frame: 0 });
  expect(laneKey('End', false, gridded)).toEqual({ kind: 'seek', frame: 60 * RATE - 1 });
});

test('without a track nothing seeks', () => {
  const empty = { ...plain, length: 0, frame: 0 };
  for (const key of ['ArrowLeft', 'ArrowRight', 'Home', 'End']) expect(laneKey(key, false, empty)).toBeNull();
  expect(laneKey('ArrowRight', false, { ...plain, sampleRate: 0 })).toBeNull();
});

test('plus and minus zoom one level and stop at the ends; 0 resets to the plan default', () => {
  expect(laneKey('+', true, gridded)).toEqual({ kind: 'zoom', step: 0 });
  expect(laneKey('=', false, gridded)).toEqual({ kind: 'zoom', step: 0 });
  expect(laneKey('-', false, gridded)).toEqual({ kind: 'zoom', step: 2 });
  expect(laneKey('+', false, { ...gridded, zoomStep: 0 })).toEqual({ kind: 'zoom', step: 0 });
  expect(laneKey('-', false, { ...gridded, zoomStep: 3 })).toEqual({ kind: 'zoom', step: 3 });
  expect(laneKey('0', false, { ...gridded, zoomStep: 3 })).toEqual({ kind: 'zoom', step: zoom.defaultStep });
  expect(laneKey('-', false, { ...gridded, zoomStep: 1 })).toEqual({
    kind: 'zoom',
    step: zoomStepAfterWheel(1, zoom, -1),
  });
  // Zoom needs no track.
  expect(laneKey('-', false, { ...plain, length: 0 })).toEqual({ kind: 'zoom', step: 2 });
});

test('a failed style fallback plan keeps seeking and zooming usable', () => {
  const state: LaneKeyState = { ...plain, zoom: EMERGENCY_ZOOM_PLAN, zoomStep: 1 };
  expect(laneKey('ArrowLeft', false, state)).toEqual({ kind: 'seek', frame: state.frame - 0.5 * RATE });
  expect(laneKey('ArrowRight', true, state)).toEqual({ kind: 'seek', frame: state.frame + 2 * RATE });
  expect(laneKey('Home', false, state)).toEqual({ kind: 'seek', frame: 0 });
  expect(laneKey('End', false, state)).toEqual({ kind: 'seek', frame: state.length - 1 });
  expect(laneKey('+', false, state)).toEqual({ kind: 'zoom', step: 0 });
  expect(laneKey('-', false, state)).toEqual({ kind: 'zoom', step: 2 });
  expect(laneKey('0', false, { ...state, zoomStep: 3 })).toEqual({ kind: 'zoom', step: 1 });
});

test('every other key is left alone, so Tab moves on', () => {
  for (const key of ['Tab', 'Enter', ' ', 'ArrowUp', 'ArrowDown', 'PageUp', 'a', '1']) {
    expect(laneKey(key, false, gridded)).toBeNull();
  }
});
