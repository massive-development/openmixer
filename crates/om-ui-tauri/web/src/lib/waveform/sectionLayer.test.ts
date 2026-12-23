import { expect, test } from 'vitest';
import type { SectionHint } from '../ipc';
import { SectionLayer } from './sectionLayer';
import type { SectionLayout } from './sections';

interface FakeEl extends HTMLElement {
  reads: number;
  writes: number;
  value(name: string): string;
}

function fakeElement(): FakeEl {
  const props: Record<string, string> = {};
  let reads = 0;
  let writes = 0;
  return {
    get reads() {
      return reads;
    },
    get writes() {
      return writes;
    },
    value: (name: string) => props[name] ?? '',
    style: {
      getPropertyValue: (name: string) => {
        reads++;
        return props[name] ?? '';
      },
      setProperty: (name: string, value: string) => {
        writes++;
        props[name] = value;
      },
    },
  } as unknown as FakeEl;
}

const layout = (over: Partial<SectionLayout> = {}): SectionLayout => ({
  widthPx: 800,
  heightPx: 120,
  centreFrame: 0,
  samplesPerPixel: 100,
  flagRows: 0,
  cueFlagHeightPx: 16,
  labelSizePx: 11,
  gapPx: 3,
  barNumberSizePx: 12,
  barNumberInsetPx: 5,
  minLabelWidthPx: 64,
  ...over,
});

function sections(): SectionHint[] {
  return [
    { label: 'intro', startFrame: -20_000, endFrame: 10_000 },
    { label: 'main', startFrame: 10_000, endFrame: 60_000 },
  ];
}

function bind(layer: SectionLayer, count: number): { bands: FakeEl[]; edges: FakeEl[]; labels: FakeEl[] } {
  const bands = Array.from({ length: count }, () => fakeElement());
  const edges = Array.from({ length: count }, () => fakeElement());
  const labels = Array.from({ length: count }, () => fakeElement());
  for (let j = 0; j < count; j++) {
    layer.bands[j] = bands[j];
    layer.edges[j] = edges[j];
    layer.labels[j] = labels[j];
  }
  return { bands, edges, labels };
}

function readsOf(...groups: FakeEl[][]): number {
  return groups.flat().reduce((sum, el) => sum + el.reads, 0);
}

function writesOf(...groups: FakeEl[][]): number {
  return groups.flat().reduce((sum, el) => sum + el.writes, 0);
}

test('places visible sections and skips DOM writes when geometry is unchanged', () => {
  const layer = new SectionLayer();
  const { bands, edges, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  expect(readsOf(bands, edges, labels)).toBe(0);
  expect(bands[0].value('display')).toBe('block');
  // Intro spans -20_000..10_000: x 200..500 in the 800 px view.
  expect(bands[0].value('transform')).toBe('translate3d(200px,0,0)');
  expect(bands[0].value('width')).toBe('300px');
  expect(labels[1].value('display')).toBe('block');
  // Same layout: a stationary frame does no layout or DOM writes, even with elements now bound.
  const writes = writesOf(bands, edges, labels);
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  expect(writesOf(bands, edges, labels)).toBe(writes);
  // A scroll move invalidates the cache and writes the changed transforms.
  layer.place(layout({ centreFrame: 10_000 }));
  expect(layer.layoutComputations).toBe(2);
  expect(bands[0].value('transform')).toBe('translate3d(100px,0,0)');
  expect(readsOf(bands, edges, labels)).toBe(0);
});

test('an unchanged-count info refresh keeps bound elements and applies hot-cue, title and grid updates', () => {
  const layer = new SectionLayer();
  const { bands, edges, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout({ heightPx: 80 }));
  expect(bands[0].value('display')).toBe('block');

  // Hot cue rows: sections unchanged, but the flag band moves the label down.
  const beforeTop = labels[0].value('transform');
  layer.setSections(sections());
  layer.place(layout({ heightPx: 80, flagRows: 2 }));
  expect(layer.bands[0]).toBe(bands[0]);
  expect(layer.edges[0]).toBe(edges[0]);
  expect(layer.labels[0]).toBe(labels[0]);
  expect(labels[0].value('display')).toBe('block');
  expect(labels[0].value('transform')).not.toBe(beforeTop);
  const afterHocue = layer.layoutComputations;

  // Title-like refresh: identical sections keep the cache and the refs.
  layer.setSections(sections());
  layer.place(layout({ heightPx: 80, flagRows: 2 }));
  expect(layer.layoutComputations).toBe(afterHocue);
  expect(layer.bands[1]).toBe(bands[1]);

  // Grid correction: section frames change without changing the section count.
  layer.setSections([
    { label: 'intro', startFrame: -20_000, endFrame: 0 },
    { label: 'main', startFrame: 0, endFrame: 50_000 },
  ]);
  layer.place(layout({ heightPx: 80, flagRows: 2 }));
  expect(layer.bands[0]).toBe(bands[0]);
  expect(bands[0].value('width')).toBe('200px');
  expect(bands[1].value('transform')).toBe('translate3d(400px,0,0)');
  expect(labels[0].value('display')).toBe('block');
  expect(readsOf(bands, edges, labels)).toBe(0);
});

test('narrow or off-screen sections hide their labels and regions correctly', () => {
  const layer = new SectionLayer();
  const { bands, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout({ widthPx: 100, samplesPerPixel: 1000 }));
  // Both sections are wide in frames but only one is mostly off screen; the visible one still has room.
  expect(layer.layoutComputations).toBe(1);
  layer.place(layout({ widthPx: 100, samplesPerPixel: 1000, centreFrame: 200_000 }));
  expect(bands[0].value('display')).toBe('none');
  expect(labels[0].value('display')).toBe('none');
  layer.hide();
  expect(bands[1].value('display')).toBe('none');
  expect(labels[1].value('display')).toBe('none');
});

test('place before bind never caches a layout, so binding later styles the same geometry', () => {
  const layer = new SectionLayer();
  layer.setSections(sections());
  layer.place(layout());
  expect(layer.layoutComputations).toBe(0);
  const { bands, labels } = bind(layer, 2);
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  expect(bands[0].value('display')).toBe('block');
  expect(labels[0].value('display')).toBe('block');
});

test('a rebound element is restyled even when the layout is unchanged', () => {
  const layer = new SectionLayer();
  const { bands } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  const replacement = fakeElement();
  layer.bands[0] = replacement;
  layer.place(layout());
  expect(layer.layoutComputations).toBe(2);
  expect(replacement.value('display')).toBe('block');
  expect(replacement.value('transform')).toBe('translate3d(200px,0,0)');
  expect(bands[0].value('display')).toBe('block');
});

test('moving frames reuse geometry cells and write only changed styles without DOM reads', () => {
  const layer = new SectionLayer();
  const { bands, edges, labels } = bind(layer, 1);
  // 20_000 frames wide (200 px at 100 frames/px) sliding 100 px over 100 frames, always inside the view.
  layer.setSections([{ label: 'main', startFrame: -10_000, endFrame: 10_000 }]);
  layer.place(layout());
  const firstCell = layer.cells[0];
  expect(firstCell).toBeDefined();
  expect(layer.cells.length).toBe(1);
  expect(readsOf(bands, edges, labels)).toBe(0);
  const writes = writesOf(bands, edges, labels);
  for (let n = 1; n <= 100; n++) layer.place(layout({ centreFrame: n * 100 }));
  expect(layer.layoutComputations).toBe(101);
  expect(layer.cells.length).toBe(1);
  expect(layer.cells[0]).toBe(firstCell);
  expect(readsOf(bands, edges, labels)).toBe(0);
  // Width, label width and display stay put; each moving frame writes only the three transforms.
  expect(writesOf(bands, edges, labels) - writes).toBe(3 * 100);
  expect(bands[0].value('width')).toBe('200px');
  expect(labels[0].value('max-width')).toBe('194px');
  // A stationary frame after all that writes nothing.
  const stationary = writesOf(bands, edges, labels);
  layer.place(layout({ centreFrame: 100 * 100 }));
  expect(writesOf(bands, edges, labels)).toBe(stationary);
  expect(layer.layoutComputations).toBe(101);
});
