import { expect, test } from 'vitest';
import type { SectionHint } from '../ipc';
import { SectionLayer } from './sectionLayer';
import type { SectionLayout } from './sections';

function fakeElement(): HTMLElement {
  const props: Record<string, string> = {};
  return {
    style: {
      getPropertyValue: (name: string) => props[name] ?? '',
      setProperty: (name: string, value: string) => {
        props[name] = value;
      },
    },
  } as unknown as HTMLElement;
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

function bind(layer: SectionLayer, count: number): { bands: HTMLElement[]; edges: HTMLElement[]; labels: HTMLElement[] } {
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

test('places visible sections and skips DOM writes when geometry is unchanged', () => {
  const layer = new SectionLayer();
  const { bands, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  expect(bands[0].style.getPropertyValue('display')).toBe('block');
  // Intro spans -20_000..10_000: x 200..500 in the 800 px view.
  expect(bands[0].style.getPropertyValue('transform')).toBe('translate3d(200px,0,0)');
  expect(bands[0].style.getPropertyValue('width')).toBe('300px');
  expect(labels[1].style.getPropertyValue('display')).toBe('block');
  // Same layout: a stationary frame does no layout or DOM writes, not even a counter bump.
  layer.place(layout());
  expect(layer.layoutComputations).toBe(1);
  // A scroll move invalidates the cache and writes the same bound elements again.
  layer.place(layout({ centreFrame: 10_000 }));
  expect(layer.layoutComputations).toBe(2);
  expect(bands[0].style.getPropertyValue('transform')).toBe('translate3d(100px,0,0)');
});

test('an unchanged-count info refresh keeps bound elements and applies hot-cue, title and grid updates', () => {
  const layer = new SectionLayer();
  const { bands, edges, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout({ heightPx: 80 }));
  expect(bands[0].style.getPropertyValue('display')).toBe('block');

  // Hot cue rows: sections unchanged, but the flag band moves the label down.
  const beforeTop = labels[0].style.getPropertyValue('transform');
  layer.setSections(sections());
  layer.place(layout({ heightPx: 80, flagRows: 2 }));
  expect(layer.bands[0]).toBe(bands[0]);
  expect(layer.edges[0]).toBe(edges[0]);
  expect(layer.labels[0]).toBe(labels[0]);
  expect(labels[0].style.getPropertyValue('display')).toBe('block');
  expect(labels[0].style.getPropertyValue('transform')).not.toBe(beforeTop);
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
  expect(bands[0].style.getPropertyValue('width')).toBe('200px');
  expect(bands[1].style.getPropertyValue('transform')).toBe('translate3d(400px,0,0)');
  expect(labels[0].style.getPropertyValue('display')).toBe('block');
});

test('narrow or off-screen sections hide their labels and regions correctly', () => {
  const layer = new SectionLayer();
  const { bands, labels } = bind(layer, 2);
  layer.setSections(sections());
  layer.place(layout({ widthPx: 100, samplesPerPixel: 1000 }));
  // Both sections are wide in frames but only one is mostly off screen; the visible one still has room.
  expect(layer.layoutComputations).toBe(1);
  layer.place(layout({ widthPx: 100, samplesPerPixel: 1000, centreFrame: 200_000 }));
  expect(bands[0].style.getPropertyValue('display')).toBe('none');
  expect(labels[0].style.getPropertyValue('display')).toBe('none');
  layer.hide();
  expect(bands[1].style.getPropertyValue('display')).toBe('none');
  expect(labels[1].style.getPropertyValue('display')).toBe('none');
});
