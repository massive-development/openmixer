/**
 * Structure section geometry for the zoomed lanes, pure: which sections fall in the view and where
 * their labels sit clear of cue flags and bar numbers. Matches `om_ui::waveform::sections`.
 */

import type { SectionHint } from '../ipc';
import { frameToX } from './view';

/** The visible part of a section in CSS px. */
export interface SectionBand {
  /** Index of the section in the deck's section list. */
  index: number;
  label: string;
  x0: number;
  x1: number;
  /** Where the section starts before clipping; off-screen means no edge line is drawn. */
  startX: number;
}

/** One section's label, kept inside its own band. */
export interface SectionLabel {
  x: number;
  maxWidth: number;
  top: number;
}

/** A visible section and its label, when there is room for one. */
export interface SectionPlacement {
  band: SectionBand;
  label: SectionLabel | null;
}

/**
 * One reusable geometry cell for a section. The hot path (`fillSectionCells`) writes into a
 * caller-owned array of these instead of allocating band, placement and label objects every frame.
 */
export interface SectionCell {
  active: boolean;
  x0: number;
  x1: number;
  startX: number;
  hasLabel: boolean;
  labelX: number;
  labelMaxWidth: number;
  labelTop: number;
}

/** One cell with every field at its inactive default. */
export function newSectionCell(): SectionCell {
  return {
    active: false,
    x0: 0,
    x1: 0,
    startX: 0,
    hasLabel: false,
    labelX: 0,
    labelMaxWidth: 0,
    labelTop: 0,
  };
}

/** What the lane knows when it lays its sections out, all in CSS px. */
export interface SectionLayout {
  widthPx: number;
  heightPx: number;
  centreFrame: number;
  samplesPerPixel: number;
  /** Cue flag rows in use; 0 when no flag is visible. Tauri draws one row until flags stack. */
  flagRows: number;
  cueFlagHeightPx: number;
  labelSizePx: number;
  gapPx: number;
  barNumberSizePx: number;
  barNumberInsetPx: number;
  minLabelWidthPx: number;
}

/** The sections touching the view, clipped to its width. */
export function sectionBands(
  sections: readonly SectionHint[],
  centreFrame: number,
  samplesPerPixel: number,
  widthPx: number,
): SectionBand[] {
  if (!(widthPx > 0) || !(samplesPerPixel > 0)) return [];
  const bands: SectionBand[] = [];
  sections.forEach((section, index) => {
    if (!(section.endFrame > section.startFrame)) return;
    const startX = frameToX(section.startFrame, centreFrame, samplesPerPixel, widthPx);
    const endX = frameToX(section.endFrame, centreFrame, samplesPerPixel, widthPx);
    if (!Number.isFinite(startX) || !Number.isFinite(endX)) return;
    const left = Math.min(Math.max(startX, 0), widthPx);
    const right = Math.min(Math.max(endX, 0), widthPx);
    if (right > left) bands.push({ index, label: section.label, x0: left, x1: right, startX });
  });
  return bands;
}

/** The top of a section label: centred when there is room, between cue flags and bar numbers. */
export function sectionLabelTop(
  heightPx: number,
  flagRows: number,
  cueFlagHeightPx: number,
  labelSizePx: number,
  gapPx: number,
  barNumberSizePx: number,
  barNumberInsetPx: number,
): number | null {
  if (!(heightPx > 0) || !(labelSizePx > 0) || gapPx < 0) return null;
  const underFlags = flagRows * cueFlagHeightPx + gapPx;
  const barTop = heightPx - barNumberSizePx - barNumberInsetPx;
  const aboveNumbers = barTop - gapPx - labelSizePx;
  if (aboveNumbers < underFlags) return null;
  const centred = (heightPx - labelSizePx) / 2;
  return Math.min(Math.max(centred, underFlags), aboveNumbers);
}

/**
 * Fills `cells` (one cell per section, growing the array only when the count increases) with the
 * geometry of `sections` under `layout`. Existing cells are mutated in place, so a moving frame
 * allocates nothing. The results match `sectionBands` plus `sectionPlacements`.
 */
export function fillSectionCells(
  sections: readonly SectionHint[],
  layout: SectionLayout,
  cells: SectionCell[],
): void {
  while (cells.length < sections.length) cells.push(newSectionCell());
  const top = sectionLabelTop(
    layout.heightPx,
    layout.flagRows,
    layout.cueFlagHeightPx,
    layout.labelSizePx,
    layout.gapPx,
    layout.barNumberSizePx,
    layout.barNumberInsetPx,
  );
  const usable = layout.widthPx > 0 && layout.samplesPerPixel > 0;
  for (let i = 0; i < sections.length; i++) {
    const cell = cells[i];
    cell.active = false;
    cell.hasLabel = false;
    if (!usable) continue;
    const section = sections[i];
    if (!(section.endFrame > section.startFrame)) continue;
    const startX = frameToX(section.startFrame, layout.centreFrame, layout.samplesPerPixel, layout.widthPx);
    const endX = frameToX(section.endFrame, layout.centreFrame, layout.samplesPerPixel, layout.widthPx);
    if (!Number.isFinite(startX) || !Number.isFinite(endX)) continue;
    const left = Math.min(Math.max(startX, 0), layout.widthPx);
    const right = Math.min(Math.max(endX, 0), layout.widthPx);
    if (!(right > left)) continue;
    cell.active = true;
    cell.x0 = left;
    cell.x1 = right;
    cell.startX = startX;
    if (top === null) continue;
    const x = left + layout.gapPx;
    const maxWidth = right - layout.gapPx - x;
    if (maxWidth >= layout.minLabelWidthPx) {
      cell.hasLabel = true;
      cell.labelX = x;
      cell.labelMaxWidth = maxWidth;
      cell.labelTop = top;
    }
  }
}

/** Every visible band with its label placement; narrow bands keep their region without a label. */
export function sectionPlacements(bands: readonly SectionBand[], layout: SectionLayout): SectionPlacement[] {
  const top = sectionLabelTop(
    layout.heightPx,
    layout.flagRows,
    layout.cueFlagHeightPx,
    layout.labelSizePx,
    layout.gapPx,
    layout.barNumberSizePx,
    layout.barNumberInsetPx,
  );
  return bands.map((band) => {
    if (top === null) return { band, label: null };
    const x = band.x0 + layout.gapPx;
    const maxWidth = band.x1 - layout.gapPx - x;
    const label = maxWidth >= layout.minLabelWidthPx ? { x, maxWidth, top } : null;
    return { band, label };
  });
}
