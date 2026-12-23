/** The history and detail panes' display strings: pure functions the views share with their tests. */

/** Local calendar day of a timestamp, independent of DST day length. */
function localDay(ms: number): { year: number; month: number; date: number; key: number } {
  const d = new Date(ms);
  const year = d.getFullYear();
  const month = d.getMonth();
  const date = d.getDate();
  return { year, month, date, key: year * 10000 + (month + 1) * 100 + date };
}

/** The local calendar day before `day`'s day; constructing the date rolls months/years and DST. */
function previousDay(day: { year: number; month: number; date: number }): number {
  const prev = new Date(day.year, day.month, day.date - 1);
  return localDay(prev.getTime()).key;
}

function clockOf(ms: number): string {
  const d = new Date(ms);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}

/** When a play happened: "Today 10:42", "Yesterday 18:05", or "Dec 22, 10:42". */
export function playedLabel(ms: number, now = Date.now()): string {
  if (!Number.isFinite(ms) || ms <= 0) return '—';
  const day = localDay(ms);
  const today = localDay(now);
  const clock = clockOf(ms);
  if (day.key === today.key) return `Today ${clock}`;
  if (day.key === previousDay(today)) return `Yesterday ${clock}`;
  const date = new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  return `${date}, ${clock}`;
}

/** Just the date of a timestamp: "Today", "Yesterday", or "Dec 22, 2026". */
export function dateLabel(ms: number | null, now = Date.now()): string {
  if (ms === null || !Number.isFinite(ms) || ms <= 0) return '—';
  const day = localDay(ms);
  const today = localDay(now);
  if (day.key === today.key) return 'Today';
  if (day.key === previousDay(today)) return 'Yesterday';
  return new Date(ms).toLocaleDateString(undefined, {
    month: 'short',
    day: 'numeric',
    year: 'numeric',
  });
}

/** How many plays the history view holds, in words, with the page shown when paged. */
export function historySummary(total: number, shown = total, offset = 0): string {
  if (total === 0) return 'No recent plays';
  if (offset === 0 && shown >= total) {
    return total === 1 ? '1 recent play' : `${total} recent plays`;
  }
  if (shown <= 0) return total === 1 ? '1 recent play' : `${total} recent plays`;
  return `Showing ${offset + 1}-${offset + shown} of ${total} plays`;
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

/**
 * Guards the history row's Load action: a double-click fires two clicks in a few dozen
 * milliseconds, so the same track loads once within `windowMs`; another track or a later press is
 * allowed.
 */
export class LoadGate {
  private last: { trackId: number; at: number } | null = null;

  constructor(
    private readonly windowMs = 500,
    private readonly now: () => number = Date.now,
  ) {}

  /** Whether this load may run; records it when allowed. */
  allow(trackId: number): boolean {
    const at = this.now();
    if (this.last && this.last.trackId === trackId && at - this.last.at < this.windowMs) {
      return false;
    }
    this.last = { trackId, at };
    return true;
  }
}

/**
 * Keeps one history page request in flight: a rapid second Older/Newer click returns `undefined`
 * instead of queuing another page step, and reports busy so the paging buttons disable.
 */
export class PageGuard {
  private active = false;

  constructor(private readonly onChange: (busy: boolean) => void = () => {}) {}

  /** True while a page request is in flight. */
  get busy(): boolean {
    return this.active;
  }

  /** Runs `action` unless a page request is already in flight; returns its answer when it ran. */
  async run<T>(action: () => Promise<T>): Promise<T | undefined> {
    if (this.active) return undefined;
    this.active = true;
    this.onChange(true);
    try {
      return await action();
    } finally {
      this.active = false;
      this.onChange(false);
    }
  }
}
