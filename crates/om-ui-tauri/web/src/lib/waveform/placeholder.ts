/** Shared geometry of the dim placeholder drawn for waveform audio not analysed yet. */

/** Period of one stripe pair in CSS px. */
export const PLACEHOLDER_PERIOD_CSS = 8;
/** Height of the placeholder band as a share of the filled strip half-height. */
export const PLACEHOLDER_HEIGHT_SHARE = 0.08;
/** Lit share of one period. */
export const PLACEHOLDER_DUTY = 0.5;
/** Brightness of the unlit stripe, so the placeholder reads as waiting, not as silence. */
export const PLACEHOLDER_DIM = 0.55;

export interface PlaceholderGeometry {
  /** Device-px period between stripe starts. */
  period: number;
  /** Device-px lit width of one stripe. */
  stripe: number;
  /** Device-px half-height from the lane centre, at least the waveform minimum. */
  half: number;
}

/** Geometry shared by the WebGL lane shader and the overview canvas. */
export function placeholderGeometry(
  heightPx: number,
  scale: number,
  fill: number,
  minHalfPx: number,
): PlaceholderGeometry {
  const period = Math.max(2, Math.round(PLACEHOLDER_PERIOD_CSS * scale));
  const stripe = Math.max(1, Math.floor(period * PLACEHOLDER_DUTY));
  const half = Math.max(minHalfPx * scale, (heightPx / 2) * fill * PLACEHOLDER_HEIGHT_SHARE);
  return { period, stripe, half };
}

export interface PlaceholderSegment {
  x: number;
  width: number;
  /** Brightness factor: 1 for a lit stripe, `PLACEHOLDER_DIM` for the gap. */
  factor: number;
}

/**
 * Lit and unlit stripes visible from `startPx` to `widthPx`, on one global phase grid and with the
 * shader's `PLACEHOLDER_DIM` gap brightness, so both renderers draw the same pattern.
 */
export function placeholderSegments(
  startPx: number,
  widthPx: number,
  period: number,
  stripe: number,
): PlaceholderSegment[] {
  if (widthPx <= startPx || period <= 0 || stripe <= 0) return [];
  const start = Math.max(0, startPx);
  const end = Math.max(0, widthPx);
  const first = Math.floor(start / period) * period;
  const out: PlaceholderSegment[] = [];
  for (let x = first; x < end; x += period) {
    const litLeft = Math.max(start, x);
    const litRight = Math.min(end, x + stripe);
    if (litRight > litLeft) out.push({ x: litLeft, width: litRight - litLeft, factor: 1 });
    const dimLeft = Math.max(start, x + stripe);
    const dimRight = Math.min(end, x + period);
    if (dimRight > dimLeft) {
      out.push({ x: dimLeft, width: dimRight - dimLeft, factor: PLACEHOLDER_DIM });
    }
  }
  return out;
}
