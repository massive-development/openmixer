import { interpolate } from '../clock';
import { formatBpm, formatTime } from '../format';
import type { DeckInfo } from '../ipc';
import type { DeckFrame, Snapshot } from '../packet';
import { BEATS_PER_BAR } from '../waveform/view';

/** Header BPM text from the track BPM scaled by what the deck sounds at (effective rate). */
export function effectiveBpmText(baseBpm: number | null | undefined, frame: DeckFrame | null | undefined): string {
  return baseBpm && frame ? formatBpm(baseBpm * frame.effectiveRate) : '--';
}

/** Seconds left at the rate the deck sounds at, including sync's temporary correction. */
export function remainingSeconds(deck: DeckFrame, snap: Snapshot, now: number): number {
  const left = (deck.length - interpolate(deck, snap, now)) / deck.fileRate;
  return deck.effectiveRate > 0 ? left / deck.effectiveRate : left;
}

/** Header remaining-time text. */
export function remainingText(deck: DeckFrame, snap: Snapshot, now: number): string {
  return `-${formatTime(remainingSeconds(deck, snap, now))}`;
}

/**
 * `bar.beat` under the playhead on the track's grid, counting from 1 like the waveform lanes;
 * `--` without a grid or before its first beat.
 */
export function barBeatText(
  deck: DeckFrame,
  snap: Snapshot,
  now: number,
  info: (Pick<DeckInfo, 'bpm' | 'firstBeatFrame'> & { beatsPerBar?: number }) | null | undefined,
): string {
  const bpm = info?.bpm ?? 0;
  const first = info?.firstBeatFrame ?? null;
  if (!(bpm > 0) || first === null || !(deck.fileRate > 0)) return '--';
  const beats = (interpolate(deck, snap, now) - first) / ((60 / bpm) * deck.fileRate);
  // A hair of slack, so a playhead snapped onto a beat does not read as the one before.
  const beat = Math.floor(beats + 1e-6);
  if (beat < 0) return '--';
  const perBar = info?.beatsPerBar && info.beatsPerBar > 0 ? info.beatsPerBar : BEATS_PER_BAR;
  return `${Math.floor(beat / perBar) + 1}.${(beat % perBar) + 1}`;
}
