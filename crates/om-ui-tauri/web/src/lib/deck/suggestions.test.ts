import { render } from 'svelte/server';
import { describe, expect, test } from 'vitest';
import type { DeckInfo } from '../ipc';
import CueSuggestion from './CueSuggestion.svelte';
import { nextSuggestion, suggestionTicks } from './suggestions';

const info = {
  trackId: 7,
  sampleRate: 1000,
  numSamples: 200_000,
  hotcues: [5_000, null],
  cueSuggestions: [65_000, 100_000, 130_000],
} as DeckInfo;

describe('suggested cues', () => {
  test('shows the first waiting one with its time and how many follow', () => {
    expect(nextSuggestion(info)).toEqual({ trackId: 7, frame: 65_000, time: '01:05.0', more: 2, hasPad: true });
  });

  test('shows nothing without suggestions, a library track or a sample rate', () => {
    expect(nextSuggestion(null)).toBeNull();
    expect(nextSuggestion({ ...info, cueSuggestions: [] })).toBeNull();
    expect(nextSuggestion({ ...info, trackId: null })).toBeNull();
    expect(nextSuggestion({ ...info, sampleRate: 0 })).toBeNull();
  });

  test('places a mark for each one on the overview', () => {
    expect(suggestionTicks({ ...info, cueSuggestions: [50_000, 300_000] })).toEqual(['25%']);
    expect(suggestionTicks(null)).toEqual([]);
  });

  test('the row names the deck and time on both answers', () => {
    const { body } = render(CueSuggestion, { props: { deck: 1, info } });
    expect(body).toContain('aria-label="Add Deck B suggested cue at 01:05.0"');
    expect(body).toContain('aria-label="Dismiss Deck B suggested cue at 01:05.0"');
    expect(body).toContain('+2');
  });

  test('a full pad bank disables adding but not dismissing', () => {
    const full = { ...info, hotcues: [1, 2] };
    const { body } = render(CueSuggestion, { props: { deck: 0, info: full } });
    expect(body.match(/disabled(=""|\s)/g)?.length).toBe(1);
    expect(body).toContain('All eight pads are full');
  });

  test('renders nothing when there is nothing to answer', () => {
    const { body } = render(CueSuggestion, { props: { deck: 0, info: null } });
    expect(body).not.toContain('suggestion');
  });
});
