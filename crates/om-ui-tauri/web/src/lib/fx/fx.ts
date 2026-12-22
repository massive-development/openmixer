import { letter } from '../a11y';
import type { FxRack, FxUnit } from '../ipc';

/** `Channel A`, or `Master` for the master rack. */
export function rackName(rack: FxRack): string {
  return rack.channel === null ? 'Master' : `Channel ${letter(rack.channel)}`;
}

/** The deck hue of a channel's rack; the master belongs to no deck, so it lights in the text colour. */
export function rackTint(rack: FxRack): string {
  return rack.channel === null ? 'var(--om-text-primary)' : `var(--om-accent-${rack.channel})`;
}

/** Odd channels sit right of the master, as their decks do, and mirror the left side. */
export const onRight = (rack: FxRack): boolean => rack.channel !== null && rack.channel % 2 === 1;

/** The racks left to right, mirrored around the master: `A M B`, or `C A M B D`. */
export function rackOrder(racks: readonly FxRack[]): FxRack[] {
  const master = racks.filter((r) => r.channel === null);
  const right = racks.filter(onRight);
  const left = racks.filter((r) => r.channel !== null && !onRight(r));
  return [...left.reverse(), ...master, ...right];
}

/** `racks` with `rack` in place of the one it reports on; an unknown rack is added. */
export function withRack(racks: readonly FxRack[], rack: FxRack): FxRack[] {
  const known = racks.some((r) => r.channel === rack.channel);
  return known ? racks.map((r) => (r.channel === rack.channel ? rack : r)) : [...racks, rack];
}

/** How many units are on over all racks. */
export const unitsOn = (racks: readonly FxRack[]): number =>
  racks.reduce((n, rack) => n + rack.units.filter((u) => u.enabled).length, 0);

/** The unit a rack opens on: the first that is on, so a running effect is in reach at once. */
export const startUnit = (rack: FxRack): number => Math.max(0, rack.units.findIndex((u) => u.enabled));

/** The tempo text on the lines it is printed in: the BPM, then the beat's length. */
export const tempoLines = (unit: FxUnit): string[] => unit.tempo.split(/ {2,}/);

/** The accessible name of a part of a unit: `Channel A Echo feedback`. */
export const partName = (rack: FxRack, unit: FxUnit, label: string): string =>
  `${rackName(rack)} ${unit.name} ${label.toLowerCase()}`;
