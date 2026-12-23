import { expect, test } from 'vitest';
import {
  placeholderGeometry,
  placeholderSegments,
  PLACEHOLDER_DIM,
  PLACEHOLDER_HEIGHT_SHARE,
} from './placeholder';

test('placeholder geometry shares the stripe phase and minimum half height', () => {
  const geo = placeholderGeometry(80, 2, 1, 0.75);
  expect(geo.period).toBe(16);
  expect(geo.stripe).toBe(8);
  expect(geo.half).toBeCloseTo((80 / 2) * PLACEHOLDER_HEIGHT_SHARE);
  const thin = placeholderGeometry(4, 1, 1, 0.75);
  expect(thin.half).toBe(0.75);
  expect(PLACEHOLDER_DIM).toBeLessThan(1);
});

test('segments cover lit and dim stripes on one global phase as coverage advances', () => {
  const first = placeholderSegments(0, 20, 8, 4);
  expect(first).toEqual([
    { x: 0, width: 4, factor: 1 },
    { x: 4, width: 4, factor: PLACEHOLDER_DIM },
    { x: 8, width: 4, factor: 1 },
    { x: 12, width: 4, factor: PLACEHOLDER_DIM },
    { x: 16, width: 4, factor: 1 },
  ]);
  // Starting mid-stripe clips both the lit part and the gap on the same grid.
  const clipped = placeholderSegments(5, 16, 8, 4);
  expect(clipped).toEqual([
    { x: 5, width: 3, factor: PLACEHOLDER_DIM },
    { x: 8, width: 4, factor: 1 },
    { x: 12, width: 4, factor: PLACEHOLDER_DIM },
  ]);
  expect(placeholderSegments(20, 20, 8, 4)).toEqual([]);
});
