import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { interpolate } from '../clock';
import { formatTime } from '../format';
import { decodeSnapshot } from '../packet';
import { barBeatText, effectiveBpmText, remainingSeconds, remainingText } from './deckHeader';

const golden = readFileSync(new URL('../../../../../../fixtures/ui-bridge/snapshot-v6.bin', import.meta.url));
const buf = golden.buffer.slice(golden.byteOffset, golden.byteOffset + golden.byteLength) as ArrayBuffer;

test('header BPM follows the effective rate, not the tempo fader', () => {
  const s = decodeSnapshot(buf, 1000);
  const deck = s.decks[0];
  expect(deck.rate).toBe(1.02);
  expect(deck.effectiveRate).toBe(1.12);
  // 128 BPM metadata at 1.12 is 143.36; the fader rate would print 130.56.
  expect(effectiveBpmText(128, deck)).toBe('143.36');
  expect(effectiveBpmText(null, deck)).toBe('--');
});

test('header remaining time follows the effective rate, not the tempo fader', () => {
  const s = decodeSnapshot(buf, 1000);
  const deck = s.decks[0];
  const now = 2000;
  const position = interpolate(deck, s, now);
  const atEffective = (deck.length - position) / deck.fileRate / deck.effectiveRate;
  const atFader = (deck.length - position) / deck.fileRate / deck.rate;
  const left = remainingSeconds(deck, s, now);
  expect(left).toBeCloseTo(atEffective, 6);
  expect(Math.abs(left - atFader)).toBeGreaterThan(10);
  expect(remainingText(deck, s, now)).toBe(`-${formatTime(atEffective)}`);
});

test('bar and beat count from 1 on the grid, and are blank off it', () => {
  const s = decodeSnapshot(buf, 1000);
  const rate = s.decks[0].fileRate;
  const at = (seconds: number) => ({ ...s.decks[0], playing: false, position: seconds * rate });
  // 120 BPM: a beat every half second, grid beat 0 at 1 s.
  const grid = { bpm: 120, firstBeatFrame: rate };
  const text = (seconds: number) => barBeatText(at(seconds), s, 1000, grid);
  expect(text(1)).toBe('1.1');
  expect(text(2.6)).toBe('1.4');
  expect(text(3)).toBe('2.1');
  expect(text(0.5)).toBe('--');
  expect(barBeatText(at(3), s, 1000, { bpm: 120, firstBeatFrame: null })).toBe('--');
  expect(barBeatText(at(3), s, 1000, null)).toBe('--');
});

test('bar/beat follows the deck grid meter', () => {
  const s = decodeSnapshot(buf, 1000);
  const rate = s.decks[0].fileRate;
  const at = (seconds: number) => ({ ...s.decks[0], playing: false, position: seconds * rate });
  const grid = { bpm: 120, firstBeatFrame: rate, beatsPerBar: 3 };
  // 3 beats per bar: 2.6 s is beat 3 (zero-based 3) -> bar 2 beat 1; 1 s is bar 1 beat 1.
  expect(barBeatText(at(1), s, 1000, grid)).toBe('1.1');
  expect(barBeatText(at(2.6), s, 1000, grid)).toBe('2.1');
  expect(barBeatText(at(3), s, 1000, grid)).toBe('2.2');
});
