import { expect, test } from 'vitest';
import { hotcueKeys, hotcueLabel, hotcueMetaFor, hotcueTint, loopButtons, loopBeats } from './pads';

const spec = {
  id: '',
  min: 0,
  max: 1,
  default: 0,
  detent: null,
  kind: 'trigger' as const,
  label: '',
  law: { kind: 'linear' as const },
  ticks: [],
  snap: null,
  readout: null,
  options: [],
};
const controls = {
  'deck0.loop.4': { ...spec, label: '4' },
  'deck0.loop.0.25': { ...spec, label: '1/4' },
  'deck0.loop.exit': spec,
  'deck0.hotcue0': spec,
  'deck0.hotcue0.clear': spec,
  'deck0.hotcue1': spec,
  'deck1.loop.1': spec,
};

test('loop buttons are the deck loop sizes the shell lists, shortest first', () => {
  expect(loopButtons(controls, 0)).toEqual([
    { key: 'deck0.loop.0.25', beats: 0.25, label: '1/4' },
    { key: 'deck0.loop.4', beats: 4, label: '4' },
  ]);
  expect(loopButtons(controls, 2)).toEqual([]);
});

test('hot cue pads are the indices with both a set and a clear id', () => {
  expect(hotcueKeys(controls, 0)).toEqual([{ set: 'deck0.hotcue0', clear: 'deck0.hotcue0.clear', label: '' }]);
});

test('a loop length in beats on a constant grid', () => {
  expect(loopBeats(0, 44100, 120, 44100)).toBeCloseTo(2);
  expect(loopBeats(0, 0, 120, 44100)).toBe(0);
  expect(loopBeats(0, 44100, null, 44100)).toBe(0);
  expect(loopBeats(0, 44100, 120, 0)).toBe(0);
});

test('a hot cue pad prefers its stored colour and falls back to the palette slot', () => {
  expect(hotcueTint('#28e214', '#ff98aa')).toBe('#28e214');
  expect(hotcueTint(null, '#ff98aa')).toBe('#ff98aa');
  expect(hotcueTint('  ', '#ff98aa')).toBe('#ff98aa');
  expect(hotcueTint(undefined, null)).toBeNull();
});

test('a hot cue label is trimmed and its whitespace runs collapsed', () => {
  expect(hotcueLabel('  Intro\n  drop ')).toBe('Intro drop');
  expect(hotcueLabel('   ')).toBe('');
  expect(hotcueLabel(null)).toBe('');
  expect(hotcueLabel('a very long cue name stays intact for the CSS to clip')).toBe(
    'a very long cue name stays intact for the CSS to clip',
  );
});

test('empty pads ignore stale stored metadata while set pads keep it', () => {
  const info = {
    cueSuggestions: [],
    hotcueMeta: [
      { colour: '#ff0000', label: '  Stale\nname ' },
      { colour: '#28e214', label: ' Drop ' },
    ],
  } as unknown as import('../ipc').DeckInfo;
  expect(hotcueMetaFor(info, 0, false)).toBeNull();
  expect(hotcueMetaFor(info, 0, true)).toEqual({ colour: '#ff0000', label: 'Stale name' });
  expect(hotcueMetaFor(info, 1, true)).toEqual({ colour: '#28e214', label: 'Drop' });
  expect(hotcueMetaFor(info, 5, true)).toBeNull();
  expect(hotcueMetaFor(null, 0, true)).toBeNull();
});
