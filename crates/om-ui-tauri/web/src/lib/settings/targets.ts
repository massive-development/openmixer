// Search and grouping for the MIDI learn list. Ids and names come from Rust.
import type { Choice } from './devices';

export interface TargetGroup {
  name: string;
  targets: Choice[];
}

/** The targets whose group, name or id contain every word of `query`. */
export function filterTargets(targets: Choice[], query: string): Choice[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return targets;
  return targets.filter((t) => {
    const text = `${t.group ?? ''} ${t.label} ${t.id}`.toLowerCase();
    return words.every((w) => text.includes(w));
  });
}

/** Runs of one group, in the order Rust lists them. */
export function groupTargets(targets: Choice[]): TargetGroup[] {
  const groups: TargetGroup[] = [];
  for (const target of targets) {
    const name = target.group ?? '';
    const last = groups.at(-1);
    if (last?.name === name) last.targets.push(target);
    else groups.push({ name, targets: [target] });
  }
  return groups;
}

/** The choice to keep after a search: the current one while it still shows, else the first. */
export function pickTarget(shown: Choice[], current: string): string {
  return shown.some((t) => t.id === current) ? current : (shown[0]?.id ?? '');
}
