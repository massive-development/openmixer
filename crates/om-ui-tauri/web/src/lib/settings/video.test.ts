import { describe, expect, it } from 'vitest';
import { CLIP_ROW, clipRow, deckLetter, deckRange, deckText, outputWindowText, frameBlob, outputText, shownDecks, singleFlight, typedNumber } from './video';

describe('video page helpers', () => {
  it('words every deck state', () => {
    for (const state of ['empty', 'idle', 'loading', 'waiting', 'showing', 'ended', 'failed'] as const) {
      expect(deckText(state)).not.toBe('');
    }
  });

  it('says where the output window is', () => {
    const at = { open: true, displays: [], display: 'HDMI-1 (1280×720)', fullscreen: true, waiting: false, fixedPosition: false };
    expect(outputWindowText(at)).toBe('Open on HDMI-1 (1280×720), fullscreen.');
    expect(outputWindowText({ ...at, fullscreen: false })).toBe('Open on HDMI-1 (1280×720).');
    expect(outputWindowText({ ...at, waiting: true })).toContain('not connected');
    expect(outputWindowText({ ...at, open: false })).toBe('The output window is closed.');
  });

  it('says what Wayland cannot do with a window', () => {
    const at = { open: true, displays: [], display: 'HDMI-1 (1280×720)', fullscreen: false, waiting: false, fixedPosition: true };
    expect(outputWindowText(at)).toContain('does not let apps place windows');
    expect(outputWindowText({ ...at, open: false })).toContain('only a fullscreen output');
    expect(outputWindowText({ ...at, fullscreen: true })).toBe('Open on HDMI-1 (1280×720), fullscreen.');
  });

  it('knows which deck a file was dropped on', () => {
    const row = { closest: (selector: string) => (selector === `[${CLIP_ROW}]` ? { getAttribute: () => '2' } : null) };
    expect(clipRow(row as unknown as Element)).toBe(2);
    expect(clipRow({ closest: () => null } as unknown as Element)).toBeNull();
    expect(clipRow(null)).toBeNull();
  });

  it('letters the decks', () => {
    expect([0, 1, 2, 3].map(deckLetter)).toEqual(['A', 'B', 'C', 'D']);
  });

  it('shows only the decks the window has', () => {
    expect(shownDecks(2, 4)).toBe(2);
    expect(shownDecks(4, 4)).toBe(4);
    expect(shownDecks(2, 1)).toBe(1);
    expect(shownDecks(0, 4)).toBe(0);
    expect(deckRange(2)).toBe('A to B');
    expect(deckRange(4)).toBe('A to D');
  });

  it('says off, starting or what is rendered', () => {
    const at = { width: 640, height: 360, fps: 30 };
    expect(outputText({ enabled: false, running: false, ...at })).toBe('Off');
    expect(outputText({ enabled: true, running: false, ...at })).toBe('Starting');
    expect(outputText({ enabled: true, running: true, ...at })).toBe('Rendering 640×360 at 30 fps');
  });

  it('decodes a frame into a PNG blob', async () => {
    const blob = frameBlob({ width: 1, height: 1, frame: 1, pngBase64: 'iVBORw==' });
    expect(blob.type).toBe('image/png');
    expect(Array.from(new Uint8Array(await blob.arrayBuffer()))).toEqual([0x89, 0x50, 0x4e, 0x47]);
  });

  it('reads typed numbers and refuses the rest', () => {
    expect(typedNumber(' 12.5 ')).toBe(12.5);
    expect(typedNumber('0')).toBe(0);
    for (const bad of ['', '  ', 'x', '-1', 'Infinity']) expect(typedNumber(bad)).toBeNull();
  });

  it('does not start a request while one is running', async () => {
    let calls = 0;
    let release = (): void => {};
    const run = singleFlight(() => {
      calls += 1;
      return new Promise<void>((resolve) => (release = resolve));
    });
    const first = run();
    await run();
    expect(calls).toBe(1);
    release();
    await first;
    void run();
    expect(calls).toBe(2);
  });

  it('runs again after a failed request', async () => {
    let calls = 0;
    const run = singleFlight(async () => {
      calls += 1;
      throw new Error('no window');
    });
    await expect(run()).rejects.toThrow('no window');
    await expect(run()).rejects.toThrow('no window');
    expect(calls).toBe(2);
  });
});
