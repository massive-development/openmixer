/** Keyboard navigation for the playlist sidebar's selectable rows. */

/** The next selectable row index for an arrow/Home/End key, or null when the key is not one. */
export function nextLineIndex(current: number, total: number, key: string): number | null {
  if (total <= 0 || current < 0 || current >= total) return null;
  switch (key) {
    case 'ArrowDown':
      return Math.min(total - 1, current + 1);
    case 'ArrowUp':
      return Math.max(0, current - 1);
    case 'Home':
      return 0;
    case 'End':
      return total - 1;
    default:
      return null;
  }
}
