/** The history and detail panes' display strings: pure functions the views share with their tests. */

const DAY_MS = 24 * 60 * 60 * 1000;

/** Local start of `ms`'s day, so "Today" and "Yesterday" follow the DJ's clock. */
function dayStart(ms: number): number {
  const d = new Date(ms);
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}

function clockOf(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** When a play happened: "Today 10:42", "Yesterday 18:05", or "Dec 22, 10:42". */
export function playedLabel(ms: number, now = Date.now()): string {
  if (!Number.isFinite(ms) || ms <= 0) return '—';
  const day = dayStart(ms);
  const today = dayStart(now);
  const clock = clockOf(ms);
  if (day === today) return `Today ${clock}`;
  if (day === today - DAY_MS) return `Yesterday ${clock}`;
  const date = new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  return `${date}, ${clock}`;
}

/** Just the date of a timestamp: "Today", "Yesterday", or "Dec 22, 2026". */
export function dateLabel(ms: number | null, now = Date.now()): string {
  if (ms === null || !Number.isFinite(ms) || ms <= 0) return '—';
  const day = dayStart(ms);
  const today = dayStart(now);
  if (day === today) return 'Today';
  if (day === today - DAY_MS) return 'Yesterday';
  return new Date(ms).toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
    year: 'numeric',
  });
}

/** How many plays the history view holds, in words. */
export function historySummary(count: number, limit: number): string {
  if (count === 0) return 'No recent plays';
  const noun = count === 1 ? 'play' : 'plays';
  if (limit > 0 && count >= limit) return `Latest ${count} ${noun}`;
  return `${count} recent ${noun}`;
}

/** The empty history view's explanation. */
export const HISTORY_EMPTY = 'No plays recorded yet. Play a track from the library and it will appear here.';

/** A rating as filled and empty stars, with an accessible label. */
export function ratingStars(rating: number): { glyph: string; label: string } {
  const n = Math.max(0, Math.min(5, Math.round(rating)));
  return {
    glyph: '★'.repeat(n) + '☆'.repeat(5 - n),
    label: `${n} of 5 stars`,
  };
}

/** BPM for a detail field, or a dash when unanalysed. */
export function bpmLabel(bpm: number | null): string {
  return bpm !== null && Number.isFinite(bpm) && bpm > 0 ? bpm.toFixed(1) : '—';
}

/** The key field: Camelot code when known, else the musical key, else a dash. */
export function keyLabel(camelot: string, key: string): string {
  return camelot.trim() || key.trim() || '—';
}
