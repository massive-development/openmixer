import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { interpolate } from '../clock';
import { formatTime } from '../format';
import { decodeSnapshot } from '../packet';
import { effectiveBpmText, remainingSeconds, remainingText } from './deckHeader';

const golden = readFileSync(new URL('../../../../../../fixtures/ui-bridge/snapshot-v4.bin', import.meta.url));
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
