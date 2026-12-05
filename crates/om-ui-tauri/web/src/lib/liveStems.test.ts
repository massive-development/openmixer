import { expect, test } from 'vitest';
import type { LiveDeck, LiveFacts, LiveReason, Stem, StemsState } from './ipc';
import {
  canLoadStems,
  deckStatus,
  liveChip,
  liveLine,
  queuedText,
  reasonText,
  stemLabel,
  stemSpoken,
  type Part,
} from './liveStems';

const stem = (queued: Partial<Stem['queued']> = {}, muted = false): Stem => ({
  name: 'Drums',
  muted,
  soloed: false,
  volume: 1,
  filter: 0,
  level: 0,
  queued: { mute: null, solo: null, volume: false, filter: false, allOn: false, ...queued },
});

const deck = (live: Partial<LiveDeck>, rest: Partial<StemsState> = {}): StemsState => ({
  deck: 0,
  live: false,
  liveStems: { state: 'idle', reason: null, readyInMs: null, gapMs: null, ...live },
  cached: false,
  canPrepare: true,
  label: 'None',
  preparing: null,
  note: null,
  loaderNote: null,
  stems: [],
  maxVolume: 1.5,
  filterDetent: 0.06,
  ...rest,
});

const text = (parts: Part[]): string => parts.map((p) => p.text).join('');
const numbers = (parts: Part[]): string[] => parts.filter((p) => p.mono).map((p) => p.text);

test('each live state has its status words', () => {
  const starting = deckStatus(deck({ state: 'starting' }), true);
  expect(text(starting.parts)).toBe('Checking how fast stems run on this computer…');
  expect(starting.progress).toBe('running');

  const separating = deckStatus(deck({ state: 'separating', readyInMs: 1200, gapMs: 1600 }, { live: true }), true);
  expect(text(separating.parts)).toBe('Splitting stems · ready in 1.2 s');
  expect(numbers(separating.parts)).toEqual(['1.2 s']);
  expect(separating.progress).toBeCloseTo(0.25);

  const late = deckStatus(deck({ state: 'separating' }, { live: true }), true);
  expect(text(late.parts)).toBe('Splitting stems');
  expect(late.progress).toBe('running');

  const ready = deckStatus(deck({ state: 'ready' }, { live: true }), true);
  expect(text(ready.parts)).toBe('Playing from live stems');
  expect(ready.progress).toBeNull();

  const unavailable = deckStatus(deck({ state: 'unavailable', reason: 'tooSlow' }), true);
  expect(text(unavailable.parts)).toBe(
    "This computer can't split stems fast enough to play live. Prepare stems in advance instead.",
  );
});

test('prepared stems keep their own words', () => {
  expect(text(deckStatus(deck({ state: 'off' }, { live: true }), true).parts)).toBe('Playing from stems');
  expect(text(deckStatus(deck({ state: 'unavailable', reason: 'failed' }, { cached: true }), true).parts)).toBe(
    'Stems are ready. Load them to play from stems.',
  );
  expect(text(deckStatus(deck({ state: 'off' }), true).parts)).toBe('No stems for this track yet. Prepare them to split it.');
  expect(text(deckStatus(deck({ state: 'starting' }), false).parts)).toBe('Load a track first.');
  expect(text(deckStatus(deck({ state: 'starting' }, { note: 'Stopped first.' }), true).parts)).toBe('Stopped first.');
  expect(text(deckStatus(null, true).parts)).toBe('Stems are not available.');
});

test('every reason is a sentence in words, never the code', () => {
  const reasons: [LiveReason, string][] = [
    ['noOnnxBuild', "This build can't split stems while playing."],
    ['modelNotInstalled', 'Install the stem model in Settings to split stems while playing.'],
    ['licenceNotAccepted', 'Accept the stem model licence in Settings to split stems while playing.'],
    [
      'belowMinimumMemory',
      'Live stems need more memory than this computer has free. Prepare stems in advance instead.',
    ],
    ['tooSlow', "This computer can't split stems fast enough to play live. Prepare stems in advance instead."],
    ['failed', 'Live stems stopped. Prepare stems in advance instead.'],
  ];
  for (const [reason, words] of reasons) expect(reasonText(reason)).toBe(words);
  expect(reasonText(null)).toBe('Live stems stopped. Prepare stems in advance instead.');
  for (const [, words] of reasons) {
    expect(words).not.toMatch(/please|successfully|!/i);
    expect(words.endsWith('.')).toBe(true);
  }
});

test('a change made while separating is named in the row', () => {
  expect(stemLabel(stem({ mute: true }, true))).toBe('Drums · queued mute');
  expect(stemSpoken(stem({ mute: true }, true))).toBe('Drums, muted, queued mute');
  expect(queuedText(stem({ mute: false }))).toBe('queued unmute');
  expect(queuedText(stem({ solo: true, mute: true }))).toBe('queued solo');
  expect(queuedText(stem({ solo: false }))).toBe('queued solo off');
  expect(queuedText(stem({ allOn: true }))).toBe('queued all on');
  expect(queuedText(stem({ volume: true }))).toBe('queued change');
  expect(stemLabel(stem())).toBe('Drums');
  expect(stemSpoken(stem())).toBe('Drums, playing');
});

test('the chip says Live or Off and is on only while live stems play', () => {
  expect(liveChip(deck({ state: 'ready' }))).toMatchObject({ word: 'Live', on: true, dashed: false });
  expect(liveChip(deck({ state: 'separating' }))).toMatchObject({ word: 'Live', on: false });
  expect(liveChip(deck({ state: 'idle' }))).toMatchObject({ word: 'Live', on: false });
  expect(liveChip(deck({ state: 'unavailable', reason: 'tooSlow' }))).toMatchObject({ word: 'Off', dashed: true });
  expect(liveChip(deck({ state: 'off' }))).toMatchObject({ word: 'Off', dashed: false });
  expect(liveChip(null).word).toBe('Off');
});

test('load stems works for a cached set or ready live stems', () => {
  expect(canLoadStems(deck({ state: 'idle' }), true)).toBe(true);
  expect(canLoadStems(deck({ state: 'off' }, { cached: true }), true)).toBe(true);
  expect(canLoadStems(deck({ state: 'starting' }), true)).toBe(false);
  expect(canLoadStems(deck({ state: 'idle' }), false)).toBe(false);
});

const facts = (live: Partial<LiveFacts>): LiveFacts => ({
  state: 'off',
  reason: null,
  detail: null,
  ready: null,
  memory: null,
  devices: [],
  tiers: [],
  ...live,
});

test('the settings line reads the host state with mono numbers', () => {
  const ready = liveLine(
    facts({
      state: 'ready',
      ready: { quality: 'full quality', processor: 'CPU', segmentMs: 83.4, gapMs: 300, notes: [] },
    }),
  );
  expect(text(ready)).toBe('Ready: full quality on CPU, 83 ms a segment, stems 0.3 s after a seek.');
  expect(numbers(ready)).toEqual(['83 ms', '0.3 s']);
  const noted = liveLine(
    facts({
      state: 'ready',
      ready: { quality: 'full quality', processor: 'CPU', segmentMs: 83, gapMs: 300, notes: ['cuda unavailable; using CPU'] },
    }),
  );
  expect(text(noted)).toMatch(/after a seek\. Cuda unavailable; using CPU\.$/);
  expect(text(liveLine(facts({ state: 'starting' })))).toBe('Checking how fast stems run on this computer…');
  expect(text(liveLine(facts({ state: 'unavailable', reason: 'licenceNotAccepted' })))).toBe(
    'Accept the stem model licence in Settings to split stems while playing.',
  );
  expect(text(liveLine(facts({ state: 'off' })))).toBe('Off');
});
