import { interpolate } from '../clock';
import { formatBpm, formatTime } from '../format';
import type { DeckFrame, Snapshot } from '../packet';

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
