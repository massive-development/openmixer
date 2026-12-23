import { expect, test } from 'vitest';
import type { SectionHint } from '../ipc';
import {
  fillSectionCells,
  newSectionCell,
  sectionBands,
  sectionLabelTop,
  sectionPlacements,
  type SectionCell,
  type SectionLayout,
} from './sections';

const layout = (over: Partial<SectionLayout> = {}): SectionLayout => ({
  widthPx: 800,
  heightPx: 120,
  centreFrame: 0,
  samplesPerPixel: 100,
  flagRows: 1,
  cueFlagHeightPx: 16,
  labelSizePx: 11,
  gapPx: 4,
  barNumberSizePx: 12,
  barNumberInsetPx: 6,
  minLabelWidthPx: 64,
  ...over,
});

test('empty sections have no bands', () => {
  expect(sectionBands([], 0, 100, 800)).toEqual([]);
  expect(sectionBands([{ label: 'intro', startFrame: 0, endFrame: 1000 }], 0, 0, 800)).toEqual([]);
});

test('bands clip to the view and skip empty or off-screen sections', () => {
  // frame 0 is x 400; the view covers -40_000..40_000.
  const bands = sectionBands(
    [
      { label: 'before', startFrame: -50_000, endFrame: -10_000 },
      { label: 'main', startFrame: -10_000, endFrame: 10_000 },
      { label: 'outro', startFrame: 10_000, endFrame: 90_000 },
      { label: 'gone', startFrame: 90_000, endFrame: 100_000 },
      { label: 'empty', startFrame: 0, endFrame: 0 },
    ],
    0,
    100,
    800,
  );
  expect(bands).toEqual([
    { index: 0, label: 'before', x0: 0, x1: 300, startX: -100 },
    { index: 1, label: 'main', x0: 300, x1: 500, startX: 300 },
    { index: 2, label: 'outro', x0: 500, x1: 800, startX: 500 },
  ]);
});

test('labels stay clear of cue flags and bar numbers', () => {
  for (const height of [60, 74, 92, 120, 180]) {
    for (const rows of [0, 1, 2]) {
      const top = sectionLabelTop(height, rows, 16, 11, 2, 12, 6);
      if (top === null) continue;
      expect(top).toBeGreaterThanOrEqual(rows * 16 + 2);
      expect(top + 11).toBeLessThanOrEqual(height - 12 - 6 - 2);
    }
  }
  expect(sectionLabelTop(20, 2, 16, 11, 2, 12, 6)).toBeNull();
});

test('labels sit inside their band and narrow bands keep only their region', () => {
  const placed = sectionPlacements(
    [
      { index: 0, label: 'intro', x0: 0, x1: 50, startX: 0 },
      { index: 1, label: 'main', x0: 50, x1: 400, startX: 50 },
    ],
    layout({ gapPx: 4, minLabelWidthPx: 64 }),
  );
  expect(placed[0].label).toBeNull();
  const label = placed[1].label!;
  expect(label.x).toBe(54);
  expect(label.x).toBeGreaterThanOrEqual(placed[1].band.x0);
  expect(label.x + label.maxWidth).toBeLessThanOrEqual(placed[1].band.x1);
  expect(placed[0].band.x1).toBeLessThanOrEqual(label.x);
});

test('fillSectionCells matches the pure band and label geometry and reuses cells', () => {
  const hints: SectionHint[] = [
    { label: 'before', startFrame: -50_000, endFrame: -10_000 },
    { label: 'main', startFrame: -10_000, endFrame: 10_000 },
    { label: 'outro', startFrame: 10_000, endFrame: 90_000 },
    { label: 'gone', startFrame: 90_000, endFrame: 100_000 },
  ];
  for (const over of [
    layout(),
    layout({ widthPx: 100, samplesPerPixel: 1000, centreFrame: 200_000 }),
    layout({ heightPx: 20, flagRows: 2 }),
    layout({ widthPx: 0 }),
  ]) {
    const cells: SectionCell[] = [newSectionCell()];
    fillSectionCells(hints, over, cells);
    expect(cells.length).toBeGreaterThanOrEqual(hints.length);
    const bands = sectionBands(hints, over.centreFrame, over.samplesPerPixel, over.widthPx);
    const placed = sectionPlacements(bands, over);
    const expected = new Map(placed.map((p) => [p.band.index, p]));
    for (let i = 0; i < hints.length; i++) {
      const p = expected.get(i);
      const cell = cells[i];
      expect(cell.active).toBe(p !== undefined);
      if (!p) continue;
      expect([cell.x0, cell.x1, cell.startX]).toEqual([p.band.x0, p.band.x1, p.band.startX]);
      expect(cell.hasLabel).toBe(p.label !== null);
      if (p.label) {
        expect([cell.labelX, cell.labelMaxWidth, cell.labelTop]).toEqual([
          p.label.x,
          p.label.maxWidth,
          p.label.top,
        ]);
      }
    }
  }
  const cells: SectionCell[] = [];
  fillSectionCells(hints, layout(), cells);
  const first = cells[0];
  fillSectionCells(hints, layout({ centreFrame: 10_000 }), cells);
  expect(cells[0]).toBe(first);
  expect(cells.length).toBe(hints.length);
});

test('right-edge labels account for CSS padding and roomy/compact metrics', () => {
  for (const [gap, inset] of [
    [3, 5],
    [2, 3],
  ]) {
    const placed = sectionPlacements([{ index: 0, label: 'outro', x0: 700, x1: 800, startX: 700 }], layout({ gapPx: gap, barNumberInsetPx: inset }));
    const label = placed[0].label!;
    expect(label.x).toBe(700 + gap);
    expect(label.maxWidth).toBe(800 - 700 - gap * 2);
    expect(label.x + label.maxWidth).toBeLessThanOrEqual(800 - gap);
    expect(label.maxWidth).toBeGreaterThanOrEqual(64);
    expect(label.top + 11).toBeLessThanOrEqual(120 - 12 - inset - gap);
  }
});
