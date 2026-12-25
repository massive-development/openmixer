import { DECK_ATTRIBUTE } from '../loading.svelte';

/** The deck whose region `target` sits in, or null when it is outside every deck. */
export function deckOf(target: EventTarget | null): number | null {
  const region = (target as Partial<Element> | null)?.closest?.(`[${DECK_ATTRIBUTE}]`);
  const deck = Number(region?.getAttribute(DECK_ATTRIBUTE) ?? NaN);
  return Number.isInteger(deck) && deck >= 0 ? deck : null;
}
