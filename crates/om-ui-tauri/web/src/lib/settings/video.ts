/** The Video page's wording and request handling; values and limits come from Rust. */
import type { VideoOutputStatus, VideoDeckState, VideoFrame } from '../ipc';

const DECK_STATES: Record<VideoDeckState, string> = {
  empty: 'No clip',
  idle: 'Ready, no track on the deck',
  loading: 'Opening the clip',
  waiting: 'Waiting for the clip to start',
  showing: 'Showing',
  ended: 'Clip finished',
  failed: 'Cannot play this clip',
};

export function deckText(state: VideoDeckState): string {
  return DECK_STATES[state];
}

/** The headline: off, still opening the clips, or the output being rendered. */
export function outputText(status: { enabled: boolean; running: boolean; width: number; height: number; fps: number }): string {
  if (!status.enabled) return 'Off';
  if (!status.running) return 'Starting';
  return `Rendering ${status.width}×${status.height} at ${status.fps} fps`;
}

/** The frame as a PNG blob: the window's content policy allows `blob:` images, not `data:`. */
export function frameBlob(frame: VideoFrame): Blob {
  const raw = atob(frame.pngBase64);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
  return new Blob([bytes], { type: 'image/png' });
}

/** A typed number, or null when the text is not one. */
export function typedNumber(text: string): number | null {
  const value = Number(text);
  return text.trim() === '' || !Number.isFinite(value) || value < 0 ? null : value;
}

/**
 * Runs `task` unless the previous run is still going, so a slow frame never queues up more
 * requests behind it.
 */
export function singleFlight(task: () => Promise<void>): () => Promise<void> {
  let running = false;
  return async () => {
    if (running) return;
    running = true;
    try {
      await task();
    } finally {
      running = false;
    }
  };
}

/** The letter of video deck `index` (0 is A). */
export function deckLetter(index: number): string {
  return String.fromCharCode('A'.charCodeAt(0) + index);
}

/** How many deck rows the Video page shows: only the decks the window has. */
export function shownDecks(windowDecks: number, availableDecks: number): number {
  return Math.max(0, Math.min(windowDecks, availableDecks));
}

/** The decks a page names, e.g. "A" or "A to B". */
export function deckRange(count: number): string {
  return count <= 1 ? 'A' : `A to ${deckLetter(count - 1)}`;
}

/** What the output window is doing, in one line. */
export function outputWindowText(status: VideoOutputStatus): string {
  if (!status.open) {
    const note = status.fixedPosition ? ' On Wayland only a fullscreen output can be put on a chosen display.' : '';
    return `The output window is closed.${note}`;
  }
  if (status.fixedPosition && !status.fullscreen) {
    return 'Open in a window. Wayland does not let apps place windows: drag it to the display you want, or use Fullscreen.';
  }
  if (status.waiting) return 'The chosen display is not connected. The output waits in a window on the primary display.';
  return `Open on ${status.display}${status.fullscreen ? ', fullscreen' : ''}.`;
}

/** The file types the clip dialog offers first; ffmpeg reads many more. */
export const CLIP_EXTENSIONS = ['mp4', 'm4v', 'mov', 'mkv', 'webm', 'avi', 'mpg', 'mpeg', 'gif', 'png', 'jpg', 'jpeg', 'bmp', 'webp'];

/** Marks a deck's clip row, so a dropped file knows which deck it is for. */
export const CLIP_ROW = 'data-video-deck';

/** The video deck whose clip row holds `element`, or null. */
export function clipRow(element: Element | null): number | null {
  const deck = element?.closest(`[${CLIP_ROW}]`)?.getAttribute(CLIP_ROW);
  return deck === null || deck === undefined ? null : Number(deck);
}
