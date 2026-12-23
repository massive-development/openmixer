/**
 * One lane's section DOM layer: owns the bound band/edge/label elements, keeps their references
 * across deck-info refreshes, reuses its geometry cells on moving frames, and only writes styles
 * whose values actually changed (with no DOM style reads).
 */

import type { SectionHint } from '../ipc';
import { fillSectionCells, type SectionCell, type SectionLayout } from './sections';

// Values last written to one element; a sentinel that no CSS value can hold forces a first write.
const UNSET = '\u0000';

interface StyleSlot {
  el: HTMLElement | undefined;
  display: string;
  transform: string;
  width: string;
  maxWidth: string;
}

function newSlot(): StyleSlot {
  return { el: undefined, display: UNSET, transform: UNSET, width: UNSET, maxWidth: UNSET };
}

function sameLayout(a: SectionLayout | null, b: SectionLayout): boolean {
  return (
    a !== null &&
    a.widthPx === b.widthPx &&
    a.heightPx === b.heightPx &&
    a.centreFrame === b.centreFrame &&
    a.samplesPerPixel === b.samplesPerPixel &&
    a.flagRows === b.flagRows &&
    a.cueFlagHeightPx === b.cueFlagHeightPx &&
    a.labelSizePx === b.labelSizePx &&
    a.gapPx === b.gapPx &&
    a.barNumberSizePx === b.barNumberSizePx &&
    a.barNumberInsetPx === b.barNumberInsetPx &&
    a.minLabelWidthPx === b.minLabelWidthPx
  );
}

function copyLayout(target: SectionLayout, source: SectionLayout): void {
  target.widthPx = source.widthPx;
  target.heightPx = source.heightPx;
  target.centreFrame = source.centreFrame;
  target.samplesPerPixel = source.samplesPerPixel;
  target.flagRows = source.flagRows;
  target.cueFlagHeightPx = source.cueFlagHeightPx;
  target.labelSizePx = source.labelSizePx;
  target.gapPx = source.gapPx;
  target.barNumberSizePx = source.barNumberSizePx;
  target.barNumberInsetPx = source.barNumberInsetPx;
  target.minLabelWidthPx = source.minLabelWidthPx;
}

function sameSections(a: readonly SectionHint[], b: readonly SectionHint[]): boolean {
  return (
    a.length === b.length &&
    a.every(
      (section, i) =>
        section.label === b[i].label &&
        section.startFrame === b[i].startFrame &&
        section.endFrame === b[i].endFrame,
    )
  );
}

/** Writes only the properties supplied that differ from what this element last received. */
function syncStyle(
  el: HTMLElement | undefined,
  slot: StyleSlot,
  display: string,
  transform?: string,
  width?: string,
  maxWidth?: string,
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
    slot.maxWidth = UNSET;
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
  if (maxWidth !== undefined && slot.maxWidth !== maxWidth) {
    slot.maxWidth = maxWidth;
    el.style.setProperty('max-width', maxWidth);
  }
}

export class SectionLayer {
  /** Latest section list from the deck's `deck_info`; the template's each blocks follow it. */
  sections: readonly SectionHint[] = [];
  /** Elements bound by the template; never cleared on `setSections`, so index-keyed DOM reuse keeps its refs. */
  readonly bands: (HTMLElement | undefined)[] = [];
  readonly edges: (HTMLElement | undefined)[] = [];
  readonly labels: (HTMLElement | undefined)[] = [];
  /** Reusable geometry cells, one per section; tests also check that moving frames keep them. */
  readonly cells: SectionCell[] = [];
  private bandSlots: StyleSlot[] = [];
  private edgeSlots: StyleSlot[] = [];
  private labelSlots: StyleSlot[] = [];
  private lastLayout: SectionLayout | null = null;
  private hidden = false;
  /** Times the geometry was recomputed; tests check frame caching. */
  layoutComputations = 0;

  /** A deck refresh arrived. Unchanged sections keep their cache; bound elements always stay bound. */
  setSections(sections: readonly SectionHint[]): void {
    if (sameSections(this.sections, sections)) return;
    this.sections = sections;
    this.lastLayout = null;
    this.hidden = false;
  }

  /** Lays out the visible bands and labels, skipping DOM writes when geometry is unchanged. */
  place(layout: SectionLayout): void {
    // Binding happens after Svelte renders the section list: never cache a layout whose elements
    // are not there yet, or a later binding would keep the initial hidden styles.
    if (!this.elementsReady()) return;
    if (!this.hidden && !this.refsChanged() && sameLayout(this.lastLayout, layout)) return;
    if (this.lastLayout === null) {
      this.lastLayout = { ...layout };
    } else {
      copyLayout(this.lastLayout, layout);
    }
    this.hidden = false;
    this.layoutComputations++;
    fillSectionCells(this.sections, layout, this.cells);
    for (let j = 0; j < this.sections.length; j++) {
      const cell = this.cells[j];
      const band = this.bandSlots[j] ?? (this.bandSlots[j] = newSlot());
      const edge = this.edgeSlots[j] ?? (this.edgeSlots[j] = newSlot());
      const label = this.labelSlots[j] ?? (this.labelSlots[j] = newSlot());
      if (!cell.active) {
        syncStyle(this.bands[j], band, 'none');
        syncStyle(this.edges[j], edge, 'none');
        syncStyle(this.labels[j], label, 'none');
        continue;
      }
      syncStyle(
        this.bands[j],
        band,
        'block',
        `translate3d(${cell.x0}px,0,0)`,
        `${cell.x1 - cell.x0}px`,
      );
      const edgeOn = cell.startX >= 0 && cell.startX <= layout.widthPx;
      syncStyle(
        this.edges[j],
        edge,
        edgeOn ? 'block' : 'none',
        edgeOn ? `translate3d(${cell.startX}px,0,0)` : undefined,
      );
      syncStyle(
        this.labels[j],
        label,
        cell.hasLabel ? 'block' : 'none',
        cell.hasLabel ? `translate3d(${cell.labelX}px,${cell.labelTop}px,0)` : undefined,
        undefined,
        cell.hasLabel ? `${cell.labelMaxWidth}px` : undefined,
      );
    }
  }

  /** Hides every section when no ink or usable geometry is available. */
  hide(): void {
    if (this.hidden) return;
    this.hidden = true;
    this.lastLayout = null;
    for (let j = 0; j < this.sections.length; j++) {
      const band = this.bandSlots[j] ?? (this.bandSlots[j] = newSlot());
      const edge = this.edgeSlots[j] ?? (this.edgeSlots[j] = newSlot());
      const label = this.labelSlots[j] ?? (this.labelSlots[j] = newSlot());
      syncStyle(this.bands[j], band, 'none');
      syncStyle(this.edges[j], edge, 'none');
      syncStyle(this.labels[j], label, 'none');
    }
  }

  private elementsReady(): boolean {
    for (let j = 0; j < this.sections.length; j++) {
      if (!this.bands[j] || !this.edges[j] || !this.labels[j]) return false;
    }
    return true;
  }

  // A rebound element has to be styled again even when the geometry is unchanged.
  private refsChanged(): boolean {
    for (let j = 0; j < this.sections.length; j++) {
      if (
        this.bandSlots[j]?.el !== this.bands[j] ||
        this.edgeSlots[j]?.el !== this.edges[j] ||
        this.labelSlots[j]?.el !== this.labels[j]
      ) {
        return true;
      }
    }
    return false;
  }
}
