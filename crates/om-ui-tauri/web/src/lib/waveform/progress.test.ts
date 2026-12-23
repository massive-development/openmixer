import { expect, test } from 'vitest';
import {
  clampCoverage,
  coveredFraction,
  showsPlaceholder,
  supportsProgress,
  WAVEFORM_PROGRESS_VERSION,
} from './progress';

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

test('progress contract version is enforced for snapshots', () => {
  expect(WAVEFORM_PROGRESS_VERSION).toBe(1);
  expect(supportsProgress(null)).toBe(true);
  const base = { state: 'partial' as const, coverage: 0.5, version: 1, attempt: 2, revision: 3 };
  expect(supportsProgress(base)).toBe(true);
  expect(supportsProgress({ ...base, version: 1 })).toBe(true);
  expect(supportsProgress({ ...base, state: 'complete', version: 1 })).toBe(true);
  expect(supportsProgress({ ...base, version: 2 })).toBe(false);
});
