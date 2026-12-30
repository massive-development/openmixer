<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { getCurrentWebview } from '@tauri-apps/api/webview';
  import { open } from '@tauri-apps/plugin-dialog';
  import { onMount } from 'svelte';
  import { videoChange, videoFrame, videoOutputClose, videoOutputOpen, videoOutputState, videoSettings, videoStatus, type VideoChange, type VideoOutputStatus, type VideoPage, type VideoStatus } from '../ipc';
  import { CLIP_EXTENSIONS, CLIP_ROW, clipRow, deckLetter, deckRange, deckText, outputWindowText, frameBlob, outputText, shownDecks, singleFlight, typedNumber } from './video';
  import './shared.css';

  interface Props {
    /** Decks the window shows; the engine offers clips for four. */
    deckCount?: number;
  }
  let { deckCount = 2 }: Props = $props();

  /** Status reads, about 4 a second. */
  const STATUS_MS = 250;
  /** Output window reads; each enumerates the displays. */
  const OUTPUT_MS = 1000;
  /** Preview reads, about 8 a second. */
  const PREVIEW_MS = 125;

  const refusals = new Refusals();
  let page: VideoPage | null = $state(null);
  let status: VideoStatus | null = $state(null);
  let preview: string | null = $state(null);
  let output: VideoOutputStatus | null = $state(null);
  // Text as typed; applied on Enter or when the field loses focus.
  let paths: string[] = $state([]);
  let offsets: string[] = $state([]);
  let width = $state('');
  let height = $state('');
  let fps = $state('');
  let error: string | null = $state(null);
  let busy = $state(false);
  /** The deck whose row a dragged file is over. */
  let dropping: number | null = $state(null);
  let shownFrame = 0;
  let closed = false;
  let shown = $state(0);

  /** Swaps the previewed frame, freeing the one it replaces. */
  function setPreview(url: string | null): void {
    if (preview) URL.revokeObjectURL(preview);
    preview = url;
  }

  function show(p: VideoPage): void {
    page = p;
    shown = shownDecks(deckCount, p.decks.length);
    paths = p.decks.map((d) => d.path);
    offsets = p.decks.map((d) => String(d.offsetSeconds));
    width = String(p.width);
    height = String(p.height);
    fps = String(p.fps);
  }

  async function change(c: VideoChange): Promise<void> {
    busy = true;
    try {
      show(await videoChange(c));
      error = null;
    } catch (e) {
      error = String(e);
      const current = await videoSettings().catch(() => page);
      if (current) show(current);
      refusals.add();
    } finally {
      busy = false;
    }
  }

  function applyPath(deck: number): void {
    const path = paths[deck];
    if (page && path !== page.decks[deck].path) void change({ field: 'deckPath', value: { deck, path } });
  }

  function setPath(deck: number, path: string): void {
    void change({ field: 'deckPath', value: { deck, path } });
  }

  /** Asks for a clip: a file, or a folder of PNG frames. */
  async function browse(deck: number, directory: boolean): Promise<void> {
    try {
      const filters = directory
        ? undefined
        : [
            { name: 'Video and pictures', extensions: CLIP_EXTENSIONS },
            { name: 'All files', extensions: ['*'] },
          ];
      const path = await open({ directory, multiple: false, defaultPath: page?.decks[deck].path || undefined, filters });
      if (typeof path === 'string') setPath(deck, path);
    } catch (e) {
      error = String(e);
    }
  }

  /** Files dragged from the desktop onto a deck's row; resolves with the unlisten call. */
  async function followDrops(): Promise<() => void> {
    return getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type === 'leave') {
        dropping = null;
        return;
      }
      const ratio = window.devicePixelRatio || 1;
      const deck = clipRow(document.elementFromPoint(payload.position.x / ratio, payload.position.y / ratio));
      if (payload.type !== 'drop') {
        dropping = deck;
        return;
      }
      dropping = null;
      if (deck !== null && payload.paths[0]) setPath(deck, payload.paths[0]);
    });
  }

  function applyOffset(deck: number): void {
    const seconds = typedNumber(offsets[deck]);
    if (seconds === null) {
      error = 'Enter a number of seconds, 0 or more.';
      return;
    }
    if (page && seconds !== page.decks[deck].offsetSeconds) {
      void change({ field: 'deckOffsetSeconds', value: { deck, seconds } });
    }
  }

  function applyNumber(field: 'width' | 'height' | 'fps', text: string): void {
    if (!page) return;
    const typed = typedNumber(text);
    if (typed === null || !Number.isInteger(typed)) {
      error = 'Enter a whole number.';
      return;
    }
    if (typed !== page[field]) void change({ field, value: typed });
  }

  function onEnter(event: KeyboardEvent, apply: () => void): void {
    if (event.key === 'Enter') apply();
  }

  const pollStatus = singleFlight(async () => {
    if (document.hidden || busy) return;
    try {
      status = await videoStatus();
      // A controller can switch video while the page is open; the typed fields stay as they are.
      if (page && status.enabled !== page.enabled) page = { ...page, enabled: status.enabled };
    } catch (e) {
      error = String(e);
    }
  });

  const pollOutput = singleFlight(async () => {
    if (document.hidden) return;
    try {
      output = await videoOutputState();
    } catch (e) {
      error = String(e);
    }
  });

  async function setOutput(open: boolean): Promise<void> {
    try {
      await (open ? videoOutputOpen() : videoOutputClose());
      error = null;
    } catch (e) {
      error = String(e);
    }
    await pollOutput();
  }

  const pollFrame = singleFlight(async () => {
    if (document.hidden) return;
    if (!page?.enabled) {
      setPreview(null);
      shownFrame = 0;
      return;
    }
    try {
      const next = await videoFrame();
      if (closed) return;
      if (!next) setPreview(null);
      else if (next.frame !== shownFrame) setPreview(URL.createObjectURL(frameBlob(next)));
      shownFrame = next?.frame ?? 0;
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    videoSettings().then(show, (e: unknown) => (error = String(e)));
    void pollStatus();
    void pollOutput();
    const statusTimer = setInterval(() => void pollStatus(), STATUS_MS);
    const outputTimer = setInterval(() => void pollOutput(), OUTPUT_MS);
    const frameTimer = setInterval(() => void pollFrame(), PREVIEW_MS);
    const drops = followDrops().catch((e: unknown) => {
      console.error('openmixer: clip drops', e);
      return () => {};
    });
    return () => {
      closed = true;
      void drops.then((stop) => stop());
      clearInterval(statusTimer);
      clearInterval(outputTimer);
      clearInterval(frameTimer);
      setPreview(null);
    };
  });
</script>

{#if page}
  {#key refusals.count}
  <div class="s-stack" data-video-page>
    <label class="s-check">
      <input type="checkbox" checked={page.enabled} disabled={busy} onchange={(e) => void change({ field: 'enabled', value: e.currentTarget.checked })} />
      <span>Mix video clips with decks {deckRange(shown)}</span>
    </label>

    <section class="monitor" aria-label="Video output">
      <div class="screen" style:aspect-ratio="{page.width} / {page.height}">
        {#if preview}
          <img src={preview} alt="Mixed video output" />
        {:else}
          <p class="s-note">{page.enabled ? 'Waiting for the first frame' : 'Video is off'}</p>
        {/if}
      </div>
      {#if status}
        <div class="s-stack readout">
          <p class="s-title" role="status">{outputText(status)}</p>
          <dl>
            {#each status.decks.slice(0, shown) as deck, i (i)}
              <dt>Deck {deckLetter(i)}</dt>
              <dd>
                {status.enabled ? deckText(deck.state) : 'Off'}
                {#if deck.error}<span class="s-error">{deck.error}</span>{/if}
              </dd>
            {/each}
          </dl>
          {#if status.hint}<p class="s-error">{status.hint}</p>{/if}
          <p class="s-note">{shown >= 4 ? 'The crossfader fades between decks A and C on the left and B and D on the right; a channel assigned to a side moves its clip there.' : 'The crossfader fades between deck A on the left and deck B on the right; a channel assigned to a side moves its clip there.'}</p>
        </div>
      {/if}
    </section>

    {#if error}<p class="s-error" role="alert">{error}</p>{/if}

    <section class="s-stack output" aria-label="Output window">
      <div class="s-row">
        <label class="s-title" for="video-display">Output display</label>
        <select
          id="video-display"
          class="s-field"
          value={page.outputDisplay}
          disabled={busy}
          onchange={(e) => void change({ field: 'outputDisplay', value: e.currentTarget.value })}
        >
          <option value="">Automatic (second display when there is one)</option>
          {#each output?.displays ?? [] as display (display.id)}
            <option value={display.id}>{display.label}</option>
          {/each}
          {#if page.outputDisplay && !output?.displays.some((d) => d.id === page?.outputDisplay)}
            <option value={page.outputDisplay}>{page.outputDisplay.split('@')[0]} (not connected)</option>
          {/if}
        </select>
        <label class="s-check">
          <input type="checkbox" checked={page.outputFullscreen} disabled={busy} onchange={(e) => void change({ field: 'outputFullscreen', value: e.currentTarget.checked })} />
          <span>Fullscreen</span>
        </label>
        <button type="button" class="s-btn" class:on={output?.open} aria-pressed={output?.open ?? false} onclick={() => void setOutput(!output?.open)}>
          {output?.open ? 'Close output window' : 'Open output window'}
        </button>
      </div>
      {#if output}<p class="s-note" role="status">{outputWindowText(output)}</p>{/if}
      <p class="s-note">In the output window, F or a double click switches fullscreen and Escape leaves it.</p>
    </section>

    <form class="fields" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
      {#each page.decks.slice(0, shown) as _, i (i)}
        <label class="s-title" for="video-path-{i}">Deck {deckLetter(i)} clip</label>
        <span class="clip" class:dropping={dropping === i} {...{ [CLIP_ROW]: i }}>
          <input
            id="video-path-{i}"
            class="s-field"
            type="text"
            spellcheck="false"
            aria-describedby="video-path-note"
            bind:value={paths[i]}
            readonly={busy}
            onblur={() => applyPath(i)}
            onkeydown={(e) => onEnter(e, () => applyPath(i))}
          />
          <button type="button" class="s-btn" disabled={busy} aria-label="Choose a clip file for deck {deckLetter(i)}" onclick={() => void browse(i, false)}>File…</button>
          <button type="button" class="s-btn" disabled={busy} aria-label="Choose a folder of frames for deck {deckLetter(i)}" onclick={() => void browse(i, true)}>Folder…</button>
          <label class="s-note" for="video-offset-{i}">starts at (s)</label>
          <input
            id="video-offset-{i}"
            class="s-field"
            type="text"
            inputmode="decimal"
            size="6"
            aria-label="Deck {deckLetter(i)} starts at (seconds)"
            aria-describedby="video-offset-note"
            bind:value={offsets[i]}
            readonly={busy}
            onblur={() => applyOffset(i)}
            onkeydown={(e) => onEnter(e, () => applyOffset(i))}
          />
        </span>
      {/each}
      <label class="s-title" for="video-width">Output width × height</label>
      <span class="s-row">
        <input
          id="video-width"
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          title="{page.minWidth} to {page.maxWidth}"
          bind:value={width}
          readonly={busy}
          onblur={() => applyNumber('width', width)}
          onkeydown={(e) => onEnter(e, () => applyNumber('width', width))}
        />
        <span class="s-note" aria-hidden="true">×</span>
        <input
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          aria-label="Output height"
          title="{page.minHeight} to {page.maxHeight}"
          bind:value={height}
          readonly={busy}
          onblur={() => applyNumber('height', height)}
          onkeydown={(e) => onEnter(e, () => applyNumber('height', height))}
        />
      </span>
      <label class="s-title" for="video-fps">Frames per second</label>
      <span class="s-row">
        <input
          id="video-fps"
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          title="{page.minFps} to {page.maxFps}"
          bind:value={fps}
          readonly={busy}
          onblur={() => applyNumber('fps', fps)}
          onkeydown={(e) => onEnter(e, () => applyNumber('fps', fps))}
        />
      </span>
    </form>

    <div class="s-row">
      <label class="s-check">
        <input type="checkbox" checked={page.loopClips} disabled={busy} onchange={(e) => void change({ field: 'loopClips', value: e.currentTarget.checked })} />
        <span>Loop clips</span>
      </label>
      <button type="button" class="s-btn" disabled={busy || !page.enabled} onclick={() => void change({ field: 'reload' })}>Reload clips</button>
    </div>
    <p class="s-note" id="video-path-note">
      A clip is a PNG picture, a folder of PNG frames (played in name order at the output rate) or a video file, which needs the ffmpeg program. Choose it, type its path, or drop it on the deck’s row.
    </p>
    <p class="s-note" id="video-offset-note">The first frame shows when the deck reaches the start time. Video has no sound.</p>
  </div>
  {/key}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading video settings…</p>
{/if}

<style>
  .monitor {
    display: grid;
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
    align-items: start;
    gap: var(--om-gap);
  }

  .screen {
    display: grid;
    place-items: center;
    overflow: hidden;
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }

  .readout {
    gap: var(--om-inner-gap);
  }

  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: var(--om-density-space-1) var(--om-gap);
    margin: 0;
    font-size: var(--om-type-label);
  }

  dt {
    color: var(--om-text-secondary);
  }

  dd {
    display: flex;
    flex-direction: column;
    margin: 0;
    color: var(--om-text-primary);
    overflow-wrap: anywhere;
  }

  .clip {
    display: grid;
    grid-template-columns: minmax(0, 1fr) repeat(4, max-content);
    align-items: center;
    gap: var(--om-inner-gap);
    outline: 1px dashed transparent;
    outline-offset: 2px;
  }

  .dropping {
    outline-color: var(--om-focus-ring);
  }

  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: center;
    gap: var(--om-inner-gap) var(--om-gap);
  }
</style>
