/**
 * Vocal-activity overlay geometry and rendering helpers for the zoomed lanes and overview, pure:
 * which regions fall in the view, their clipped bands and confidence-scaled opacity. Matches the
 * strip's vocal overlay tokens; no colour literals live here.
 */

import type { VocalRegionHint } from '../ipc';
import { frameToX } from './view';

/** Visible part of a vocal region in CSS px. */
export interface VocalBand {
  index: number;
  x0: number;
  x1: number;
  /** Where the region starts before clipping; off-screen means no edge line is drawn. */
  startX: number;
  opacity: number;
}

/** One reusable geometry cell; fillVocalCells mutates cells in place so moving frames allocate none. */
export interface VocalCell {
  active: boolean;
  x0: number;
  x1: number;
  startX: number;
  opacity: number;
}

export function newVocalCell(): VocalCell {
  return { active: false, x0: 0, x1: 0, startX: 0, opacity: 0 };
}

/** What the lane knows when it lays its vocal regions out, all in CSS px. */
export interface VocalLayout {
  widthPx: number;
  centreFrame: number;
  samplesPerPixel: number;
  /** Base fill alpha from the theme's strip ink. */
  fillAlpha: number;
}

/** Opacity of one region: confidence scales it, and a full-mix estimate is dimmer than a stem hit. */
export function vocalRegionOpacity(confidence: number, fallback: boolean, fillAlpha: number): number {
  const conf = Number.isFinite(confidence) ? Math.min(Math.max(confidence, 0), 1) : 0;
  const certainty = 0.65 + 0.35 * conf;
  const estimate = fallback ? 0.7 : 1;
  const alpha = Number.isFinite(fillAlpha) ? Math.max(fillAlpha, 0) : 0;
  return alpha * certainty * estimate;
}

/** Fills `cells` (grown only when the region count increases) for the visible part of `regions`. */
export function fillVocalCells(
  regions: readonly VocalRegionHint[],
  layout: VocalLayout,
  cells: VocalCell[],
): void {
  while (cells.length < regions.length) cells.push(newVocalCell());
  const usable = layout.widthPx > 0 && layout.samplesPerPixel > 0;
  for (let i = 0; i < regions.length; i++) {
    const cell = cells[i];
    cell.active = false;
    cell.opacity = 0;
    if (!usable) continue;
    const region = regions[i];
    if (!(region.endFrame > region.startFrame)) continue;
    const startX = frameToX(region.startFrame, layout.centreFrame, layout.samplesPerPixel, layout.widthPx);
    const endX = frameToX(region.endFrame, layout.centreFrame, layout.samplesPerPixel, layout.widthPx);
    if (!Number.isFinite(startX) || !Number.isFinite(endX)) continue;
    const left = Math.min(Math.max(startX, 0), layout.widthPx);
    const right = Math.min(Math.max(endX, 0), layout.widthPx);
    if (!(right > left)) continue;
    cell.active = true;
    cell.x0 = left;
    cell.x1 = right;
    cell.startX = startX;
    cell.opacity = vocalRegionOpacity(region.confidence, region.fallback, layout.fillAlpha);
  }
}

/** The visible bands alone, for tests and callers that do not reuse cells. */
export function vocalBands(
  regions: readonly VocalRegionHint[],
  layout: VocalLayout,
): VocalBand[] {
  const cells: VocalCell[] = [];
  fillVocalCells(regions, layout, cells);
  const out: VocalBand[] = [];
  for (let i = 0; i < regions.length; i++) {
    const cell = cells[i];
    if (!cell.active) continue;
    out.push({ index: i, x0: cell.x0, x1: cell.x1, startX: cell.startX, opacity: cell.opacity });
  }
  return out;
}

/** One overview band as percentages of the track width. */
export interface OverviewVocalBand {
  index: number;
  leftPercent: number;
  widthPercent: number;
  opacity: number;
}

/** Vocal regions over the whole track for the overview, clipped to `numSamples`. */
export function overviewVocalBands(
  regions: readonly VocalRegionHint[],
  numSamples: number,
  fillAlpha: number,
): OverviewVocalBand[] {
  if (!(numSamples > 0) || !Number.isFinite(numSamples)) return [];
  const out: OverviewVocalBand[] = [];
  regions.forEach((region, index) => {
    if (!(region.endFrame > region.startFrame)) return;
    const start = Math.max(region.startFrame, 0);
    const end = Math.min(region.endFrame, numSamples);
    if (!(end > start)) return;
    out.push({
      index,
      leftPercent: (start / numSamples) * 100,
      widthPercent: ((end - start) / numSamples) * 100,
      opacity: vocalRegionOpacity(region.confidence, region.fallback, fillAlpha),
    });
  });
  return out;
}

const UNSET = '\u0000';

interface StyleSlot {
  el: HTMLElement | undefined;
  display: string;
  transform: string;
  width: string;
  opacity: string;
}

function newSlot(): StyleSlot {
  return { el: undefined, display: UNSET, transform: UNSET, width: UNSET, opacity: UNSET };
}

function sameLayout(a: VocalLayout | null, b: VocalLayout): boolean {
  return (
    a !== null &&
    a.widthPx === b.widthPx &&
    a.centreFrame === b.centreFrame &&
    a.samplesPerPixel === b.samplesPerPixel &&
    a.fillAlpha === b.fillAlpha
  );
}

function copyLayout(target: VocalLayout, source: VocalLayout): void {
  target.widthPx = source.widthPx;
  target.centreFrame = source.centreFrame;
  target.samplesPerPixel = source.samplesPerPixel;
  target.fillAlpha = source.fillAlpha;
}

function sameRegions(a: readonly VocalRegionHint[], b: readonly VocalRegionHint[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (region, i) =>
        region.startFrame === b[i].startFrame &&
        region.endFrame === b[i].endFrame &&
        region.confidence === b[i].confidence &&
        region.fallback === b[i].fallback,
    )
  );
}

function syncStyle(
  el: HTMLElement | undefined,
  slot: StyleSlot,
  display: string,
  transform?: string,
  width?: string,
  opacity?: string,
): void {
  if (!el) {
    slot.el = undefined;
    return;
  }
  if (slot.el !== el) {
    slot.el = el;
    slot.display = UNSET;
    slot.transform = UNSET;
    slot.width = UNSET;
    slot.opacity = UNSET;
  }
  if (slot.display !== display) {
    slot.display = display;
    el.style.setProperty('display', display);
  }
  if (transform !== undefined && slot.transform !== transform) {
    slot.transform = transform;
    el.style.setProperty('transform', transform);
  }
  if (width !== undefined && slot.width !== width) {
    slot.width = width;
    el.style.setProperty('width', width);
  }
  if (opacity !== undefined && slot.opacity !== opacity) {
    slot.opacity = opacity;
    el.style.setProperty('opacity', opacity);
  }
}

/** One lane's vocal-region DOM layer: bound bands and start edges, cached cells and style writes. */
export class VocalLayer {
  regions: readonly VocalRegionHint[] = [];
  readonly bands: (HTMLElement | undefined)[] = [];
  readonly edges: (HTMLElement | undefined)[] = [];
  readonly cells: VocalCell[] = [];
  private bandSlots: StyleSlot[] = [];
  private edgeSlots: StyleSlot[] = [];
  private lastLayout: VocalLayout | null = null;
  private hidden = false;
  layoutComputations = 0;

  /** A deck refresh arrived. Unchanged regions keep their cache; bound elements stay bound. */
  setRegions(regions: readonly VocalRegionHint[]): void {
    if (sameRegions(this.regions, regions)) return;
    this.regions = regions;
    this.lastLayout = null;
    this.hidden = false;
  }

  /** Lays out visible bands and edges, skipping DOM writes when geometry is unchanged. */
  place(layout: VocalLayout): void {
    if (!this.elementsReady()) return;
    if (!this.hidden && !this.refsChanged() && sameLayout(this.lastLayout, layout)) return;
    if (this.lastLayout === null) {
      this.lastLayout = { ...layout };
    } else {
      copyLayout(this.lastLayout, layout);
    }
    this.hidden = false;
    this.layoutComputations++;
    fillVocalCells(this.regions, layout, this.cells);
    for (let j = 0; j < this.regions.length; j++) {
      const cell = this.cells[j];
      const band = this.bandSlots[j] ?? (this.bandSlots[j] = newSlot());
      const edge = this.edgeSlots[j] ?? (this.edgeSlots[j] = newSlot());
      if (!cell.active) {
        syncStyle(this.bands[j], band, 'none');
        syncStyle(this.edges[j], edge, 'none');
        continue;
      }
      syncStyle(
        this.bands[j],
        band,
        'block',
        `translate3d(${cell.x0}px,0,0)`,
        `${cell.x1 - cell.x0}px`,
        `${cell.opacity}`,
      );
      const edgeOn = cell.startX >= 0 && cell.startX <= layout.widthPx;
      syncStyle(
        this.edges[j],
        edge,
        edgeOn ? 'block' : 'none',
        edgeOn ? `translate3d(${cell.startX}px,0,0)` : undefined,
      );
    }
  }

  /** Hides every region when no ink or usable geometry is available. */
  hide(): void {
    if (this.hidden) return;
    this.hidden = true;
    this.lastLayout = null;
    for (let j = 0; j < this.regions.length; j++) {
      const band = this.bandSlots[j] ?? (this.bandSlots[j] = newSlot());
      const edge = this.edgeSlots[j] ?? (this.edgeSlots[j] = newSlot());
      syncStyle(this.bands[j], band, 'none');
      syncStyle(this.edges[j], edge, 'none');
    }
  }

  private elementsReady(): boolean {
    for (let j = 0; j < this.regions.length; j++) {
      if (!this.bands[j] || !this.edges[j]) return false;
    }
    return true;
  }

  private refsChanged(): boolean {
    for (let j = 0; j < this.regions.length; j++) {
      if (
        this.bandSlots[j]?.el !== this.bands[j] ||
        this.edgeSlots[j]?.el !== this.edges[j]
      ) {
        return true;
      }
    }
    return false;
  }
}
