import { expect, test } from 'vitest';
import {
  placeholderGeometry,
  placeholderStripes,
  PLACEHOLDER_DIM,
  PLACEHOLDER_HEIGHT_SHARE,
} from './placeholder';

test('placeholder geometry shares the stripe phase and minimum half height', () => {
  const geo = placeholderGeometry(80, 2, 1, 0.75);
  expect(geo.period).toBe(16);
  expect(geo.stripe).toBe(8);
  expect(geo.half).toBeCloseTo(80 / 2 * PLACEHOLDER_HEIGHT_SHARE);
  const thin = placeholderGeometry(4, 1, 1, 0.75);
  expect(thin.half).toBe(0.75);
  expect(PLACEHOLDER_DIM).toBeLessThan(1);
});

test('stripes keep one global phase as coverage advances', () => {
  const first = placeholderStripes(0, 32, 8, 4);
  expect(first).toEqual([{ x: 0, width: 4 }, { x: 8, width: 4 }, { x: 16, width: 4 }, { x: 24, width: 4 }]);
  // Starting mid-stripe clips only the clipped part, keeping the same grid positions.
  const clipped = placeholderStripes(5, 20, 8, 4);
  expect(clipped).toEqual([{ x: 8, width: 4 }, { x: 16, width: 4 }]);
  expect(placeholderStripes(20, 20, 8, 4)).toEqual([]);
});
