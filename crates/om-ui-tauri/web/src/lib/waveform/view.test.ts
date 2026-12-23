import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import {
  EMERGENCY_ZOOM_PLAN,
  barStep,
  chooseZoomPlan,
  clampZoomStep,
  fallbackZoomPlan,
  firstLabelledBar,
  frameToX,
  markerInLane,
  laneRect,
  nearestZoomStep,
  pickLevel,
  sameZoomPlan,
  scrubFrame,
  seekValue,
  shouldDraw,
  viewScale,
  zoomLabel,
  zoomPlanFromStyle,
  zoomSeconds,
  zoomStepAfterWheel,
} from './view';

const fallbackFixture = JSON.parse(
  new TextDecoder().decode(
    readFileSync(new URL('../../../../../../fixtures/ui-bridge/waveform-fallback.json', import.meta.url)),
  ),
);

const levels = [
  { samplesPerPoint: 256, len: 44000 },
  { samplesPerPoint: 1024, len: 11000 },
  { samplesPerPoint: 4096, len: 2750 },
];

test('pickLevel chooses the coarsest level that still resolves a pixel', () => {
  expect(pickLevel(levels, 100)).toBe(0);
  expect(pickLevel(levels, 256)).toBe(0);
  expect(pickLevel(levels, 2000)).toBe(1);
  expect(pickLevel(levels, 50000)).toBe(2);
});
test('pickLevel on an empty list', () => {
  expect(pickLevel([], 500)).toBe(-1);
});

test('viewScale', () => {
  expect(viewScale(8, 44100, 1600)).toBeCloseTo(220.5);
});
test('viewScale_zero_width', () => {
  expect(viewScale(8, 44100, 0)).toBe(0);
  expect(viewScale(8, 44100, -4)).toBe(0);
});
test('viewScale without a sample rate', () => {
  expect(viewScale(8, 0, 1600)).toBe(0);
});

// The plan's cases, at the plan's 46 px spacing.
test('barStep', () => {
  expect(barStep(120, 46)).toBe(1);
  expect(barStep(46, 46)).toBe(1);
  expect(barStep(30, 46)).toBe(2);
  expect(barStep(5, 46)).toBe(16);
});

// om_ui::waveform::bar_label_step's own tests, at BAR_NUMBER_MIN_SPACING_PX (48).
test('barStep matches bar_label_step', () => {
  expect(barStep(200, 48)).toBe(1);
  expect(barStep(48, 48)).toBe(1);
  expect(barStep(40, 48)).toBe(2);
  expect(barStep(20, 48)).toBe(4);
  expect(barStep(11, 48)).toBe(8);
  for (const px of [3, 9, 17, 31, 47, 90]) {
    expect(barStep(px, 48) * px >= 48 || px >= 48).toBe(true);
  }
});
test('barStep stays finite for a zero or negative bar', () => {
  expect(barStep(0, 48)).toBe(1 << 20);
  expect(barStep(-40, 48)).toBe(2);
});

test('frameToX puts the playhead frame at the centre', () => {
  expect(frameToX(1000, 1000, 10, 800)).toBe(400);
  expect(frameToX(1100, 1000, 10, 800)).toBe(410);
  expect(frameToX(900, 1000, 10, 800)).toBe(390);
});

test('firstLabelledBar starts at a multiple of the step, never before bar 0', () => {
  // A bar is 1000 frames from frame 500.
  expect(firstLabelledBar(-10_000, 500, 1000, 1)).toBe(0);
  expect(firstLabelledBar(3600, 500, 1000, 1)).toBe(4);
  expect(firstLabelledBar(3600, 500, 1000, 4)).toBe(4);
  expect(firstLabelledBar(5600, 500, 1000, 4)).toBe(8);
});

test('zoom steps follow the plan: wheel up narrows, wheel down widens, clamps at both ends', () => {
  const fallback = {
    levels: [
      { seconds: 4, label: '4 s' },
      { seconds: 8, label: '8 s' },
      { seconds: 16, label: '16 s' },
      { seconds: 32, label: '32 s' },
    ],
    defaultStep: 1,
    source: 'seconds' as const,
  };
  expect(zoomStepAfterWheel(1, fallback, -1)).toBe(0);
  expect(zoomStepAfterWheel(0, fallback, -1)).toBe(0);
  expect(zoomStepAfterWheel(1, fallback, 1)).toBe(2);
  expect(zoomStepAfterWheel(3, fallback, 1)).toBe(3);
  expect(zoomStepAfterWheel(2, fallback, 0)).toBe(2);
  expect(zoomSeconds(fallback, 99)).toBe(32);
  expect(zoomLabel(fallback, 1)).toBe('8 s');
  expect(clampZoomStep(99, fallback)).toBe(3);

  const phrase = {
    levels: [
      { seconds: 7.5, label: '1/2 phrase' },
      { seconds: 15, label: '1 phrase' },
      { seconds: 30, label: '2 phrases' },
      { seconds: 60, label: '4 phrases' },
      { seconds: 120, label: '8 phrases' },
    ],
    defaultStep: 1,
    source: 'phrase' as const,
  };
  // Phrase levels beat bars beat fixed seconds; same-rank ties keep the earlier deck's plan.
  expect(chooseZoomPlan([fallback, phrase], fallback)).toBe(phrase);
  expect(chooseZoomPlan([fallback], fallback)).toBe(fallback);
  const bar = {
    levels: [
      { seconds: 1.875, label: '1 bar' },
      { seconds: 3.75, label: '2 bars' },
      { seconds: 7.5, label: '4 bars' },
      { seconds: 15, label: '8 bars' },
      { seconds: 30, label: '16 bars' },
    ],
    defaultStep: 2,
    source: 'bar' as const,
  };
  expect(chooseZoomPlan([bar, phrase], fallback)).toBe(phrase);
  expect(chooseZoomPlan([fallback, bar], fallback)).toBe(bar);
  expect(chooseZoomPlan([bar, fallback], fallback)).toBe(bar);
  const secondPhrase = { ...phrase, levels: phrase.levels.map((l) => ({ ...l, seconds: l.seconds * 2 })) };
  expect(chooseZoomPlan([phrase, secondPhrase], fallback)).toBe(phrase);
  expect(chooseZoomPlan([null, secondPhrase, phrase], fallback)).toBe(secondPhrase);
  // The chosen plan's span and label always come from the same plan.
  expect(zoomLabel(bar, 2)).toBe('4 bars');
  expect(zoomSeconds(bar, 2)).toBe(7.5);
  expect(zoomLabel(fallback, 1)).toBe('8 s');
  expect(nearestZoomStep(phrase, 31)).toBe(2);
  expect(sameZoomPlan(phrase, { ...phrase, levels: [...phrase.levels] })).toBe(true);
  expect(sameZoomPlan(phrase, bar)).toBe(false);
  expect(sameZoomPlan(phrase, { ...phrase, defaultStep: 2 })).toBe(false);
  expect(
    sameZoomPlan(phrase, {
      ...phrase,
      levels: phrase.levels.map((l, i) => (i === 1 ? { ...l, label: 'one phrase' } : l)),
    }),
  ).toBe(false);
});

test('a failed waveform style still supplies a local fixed-seconds zoom plan', () => {
  const plan = zoomPlanFromStyle(null);
  expect(plan).toEqual(fallbackZoomPlan());
  expect(plan).toEqual(fallbackFixture);
  expect(plan.source).toBe('seconds');
  expect(plan.defaultStep).toBe(1);
  expect(zoomSeconds(plan, 1)).toBe(8);
  expect(zoomLabel(plan, 0)).toBe('4 s');
  expect(zoomSeconds(EMERGENCY_ZOOM_PLAN, 3)).toBe(32);
  expect(zoomPlanFromStyle({ ...plan, levels: [] })).toEqual(plan);
  expect(zoomPlanFromStyle(plan)).toBe(plan);
});

test('shouldDraw caps the frame rate, with 2 ms of slack', () => {
  expect(shouldDraw(1000, 1000 - 14.7, 60)).toBe(true);
  expect(shouldDraw(1000, 1000 - 10, 60)).toBe(false);
  expect(shouldDraw(1000, 999, 0)).toBe(true);
});

test('seekValue is the fraction of the track', () => {
  expect(seekValue(500, 1000)).toBe(0.5);
  expect(seekValue(-5, 1000)).toBe(0);
  expect(seekValue(2000, 1000)).toBe(1);
  expect(seekValue(10, 0)).toBe(0);
});

test('scrubFrame moves the track against the drag and stays inside it', () => {
  // Dragging right by 10 device px at 100 frames per px pulls earlier audio under the playhead.
  expect(scrubFrame(5000, 10, 100, 10_000)).toBe(4000);
  expect(scrubFrame(5000, -10, 100, 10_000)).toBe(6000);
  expect(scrubFrame(500, 10, 100, 10_000)).toBe(0);
  expect(scrubFrame(9500, -10, 100, 10_000)).toBe(9999);
});

test('laneRect splits the height evenly with separators between lanes', () => {
  expect(laneRect(0, 2, 201, 1)).toEqual({ top: 0, height: 100 });
  expect(laneRect(1, 2, 201, 1)).toEqual({ top: 101, height: 100 });
  expect(laneRect(0, 1, 120, 1)).toEqual({ top: 0, height: 120 });
  expect(laneRect(0, 2, 1, 1)).toEqual({ top: 0, height: 0 });
  expect(laneRect(0, 0, 100, 1)).toEqual({ top: 0, height: 0 });
});

test('a marker is visible while any part of its line or tab reaches the lane', () => {
  expect(markerInLane(-13, 13, 800)).toBe(true);
  expect(markerInLane(-13.01, 13, 800)).toBe(false);
  expect(markerInLane(400, 13, 800)).toBe(true);
  expect(markerInLane(800, 13, 800)).toBe(true);
  expect(markerInLane(800.01, 13, 800)).toBe(false);
  expect(markerInLane(NaN, 13, 800)).toBe(false);
});
