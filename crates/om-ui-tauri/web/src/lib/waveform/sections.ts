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
