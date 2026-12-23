import { expect, test } from 'vitest';
import type { VocalRegionHint } from '../ipc';
import {
  VocalLayer,
  fillVocalCells,
  newVocalCell,
  overviewVocalBands,
  vocalBands,
  vocalRegionOpacity,
  type VocalCell,
  type VocalLayout,
} from './vocalRegions';

const layout = (over: Partial<VocalLayout> = {}): VocalLayout => ({
  widthPx: 800,
  centreFrame: 0,
  samplesPerPixel: 100,
  fillAlpha: 0.14,
  ...over,
});

const region = (startFrame: number, endFrame: number, over: Partial<VocalRegionHint> = {}): VocalRegionHint => ({
  startFrame,
  endFrame,
  confidence: 1,
  fallback: false,
  ...over,
});

test('vocal opacity scales with confidence and dims full-mix estimates', () => {
  const base = vocalRegionOpacity(1, false, 0.14);
  expect(base).toBeCloseTo(0.14);
  expect(vocalRegionOpacity(0.5, false, 0.14)).toBeLessThan(base);
  expect(vocalRegionOpacity(1, true, 0.14)).toBeLessThan(base);
  expect(vocalRegionOpacity(1, false, 0.14)).toBeGreaterThan(0);
  expect(vocalRegionOpacity(Number.NaN, false, 0.14)).toBeCloseTo(0.14 * 0.65);
  expect(vocalRegionOpacity(2, false, 0)).toBe(0);
});

test('vocal cells clip to the view and skip empty, off-screen and invalid spans', () => {
  const regions = [
    region(-90_000, -50_000),
    region(-10_000, 10_000),
    region(10_000, 90_000),
    region(90_000, 100_000),
    region(0, 0),
    region(100, 50),
  ];
  const cells: VocalCell[] = [];
  fillVocalCells(regions, layout(), cells);
  expect(cells.length).toBe(regions.length);
  expect(cells.map((c) => c.active)).toEqual([false, true, true, false, false, false]);
  expect(cells[1]).toMatchObject({ active: true, x0: 300, x1: 500, startX: 300 });
  expect(cells[2]).toMatchObject({ active: true, x0: 500, x1: 800, startX: 500 });
  expect(cells[1].opacity).toBeGreaterThan(0);

  const bands = vocalBands(regions, layout());
  expect(bands.map((b) => b.index)).toEqual([1, 2]);
  expect(bands[0].x0).toBe(300);
  expect(bands[1].startX).toBe(500);
  // No usable geometry: nothing is active.
  const empty: VocalCell[] = [];
  fillVocalCells(regions, layout({ samplesPerPixel: 0 }), empty);
  expect(empty.every((c) => !c.active)).toBe(true);
});

test('a reused cell array keeps its cells across moving frames', () => {
  const regions = [region(-10_000, 10_000, { confidence: 0.8 })];
  const cells: VocalCell[] = [newVocalCell()];
  fillVocalCells(regions, layout(), cells);
  const first = cells[0];
  expect(first).toMatchObject({ active: true, x0: 300, x1: 500 });
  fillVocalCells(regions, layout({ centreFrame: 1000 }), cells);
  expect(cells[0]).toBe(first);
  expect(cells[0].x0).toBe(290);
  expect(cells[0].x1).toBe(490);
});

test('overview bands are percentages clipped to the track length', () => {
  const regions = [
    region(-1000, 500),
    region(250, 750, { confidence: 0.5, fallback: true }),
    region(900, 1200),
    region(1000, 1000),
  ];
  const bands = overviewVocalBands(regions, 1000, 0.14);
  expect(bands.map((b) => b.index)).toEqual([0, 1, 2]);
  expect(bands[0]).toMatchObject({ leftPercent: 0, widthPercent: 50 });
  expect(bands[1]).toMatchObject({ leftPercent: 25, widthPercent: 50 });
  expect(bands[2]).toMatchObject({ leftPercent: 90, widthPercent: 10 });
  expect(bands[1].opacity).toBeLessThan(bands[0].opacity);
  expect(overviewVocalBands(regions, 0, 0.14)).toEqual([]);
});

function fakeElement(): {
  style: { setProperty(name: string, value: string): void };
  value(name: string): string | undefined;
} {
  const values = new Map<string, string>();
  return {
    style: {
      setProperty(name: string, value: string): void {
        values.set(name, value);
      },
    },
    value: (name: string) => values.get(name),
  };
}

test('the vocal layer reuses geometry cells and writes styles only when they change', () => {
  const layer = new VocalLayer();
  const regions = [region(-10_000, 10_000, { confidence: 1 })];
  layer.setRegions(regions);
  const band = fakeElement();
  const edge = fakeElement();
  layer.bands[0] = band as unknown as HTMLElement;
  layer.edges[0] = edge as unknown as HTMLElement;
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  expect(band.value('display')).toBe('block');
  expect(band.value('transform')).toBe('translate3d(300px,0,0)');
  expect(band.value('width')).toBe('200px');
  expect(band.value('opacity')).toBe('0.14');
  expect(edge.value('display')).toBe('block');
  expect(edge.value('transform')).toBe('translate3d(300px,0,0)');
  const cell = layer.cells[0];
  for (let n = 1; n <= 10; n++) layer.place(layout({ centreFrame: n * 100 }));
  expect(layer.layoutComputations).toBe(11);
  expect(layer.cells[0]).toBe(cell);
  expect(band.value('transform')).toBe('translate3d(290px,0,0)');
  expect(edge.value('transform')).toBe('translate3d(290px,0,0)');
  // A stationary frame after all that is cached.
  layer.place(layout({ centreFrame: 1000 }));
  expect(layer.layoutComputations).toBe(11);
  // Off-screen regions hide both elements.
  layer.place(layout({ centreFrame: 100_000 }));
  expect(band.value('display')).toBe('none');
  expect(edge.value('display')).toBe('none');
});
