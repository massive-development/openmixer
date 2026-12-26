// The deck's suggested cues (#316) as the pads drawer and the overview show them.
import { formatTime } from '../format';
import type { DeckInfo } from '../ipc';

export interface SuggestionView {
  trackId: number;
  frame: number;
  time: string;
  /** How many more wait behind this one. */
  more: number;
  /** False while all eight pads hold a cue. */
  hasPad: boolean;
}

/** The first waiting suggestion, or null when there is none to answer. */
export function nextSuggestion(info: DeckInfo | null): SuggestionView | null {
  const frame = info?.cueSuggestions?.[0];
  if (!info || frame === undefined || info.trackId === null || !(info.sampleRate > 0)) return null;
  return {
    trackId: info.trackId,
    frame,
    time: formatTime(frame / info.sampleRate),
    more: info.cueSuggestions.length - 1,
    hasPad: info.hotcues.some((cue) => cue === null),
  };
}

/** Where each suggestion sits on the overview, as a CSS percentage. */
export function suggestionTicks(info: DeckInfo | null): string[] {
  if (!info || !(info.numSamples > 0)) return [];
  return (info.cueSuggestions ?? [])
    .filter((frame) => frame >= 0 && frame <= info.numSamples)
    .map((frame) => `${(frame / info.numSamples) * 100}%`);
}
