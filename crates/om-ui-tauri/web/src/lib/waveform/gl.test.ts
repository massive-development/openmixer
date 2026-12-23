import { expect, test } from 'vitest';
import type { StripInk } from '../ipc';
import { BYTES_PER_POINT, CONTEXT_OPTIONS, WaveGl, hexRgb, laneInk, levelRows, packRows, placeholderUniforms } from './gl';
import { placeholderGeometry, PLACEHOLDER_DIM } from './placeholder';
import { TEXTURE_WIDTH } from './shader';

const ink: StripInk = {
  well: '#000000',
  body: '#e3a24f',
  highs: '#ffffff',
  highsAlpha: 0.55,
  pending: '#8a8a8a',
  pendingAlpha: 0.35,
  playedShade: '#0a0a09',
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
  cues: [],
  textPrimary: '#ece8df',
  onAccent: '#121211',
  sectionFill: '#ffffff',
  sectionFillAlpha: 0.06,
  sectionEdge: '#ffffff',
  sectionEdgeAlpha: 0.32,
  sectionLabel: '#ffffff',
  sectionLabelBg: '#000000',
  sectionLabelSize: 11,
  sectionLabelGap: 2,
  sectionLabelMinWidthPx: 64,
  vocalRegion: '#b69cff',
  vocalRegionFillAlpha: 0.26,
  vocalRegionEdgeAlpha: 0.7,
  barNumberSize: 12,
  barNumberInset: 6,
  barNumberMinSpacingPx: 48,
  cueFlagWidth: 18,
  cueFlagHeight: 16,
};

test('hexRgb reads #rrggbb into 0..1 channels', () => {
  const out = hexRgb('#e3a24f', new Float32Array(3));
  expect(out[0]).toBeCloseTo(0xe3 / 255);
  expect(out[1]).toBeCloseTo(0xa2 / 255);
  expect(out[2]).toBeCloseTo(0x4f / 255);
  expect(Array.from(hexRgb('red', new Float32Array(3)))).toEqual([0, 0, 0]);
});

test('laneInk keeps the alphas and turns a missing halo into zero width', () => {
  const lane = laneInk(ink);
  expect(lane.gridBar[3]).toBeCloseTo(0.14);
  expect(lane.gridBeat[3]).toBeCloseTo(0.05);
  expect(lane.highsAlpha).toBe(ink.highsAlpha);
  expect(lane.pendingAlpha).toBe(ink.pendingAlpha);
  expect(lane.pending[0]).toBeCloseTo(0x8a / 255);
  expect(lane.haloWidth).toBe(0);
  expect(laneInk({ ...ink, playheadHalo: '#000000' }).haloWidth).toBe(1);
});

test('levels start on their own rows', () => {
  const { rows, total } = levelRows([
    { samplesPerPoint: 256, len: TEXTURE_WIDTH + 1 },
    { samplesPerPoint: 1024, len: 3 },
  ]);
  expect(Array.from(rows)).toEqual([0, 2]);
  expect(total).toBe(3);
  expect(levelRows([]).total).toBe(0);
});

test('packRows places each level at its row and refuses bytes of another layout', () => {
  const levels = [
    { samplesPerPoint: 256, len: 2 },
    { samplesPerPoint: 1024, len: 1 },
  ];
  const { rows, total } = levelRows(levels);
  const bytes = Uint8Array.from({ length: 3 * BYTES_PER_POINT }, (_, i) => i + 1);
  const out = packRows(levels, bytes, rows, total);
  expect(BYTES_PER_POINT).toBe(4);
  expect(out?.length).toBe(TEXTURE_WIDTH * 2 * BYTES_PER_POINT);
  expect(Array.from(out?.subarray(0, 8) ?? [])).toEqual([1, 2, 3, 4, 5, 6, 7, 8]);
  const second = TEXTURE_WIDTH * BYTES_PER_POINT;
  expect(Array.from(out?.subarray(second, second + 4) ?? [])).toEqual([9, 10, 11, 12]);
  expect(packRows(levels, bytes.subarray(0, 11), rows, total)).toBeNull();
  expect(packRows(levels, new Uint8Array(16), rows, total)).toBeNull();
});

test('placeholder uniforms use the shared geometry and token', () => {
  const lane = { height: 80, scale: 2, fill: 1, minHalfPx: 0.75 };
  expect(placeholderUniforms(lane)).toEqual({
    ...placeholderGeometry(80, 2, 1, 0.75),
    dim: PLACEHOLDER_DIM,
  });
  expect(placeholderUniforms({ height: 2, scale: 1, fill: 1, minHalfPx: 0.75 }).half).toBe(0.75);
});

test('the lanes keep their last frame while no lane moves', () => {
  let asked: unknown = null;
  const canvas = {
    getContext: (kind: string, options: unknown) => {
      asked = { kind, options };
      return null;
    },
  } as unknown as HTMLCanvasElement;
  const error = console.error;
  console.error = () => {};
  try {
    expect(WaveGl.create(canvas)).toBeNull();
  } finally {
    console.error = error;
  }
  expect(asked).toEqual({ kind: 'webgl2', options: CONTEXT_OPTIONS });
  expect(CONTEXT_OPTIONS.preserveDrawingBuffer).toBe(true);
});
