import type { ControlSpec, Controls, DeckInfo } from '../ipc';

/** The grid correction triggers a deck offers, in on-screen order. */
export const GRID_ACTIONS = [
  { name: 'grid.x2', face: '×2', label: 'Double the beat grid tempo' },
  { name: 'grid.half', face: '÷2', label: 'Halve the beat grid tempo' },
  { name: 'grid.downbeat', face: 'Downbeat', label: 'Set the nearest beat at the playhead as the downbeat' },
  { name: 'grid.nudge.back', face: 'Grid ←', label: 'Nudge the beat grid back by 1/16 beat' },
  { name: 'grid.nudge.forward', face: 'Grid →', label: 'Nudge the beat grid forward by 1/16 beat' },
] as const;

export interface GridAction {
  key: string;
  face: string;
  label: string;
}

/** The grid actions the shell exposed for `deck`, with their keys and words. */
export function gridActions(controls: Controls, deck: number): GridAction[] {
  return GRID_ACTIONS.flatMap((action) => {
    const key = `deck${deck}.${action.name}`;
    return Object.hasOwn(controls, key)
      ? [{ key, face: action.face, label: controls[key].label || action.label }]
      : [];
  });
}

/** The meter choice control for `deck`, when the shell exposes one. */
export function meterSpec(controls: Controls, deck: number): ControlSpec | null {
  const key = `deck${deck}.grid.meter`;
  return Object.hasOwn(controls, key) ? controls[key] : null;
}

/** The low-confidence warning shown beside the grid controls, or null when the grid is trusted. */
export function lowConfidenceNote(
  info: Pick<DeckInfo, 'gridLowConfidence' | 'gridConfidence'> | null | undefined,
): string | null {
  if (!info?.gridLowConfidence) return null;
  if (info.gridConfidence === null || info.gridConfidence === undefined) return 'Check beat grid';
  const percent = Math.round(info.gridConfidence * 100);
  return `Low grid confidence (${percent}%) — check the grid`;
}
