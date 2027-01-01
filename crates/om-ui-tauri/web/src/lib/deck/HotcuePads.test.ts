import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import type { Controls, DeckInfo, StripInk } from '../ipc';
import HotcuePads from './HotcuePads.svelte';

const spec = (label: string) => ({
  id: '',
  min: 0,
  max: 1,
  default: 0,
  detent: null,
  kind: 'trigger' as const,
  label,
  law: { kind: 'linear' as const },
  ticks: [],
  snap: null,
  readout: null,
  options: [],
  writes: [],
});

const controls: Controls = {};
for (let i = 0; i < 3; i++) {
  controls[`deck0.hotcue${i}`] = spec(String(i + 1));
  controls[`deck0.hotcue${i}.clear`] = spec('');
}

const ink: StripInk = {
  well: '#0a0a09',
  sectionFill: '#ece8df',
  sectionFillAlpha: 0.06,
  sectionEdge: '#ece8df',
  sectionEdgeAlpha: 0.32,
  sectionLabel: '#ece8df',
  sectionLabelBg: '#0a0a09',
  sectionLabelSize: 11,
  sectionLabelGap: 3,
  sectionLabelMinWidthPx: 64,
  vocalRegion: '#b69cff',
  vocalRegionFillAlpha: 0.26,
  vocalRegionEdgeAlpha: 0.7,
  barNumberInset: 5,
  pending: '#8a8a8a',
  pendingAlpha: 0.35,
  body: '#e3a24f',
  highs: '#ffffff',
  highsAlpha: 0.55,
  playedShade: '#121211',
  playedShadeAlpha: 0.6,
  gridBar: '#ffffff',
  gridBarAlpha: 0.14,
  gridBeat: '#ffffff',
  gridBeatAlpha: 0.05,
  playhead: '#ff0000',
  playheadHalo: null,
  playheadHaloWidth: 1,
  playheadWidth: 2,
  cueGuide: '#e3a24f',
  cueGuideAlpha: 0.45,
  mainCue: '#ff9c78',
  cues: ['#ff98aa', '#ffd23f', '#4dd964'],
  textPrimary: '#ece8df',
  onAccent: '#121211',
  barNumberSize: 12,
  barNumberMinSpacingPx: 48,
  cueFlagWidth: 18,
  cueFlagHeight: 16,
};

const info = {
  title: 'Test',
  trackId: 1,
  artist: '',
  bpm: null,
  key: null,
  firstBeatFrame: null,
  beatsPerBar: 4,
  gridConfidence: null,
  gridLowConfidence: false,
  sampleRate: 44_100,
  numSamples: 130_000,
  spectral: false,
  levels: [],
  hotcues: [null, 44_100, 88_200],
  mainCue: null,
  cueSuggestions: [],
  hotcueMeta: [
    { colour: '#ff0000', label: 'Stale\nname' },
    { colour: '#28e214', label: ' Drop ' },
    { colour: null, label: 'Pulse' },
  ],
  sections: [],
  vocalRegions: [],
  zoom: { levels: [{ seconds: 8, label: '8 s' }], defaultStep: 0, source: 'seconds' },
  waveformProgress: { state: 'complete', coverage: 1, version: 1, attempt: 1, revision: 1 },
  fault: null,
  generation: 1,
  peaksGeneration: 1,
  titleText: 'Test',
  keyText: '--',
} as DeckInfo;

test('HotcuePads renders stored labels and colours only while a pad holds a cue', () => {
  const { body } = render(HotcuePads, {
    props: { deck: 0, controls, info, ink, loaded: true },
  });
  // Pad 1 is empty in the engine: its stale library label and colour are never shown or spoken.
  expect(body).not.toContain('Stale');
  expect(body).not.toContain('#ff0000');
  expect(body).toContain('aria-label="Deck A hot cue 1, empty"');
  expect(body).toContain('title="Set hot cue 1 at the playhead"');
  // Pad 2 is set: its stored green colour and collapsed label are shown and named.
  expect(body).toContain('Drop');
  expect(body).toContain('--tint: #28e214');
  expect(body).toContain('Deck A hot cue 2');
  // Pad 3 has no stored colour, so its palette slot tints it.
  expect(body).toContain('Pulse');
  expect(body).toContain('--tint: #4dd964');
  expect(body.indexOf('Drop')).toBeLessThan(body.indexOf('Pulse'));
});
