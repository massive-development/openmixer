/** Pure semantics of the waveform progress contract reported in `DeckInfo.waveformProgress`. */
import type { WaveformProgress } from '../ipc';

/** Contract version matching `om_analysis::PARTIAL_WAVEFORM_VERSION`. */
export const WAVEFORM_PROGRESS_VERSION = 1;

/** Coverage clamped to 0..1; non-finite values mean nothing is shown. */
export function clampCoverage(coverage: number): number {
  return Number.isFinite(coverage) ? Math.min(Math.max(coverage, 0), 1) : 0;
}

type Progress = Pick<WaveformProgress, 'state' | 'coverage'>;

/** Whether `next` is a snapshot this build understands (no progress is always understood). */
export function supportsProgress(progress: WaveformProgress | null | undefined): boolean {
  return !progress || progress.state === 'none' || progress.version === WAVEFORM_PROGRESS_VERSION;
}

/**
 * The progress this build may act on. A snapshot with another contract version is treated as
 * unknown (no placeholder, no coverage, no partial semantics) until a version this build supports.
 */
export function effectiveProgress(progress: WaveformProgress | null | undefined): WaveformProgress | null {
  if (!progress || progress.state === 'none') return null;
  return supportsProgress(progress) ? progress : null;
}

/** Whether a deck with unknown progress should be normalised to the neutral none snapshot. */
export function acceptedProgress(progress: WaveformProgress | null | undefined): WaveformProgress {
  if (
    !progress ||
    progress.state === 'none' ||
    progress.version === WAVEFORM_PROGRESS_VERSION
  ) {
    return progress ?? neutralProgress();
  }
  return neutralProgress();
}

/** The state a deck reports before any analysis or after an unsupported snapshot. */
export function neutralProgress(): WaveformProgress {
  return { state: 'none', coverage: 0, version: WAVEFORM_PROGRESS_VERSION, attempt: 0, revision: 0 };
}

/** Whether the lane draws the dim placeholder for missing audio (queued, decoding or partial). */
export function showsPlaceholder(progress: Progress | null | undefined): boolean {
  return progress?.state === 'pending' || progress?.state === 'partial';
}

/**
 * Whether the drawn remainder is a placeholder: pending/partial always, and a complete deck still
 * showing an older prefix while its full peaks fetch is in flight.
 */
export function showsPendingRemainder(
  progress: WaveformProgress | null | undefined,
  coverage: number,
  hasPeaks: boolean,
): boolean {
  const p = effectiveProgress(progress);
  if (!p) return false;
  if (showsPlaceholder(p)) return true;
  return p.state === 'complete' && hasPeaks && clampCoverage(coverage) < 1;
}

/**
 * Whether existing peaks stay drawn while the next generation is fetched. Kept for partial growth,
 * for a completion fetch, and for a legacy silhouette filling in on its format-3 rebuild; anything
 * else clears immediately so another track's peaks are never shown.
 */
export function keepsPeaksWhileFetching(
  sameTrack: boolean,
  sameSource: boolean,
  previousState: string | null | undefined,
  nextState: string | null | undefined,
  hasPeaks: boolean,
): boolean {
  if (!hasPeaks) return false;
  return (
    (sameSource && nextState === 'partial' && previousState === 'partial') ||
    (sameTrack && nextState === 'complete' && previousState === 'partial') ||
    (sameTrack && nextState === 'partial' && previousState === 'complete')
  );
}

/** Share of the track with real peaks: 1 once complete, else its clamped coverage. */
export function coveredFraction(progress: Progress | null | undefined): number {
  if (!progress) return 0;
  return progress.state === 'complete' ? 1 : clampCoverage(progress.coverage);
}

/** A packed peak level's extent; enough to bound uploaded audio by the level layout. */
export interface PeakSpan {
  len: number;
  samplesPerPoint: number;
}

/**
 * Coverage the uploaded texture actually holds: never more than the progress claims, and never
 * past the end of the base level in the texture (a kept prefix during a fetch).
 */
export function uploadedCoverage(
  coverage: number,
  levels: readonly PeakSpan[],
  hasPeaks: boolean,
  numSamples: number,
): number {
  const claimed = clampCoverage(coverage);
  const base = levels[0];
  if (!hasPeaks || !base || !(numSamples > 0) || !(base.samplesPerPoint > 0)) return claimed;
  const uploaded = Math.min(1, Math.max(0, (base.len * base.samplesPerPoint) / numSamples));
  return Math.min(claimed, uploaded);
}
