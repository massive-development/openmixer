/**
 * One lane's section DOM layer: owns the bound band/edge/label elements, keeps their references
 * across deck-info refreshes, and caches the last geometry so stationary frames cost nothing.
 */

import { setStyle } from '../dom';
import type { SectionHint } from '../ipc';
import { sectionBands, sectionPlacements, type SectionLayout, type SectionPlacement } from './sections';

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

export class SectionLayer {
  /** Latest section list from the deck's `deck_info`; the template's each blocks follow it. */
  sections: readonly SectionHint[] = [];
  /** Elements bound by the template; never cleared on `setSections`, so index-keyed DOM reuse keeps its refs. */
  readonly bands: (HTMLElement | undefined)[] = [];
  readonly edges: (HTMLElement | undefined)[] = [];
  readonly labels: (HTMLElement | undefined)[] = [];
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
    if (!this.hidden && sameLayout(this.lastLayout, layout)) return;
    if (this.lastLayout === null) {
      this.lastLayout = { ...layout };
    } else {
      copyLayout(this.lastLayout, layout);
    }
    this.hidden = false;
    this.layoutComputations++;
    const bands = sectionBands(this.sections, layout.centreFrame, layout.samplesPerPixel, layout.widthPx);
    const placements: SectionPlacement[] = sectionPlacements(bands, layout);
    const visible = new Uint8Array(this.sections.length);
    for (const placement of placements) {
      const j = placement.band.index;
      visible[j] = 1;
      const band = this.bands[j];
      setStyle(band, 'display', 'block');
      setStyle(band, 'width', `${placement.band.x1 - placement.band.x0}px`);
      setStyle(band, 'transform', `translate3d(${placement.band.x0}px,0,0)`);
      const edgeOn = placement.band.startX >= 0 && placement.band.startX <= layout.widthPx;
      const edge = this.edges[j];
      setStyle(edge, 'display', edgeOn ? 'block' : 'none');
      if (edgeOn) setStyle(edge, 'transform', `translate3d(${placement.band.startX}px,0,0)`);
      const label = placement.label;
      const labelEl = this.labels[j];
      setStyle(labelEl, 'display', label ? 'block' : 'none');
      if (label) {
        setStyle(labelEl, 'transform', `translate3d(${label.x}px,${label.top}px,0)`);
        setStyle(labelEl, 'max-width', `${label.maxWidth}px`);
      }
    }
    for (let j = 0; j < this.sections.length; j++) {
      if (visible[j]) continue;
      setStyle(this.bands[j], 'display', 'none');
      setStyle(this.edges[j], 'display', 'none');
      setStyle(this.labels[j], 'display', 'none');
    }
  }

  /** Hides every section when no ink or usable geometry is available. */
  hide(): void {
    if (this.hidden) return;
    this.hidden = true;
    this.lastLayout = null;
    for (let j = 0; j < this.sections.length; j++) {
      setStyle(this.bands[j], 'display', 'none');
      setStyle(this.edges[j], 'display', 'none');
      setStyle(this.labels[j], 'display', 'none');
    }
  }
}
