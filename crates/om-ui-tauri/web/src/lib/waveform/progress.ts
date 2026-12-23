/** Pure semantics of the waveform progress contract reported in `DeckInfo.waveformProgress`. */
import type { WaveformProgress } from '../ipc';

/** Contract version matching `om_analysis::PARTIAL_WAVEFORM_VERSION`. */
export const WAVEFORM_PROGRESS_VERSION = 1;

/** Coverage clamped to 0..1; non-finite values mean nothing is shown. */
export function clampCoverage(coverage: number): number {
  return Number.isFinite(coverage) ? Math.min(Math.max(coverage, 0), 1) : 0;
}

/** Whether the lane draws the dim placeholder for missing audio (queued, decoding or partial). */
export function showsPlaceholder(progress: Progress | null | undefined): boolean {
  return progress?.state === 'pending' || progress?.state === 'partial';
}

/** Share of the track with real peaks: 1 once complete, else its clamped coverage. */
export function coveredFraction(progress: Progress | null | undefined): number {
  if (!progress) return 0;
  return progress.state === 'complete' ? 1 : clampCoverage(progress.coverage);
}

type Progress = Pick<WaveformProgress, 'state' | 'coverage'>;

/** Whether `next` is a snapshot this build understands (no progress is always understood). */
export function supportsProgress(progress: WaveformProgress | null | undefined): boolean {
  return !progress || progress.state === 'none' || progress.version === WAVEFORM_PROGRESS_VERSION;
}
