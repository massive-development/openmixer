/**
 * The waveform lanes' geometry, pure: which peak level to sample, how many samples a pixel covers,
 * where frames land on screen and how far bar numbers thin out. Device pixels unless named CSS.
 */

import type { ZoomPlan } from '../ipc';

/** One peak level's resolution and length, as `deckInfo` reports it. */
export interface LevelSize {
  samplesPerPoint: number;
  len: number;
}

/** Whether a marker at CSS `x` with visible `markerWidth` touches a lane `laneWidth` wide. */
export function markerInLane(x: number, markerWidth: number, laneWidth: number): boolean {
  return Number.isFinite(x) && x + markerWidth >= 0 && x <= laneWidth;
}

/** A lane's vertical place in the canvas, in device px from the top. */
export interface LaneRect {
  top: number;
  height: number;
}

/** Bars repeat every four beats from beat 0 (`om_ui::waveform::bar_number`). */
export const BEATS_PER_BAR = 4;
/** Beat lines closer than this many device px are left out; bar lines always show. */
export const MIN_BEAT_SPACING_PX = 10;
// `om_ui::waveform::bar_label_step` stops doubling here, so a zero-width bar cannot loop forever.
const MAX_BAR_STEP = 1 << 20;
// Slack under the frame cap's interval, so a callback that lands a little early is not skipped.
const FRAME_SLACK_MS = 2;

/**
 * Index of the coarsest level whose `samplesPerPoint <= samplesPerPixel` (levels finest first);
 * `0` when none qualifies; `-1` for an empty list.
 */
export function pickLevel(levels: readonly LevelSize[], samplesPerPixel: number): number {
  if (levels.length === 0) return -1;
  let best = 0;
  for (let i = 0; i < levels.length; i++) {
    if (levels[i].samplesPerPoint <= samplesPerPixel) best = i;
  }
  return best;
}

/** Samples per device pixel for `visibleSeconds` across `widthPx`; `0` when nothing can be drawn. */
export function viewScale(visibleSeconds: number, sampleRate: number, widthPx: number): number {
  if (!(widthPx > 0) || !(sampleRate > 0)) return 0;
  return (visibleSeconds * sampleRate) / widthPx;
}

/**
 * `om_ui::waveform::bar_label_step`: the smallest power of two `n` with `pixelsPerBar * n >= minPx`,
 * so bar numbers keep `minPx` between them.
 */
export function barStep(pixelsPerBar: number, minPx: number): number {
  const px = Math.max(Math.abs(pixelsPerBar), Number.EPSILON);
  let step = 1;
  while (px * step < minPx && step < MAX_BAR_STEP) step *= 2;
  return step;
}

/** The x of `frame` in a lane `widthPx` wide whose centre (the playhead) shows `centreFrame`. */
export function frameToX(frame: number, centreFrame: number, samplesPerPixel: number, widthPx: number): number {
  return widthPx / 2 + (frame - centreFrame) / samplesPerPixel;
}

/** The first bar (0-based, a multiple of `step`) at or after `leftFrame`; never before bar 0. */
export function firstLabelledBar(leftFrame: number, firstBeatFrame: number, framesPerBar: number, step: number): number {
  const bar = Math.ceil((leftFrame - firstBeatFrame) / framesPerBar / step) * step;
  return Math.max(0, bar);
}

/** The fixed-seconds plan used when the shell's `waveformStyle()` call fails. */
export function fallbackZoomPlan(): ZoomPlan {
  return { levels: [4, 8, 16, 32].map((seconds) => ({ seconds, label: `${seconds} s` })), defaultStep: 1, source: 'seconds' };
}

/** A local failure fallback plan: drawing and lane keys stay usable before or without the shell's style answer. */
export const EMERGENCY_ZOOM_PLAN: ZoomPlan = fallbackZoomPlan();

/** The shell's style plan, or the local fixed-seconds fallback if it is missing or empty. */
export function zoomPlanFromStyle(plan: ZoomPlan | null | undefined): ZoomPlan {
  return plan && plan.levels.length > 0 ? plan : fallbackZoomPlan();
}

/** Clamps `step` into `plan`'s levels. */
export function clampZoomStep(step: number, plan: ZoomPlan): number {
  const last = Math.max(plan.levels.length - 1, 0);
  return Math.min(Math.max(Math.trunc(step), 0), last);
}

/**
 * `step` after one DOM wheel event: scrolling up (`deltaY < 0`, X button 4 / wheel notch up)
 * narrows the view; scrolling down (`deltaY > 0`) widens it. Stays put at either end.
 */
export function zoomStepAfterWheel(step: number, plan: ZoomPlan, deltaY: number): number {
  const at = clampZoomStep(step, plan);
  if (deltaY < 0) return Math.max(at - 1, 0);
  if (deltaY > 0) return clampZoomStep(at + 1, plan);
  return at;
}

/** Seconds of track across the strip at `step` in `plan`. */
export function zoomSeconds(plan: ZoomPlan, step: number): number {
  return plan.levels[clampZoomStep(step, plan)]?.seconds ?? 0;
}

/** The words for `step`'s width in `plan`. */
export function zoomLabel(plan: ZoomPlan, step: number): string {
  return plan.levels[clampZoomStep(step, plan)]?.label ?? '';
}

/** The step whose span is closest to `seconds`. */
export function nearestZoomStep(plan: ZoomPlan, seconds: number): number {
  let best = 0;
  let gap = Infinity;
  for (let i = 0; i < plan.levels.length; i++) {
    const distance = Math.abs(plan.levels[i].seconds - seconds);
    if (distance < gap) {
      gap = distance;
      best = i;
    }
  }
  return best;
}

/**
 * The one shared zoom plan for all lanes: the highest-ranked loaded plan (phrase over bars over
 * fixed seconds), with ties won by the earlier deck in lane order. Both lanes use this plan's
 * spans and labels together, so one time scale and one label describe the shared view; a plan
 * never mixes one deck's span with another deck's label.
 */
export function chooseZoomPlan(plans: readonly (ZoomPlan | null | undefined)[], fallback: ZoomPlan): ZoomPlan {
  const rank = (plan: ZoomPlan): number => (plan.source === 'phrase' ? 2 : plan.source === 'bar' ? 1 : 0);
  let best: ZoomPlan | null = null;
  for (const plan of plans) {
    if (!plan || plan.levels.length === 0) continue;
    if (!best || rank(plan) > rank(best)) best = plan;
  }
  return best ?? fallback;
}

/** Whether two plans have the same source, default step and every level's span and label. */
export function sameZoomPlan(a: ZoomPlan, b: ZoomPlan): boolean {
  return (
    a.source === b.source &&
    a.defaultStep === b.defaultStep &&
    a.levels.length === b.levels.length &&
    a.levels.every((level, i) => level.seconds === b.levels[i].seconds && level.label === b.levels[i].label)
  );
}

/** Whether an animation callback at `now` may draw under `fpsCap` (`0` is uncapped). */
export function shouldDraw(now: number, lastDrawn: number, fpsCap: number): boolean {
  return fpsCap <= 0 || now - lastDrawn >= 1000 / fpsCap - FRAME_SLACK_MS;
}

/** The deck seek control's value for `frame`: a fraction of the track (`DeckParam::Seek`). */
export function seekValue(frame: number, length: number): number {
  return length > 0 ? Math.min(Math.max(frame / length, 0), 1) : 0;
}

/** The frame under the playhead after dragging `dxPx` device px right from `startFrame`. */
export function scrubFrame(startFrame: number, dxPx: number, samplesPerPixel: number, length: number): number {
  const frame = startFrame - dxPx * samplesPerPixel;
  return Math.min(Math.max(frame, 0), Math.max(0, length - 1));
}

/** Lane `index` of `count` sharing `heightPx`, with `separatorPx` between neighbours. */
export function laneRect(index: number, count: number, heightPx: number, separatorPx: number): LaneRect {
  if (count <= 0) return { top: 0, height: 0 };
  const height = Math.max(0, Math.floor((heightPx - (count - 1) * separatorPx) / count));
  return { top: index * (height + separatorPx), height };
}
