import { expect, test } from 'vitest';
import type { WaveformProgress } from '../ipc';
import {
  acceptedProgress,
  clampCoverage,
  coveredFraction,
  effectiveProgress,
  keepsPeaksWhileFetching,
  neutralProgress,
  showsPendingRemainder,
  showsPlaceholder,
  supportsProgress,
  uploadedCoverage,
  WAVEFORM_PROGRESS_VERSION,
} from './progress';

const full = (over: Partial<WaveformProgress> = {}): WaveformProgress => ({
  state: 'partial',
  coverage: 0.5,
  version: WAVEFORM_PROGRESS_VERSION,
  attempt: 2,
  revision: 3,
  ...over,
});

test('placeholder shows only while pending or partial', () => {
  expect(showsPlaceholder({ state: 'pending', coverage: 0 })).toBe(true);
  expect(showsPlaceholder({ state: 'partial', coverage: 0.4 })).toBe(true);
  expect(showsPlaceholder({ state: 'complete', coverage: 1 })).toBe(false);
  expect(showsPlaceholder({ state: 'failed', coverage: 0 })).toBe(false);
  expect(showsPlaceholder({ state: 'none', coverage: 0 })).toBe(false);
  expect(showsPlaceholder(null)).toBe(false);
});

test('covered fraction clamps partial coverage and treats completion as full', () => {
  expect(coveredFraction({ state: 'pending', coverage: 0 })).toBe(0);
  expect(coveredFraction({ state: 'partial', coverage: 0.35 })).toBe(0.35);
  expect(coveredFraction({ state: 'partial', coverage: 3 })).toBe(1);
  expect(coveredFraction({ state: 'partial', coverage: -1 })).toBe(0);
  expect(coveredFraction({ state: 'complete', coverage: 0.2 })).toBe(1);
  expect(coveredFraction({ state: 'failed', coverage: 0 })).toBe(0);
  expect(coveredFraction(null)).toBe(0);
  expect(clampCoverage(Number.NaN)).toBe(0);
  expect(clampCoverage(Number.POSITIVE_INFINITY)).toBe(0);
});

test('progress contract version is enforced for snapshots and consumers', () => {
  expect(WAVEFORM_PROGRESS_VERSION).toBe(1);
  expect(supportsProgress(null)).toBe(true);
  expect(supportsProgress(full())).toBe(true);
  expect(supportsProgress(full({ version: 2 }))).toBe(false);
  expect(effectiveProgress(full({ version: 2 }))).toBeNull();
  expect(effectiveProgress(full({ state: 'pending', version: 2 }))).toBeNull();
  expect(effectiveProgress(full({ state: 'none', version: 0 }))).toBeNull();
  expect(effectiveProgress(full())).not.toBeNull();
  expect(acceptedProgress(full({ version: 2 }))).toEqual(neutralProgress());
  expect(acceptedProgress(full({ state: 'pending', version: 0 }))).toEqual(neutralProgress());
  expect(acceptedProgress(full({ state: 'pending', coverage: 0, version: 1 })).state).toBe('pending');
});

test('a complete deck keeps the remainder pending until its full peaks have arrived', () => {
  const complete = full({ state: 'complete', coverage: 1 });
  expect(showsPendingRemainder(complete, 0.4, true)).toBe(true);
  expect(showsPendingRemainder(complete, 1, true)).toBe(false);
  expect(showsPendingRemainder(complete, 0, false)).toBe(false);
  expect(showsPendingRemainder(full({ state: 'partial', coverage: 0.4 }), 0.4, true)).toBe(true);
  expect(showsPendingRemainder(full({ state: 'pending', coverage: 0 }), 0, false)).toBe(true);
  expect(showsPendingRemainder(full({ state: 'failed', coverage: 0 }), 0, false)).toBe(false);
  expect(showsPendingRemainder(full({ version: 2, state: 'pending' }), 0, false)).toBe(false);
});

test('kept peaks cover partial growth, completion fetches and legacy fill-in only', () => {
  // Normal partial -> partial and partial -> complete on the same track/attempt.
  expect(keepsPeaksWhileFetching(true, true, 'partial', 'partial', true)).toBe(true);
  expect(keepsPeaksWhileFetching(true, true, 'partial', 'complete', true)).toBe(true);
  // A legacy silhouette (complete) filling in on its format-3 rebuild has a new attempt.
  expect(keepsPeaksWhileFetching(true, false, 'complete', 'partial', true)).toBe(true);
  // Anything else clears: new track, failed, missing levels.
  expect(keepsPeaksWhileFetching(false, false, 'partial', 'complete', true)).toBe(false);
  expect(keepsPeaksWhileFetching(true, true, 'failed', 'pending', true)).toBe(false);
  expect(keepsPeaksWhileFetching(true, true, 'partial', 'partial', false)).toBe(false);
  expect(keepsPeaksWhileFetching(true, false, 'complete', 'partial', false)).toBe(false);
});

test('uploaded coverage never exceeds the texture base level or claimed progress', () => {
  const levels = [{ samplesPerPoint: 128, len: 100 }];
  expect(uploadedCoverage(1, levels, true, 128 * 100)).toBe(1);
  expect(uploadedCoverage(0.6, levels, true, 128 * 250)).toBeCloseTo(0.4);
  expect(uploadedCoverage(0.3, levels, true, 128 * 250)).toBeCloseTo(0.3);
  expect(uploadedCoverage(0.8, levels, false, 128 * 250)).toBeCloseTo(0.8);
  expect(uploadedCoverage(0.8, [{ samplesPerPoint: 0, len: 100 }], true, 12800)).toBeCloseTo(0.8);
  expect(uploadedCoverage(0.8, [], true, 12800)).toBeCloseTo(0.8);
});
